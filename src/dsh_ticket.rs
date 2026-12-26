use crate::contracts::{CuenibError, Result};
use crate::host::{
    ensure_root_initialized, is_valid_token, now_epoch_secs, random_hex, sha256_hex,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::SystemTime;

const TICKET_TTL_SECS: u64 = 120;
const TICKET_CLEANUP_AGE_SECS: u64 = 600;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DshTicketRecord {
    pub session_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub project: Option<String>,
    pub epoch: String,
    pub args_hash: String,
    pub expires_at_epoch_secs: u64,
}

fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), canonicalize_json(&map[k]));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

pub(crate) fn canonical_dsh_args_hash(args: &Value) -> String {
    let normalized = canonicalize_json(args);
    let bytes = serde_json::to_vec(&normalized).unwrap_or_default();
    sha256_hex(&bytes)
}

fn cleanup_expired_tickets(dir: &Path) {
    let now = now_epoch_secs();
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if crate::catalog::is_reparse_point(&path) || !path.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let age = SystemTime::now()
            .duration_since(modified)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if age > TICKET_CLEANUP_AGE_SECS || (age > TICKET_TTL_SECS && now > 0) {
            let _ = fs::remove_file(&path);
        }
    }
}

pub(crate) fn issue_ticket(
    session_id: &str,
    call_id: &str,
    tool_name: &str,
    project: Option<&str>,
    epoch: &str,
    args: &Value,
) -> Result<String> {
    let root = ensure_root_initialized()?;
    let tickets_dir = crate::windows::ensure_dir_chain_safe(
        &root,
        &[
            "runtime",
            crate::host::current_host_dir_name(),
            "dsh-tickets",
        ],
        CuenibError::root_conflict,
    )?;

    cleanup_expired_tickets(&tickets_dir);

    let ticket = random_hex(32)?;
    let record = DshTicketRecord {
        session_id: session_id.to_string(),
        call_id: call_id.to_string(),
        tool_name: tool_name.to_string(),
        project: project.map(ToOwned::to_owned),
        epoch: epoch.to_string(),
        args_hash: canonical_dsh_args_hash(args),
        expires_at_epoch_secs: now_epoch_secs().saturating_add(TICKET_TTL_SECS),
    };
    let data = serde_json::to_vec(&record)
        .map_err(|_| CuenibError::io("failed to serialize dsh ticket record"))?;
    let target = tickets_dir.join(format!("{ticket}.json"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map_err(|_| CuenibError::io("failed to create dsh ticket record"))?;
    file.write_all(&data)
        .and_then(|_| file.sync_all())
        .map_err(|_| CuenibError::io("failed to flush dsh ticket record"))?;
    Ok(ticket)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn consume_ticket(
    ticket: &str,
    session_id: &str,
    call_id: &str,
    tool_name: &str,
    project: Option<&str>,
    epoch: &str,
    args: &Value,
) -> Result<()> {
    if !is_valid_token(ticket) {
        return Err(CuenibError::untrusted("invalid ticket format"));
    }

    let root = ensure_root_initialized()?;
    let host_rt = crate::host::runtime_dir(&root);
    let tickets_dir = host_rt.join("dsh-tickets");
    if crate::catalog::is_reparse_point(&root.join("runtime"))
        || crate::catalog::is_reparse_point(&host_rt)
        || crate::catalog::is_reparse_point(&tickets_dir)
    {
        return Err(CuenibError::root_conflict(
            "dsh ticket directory is a reparse point",
        ));
    }
    let ticket_path = tickets_dir.join(format!("{ticket}.json"));
    crate::windows::verify_existing_file_safe(&tickets_dir, &ticket_path)?;
    let claim_path = tickets_dir.join(format!(
        "{ticket}.claimed.{}",
        random_hex(8).unwrap_or_else(|_| std::process::id().to_string())
    ));

    // Atomically claim before reading/comparing so concurrent or mismatched attempts
    // can never resurrect or reuse a ticket.
    if fs::rename(&ticket_path, &claim_path).is_err() {
        return Err(CuenibError::untrusted(
            "missing, expired, or already-used ticket",
        ));
    }

    let bytes = crate::windows::read_safe_file(&tickets_dir, &claim_path);
    let _ = fs::remove_file(&claim_path);
    let bytes = bytes.map_err(|_| CuenibError::untrusted("failed to consume ticket"))?;

    let record: DshTicketRecord =
        serde_json::from_slice(&bytes).map_err(|_| CuenibError::untrusted("corrupt ticket"))?;

    if now_epoch_secs() > record.expires_at_epoch_secs {
        return Err(CuenibError::untrusted("ticket has expired"));
    }
    if record.session_id != session_id {
        return Err(CuenibError::untrusted(
            "ticket does not belong to this session",
        ));
    }
    if record.call_id != call_id {
        return Err(CuenibError::untrusted("ticket does not match this call id"));
    }
    if record.tool_name != tool_name {
        return Err(CuenibError::untrusted("ticket does not match this tool"));
    }
    if record.project.as_deref() != project {
        return Err(CuenibError::untrusted(
            "ticket does not match active project scope",
        ));
    }
    if record.epoch != epoch {
        return Err(CuenibError::untrusted(
            "ticket does not match workspace epoch",
        ));
    }
    let actual_hash = canonical_dsh_args_hash(args);
    if record.args_hash != actual_hash {
        return Err(CuenibError::untrusted(
            "ticket does not match tool arguments",
        ));
    }

    Ok(())
}
