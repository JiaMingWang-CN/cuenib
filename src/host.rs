use crate::contracts::{
    BINDING_FIELD, CONVERSATION_META_KEY, Context, CuenibError, ROOT_FORMAT, ROOT_MARKER_FILE,
    ROOT_VERSION, Result, RootMarker,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const BINDING_TTL_SECS: u64 = 120;
const BINDING_CLEANUP_AGE_SECS: u64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostKind {
    Agy,
    Dsh,
}

static HOST_KIND: OnceLock<HostKind> = OnceLock::new();

pub(crate) fn current_host() -> HostKind {
    *HOST_KIND.get_or_init(|| HostKind::Agy)
}

pub(crate) fn current_host_dir_name() -> &'static str {
    match current_host() {
        HostKind::Agy => "agy",
        HostKind::Dsh => "dsh",
    }
}

/// Returns the isolated per-host runtime directory (`~/.cuenib/runtime/<host>/`).
pub(crate) fn runtime_dir(root: &Path) -> PathBuf {
    root.join("runtime").join(current_host_dir_name())
}

/// Locks this process to the DSH host identity (`runtime/dsh/`).
/// Must be called before any storage I/O and cannot be changed once set.
pub(crate) fn lock_host(kind: HostKind) -> Result<()> {
    match HOST_KIND.get() {
        Some(existing) if *existing == kind => Ok(()),
        Some(existing) => Err(CuenibError::root_conflict(format!(
            "process host is already locked to {:?}",
            existing
        ))),
        None => {
            let _ = HOST_KIND.set(kind);
            if current_host() == kind {
                Ok(())
            } else {
                Err(CuenibError::root_conflict(
                    "failed to lock process host identity",
                ))
            }
        }
    }
}

pub(crate) fn lock_dsh_host() -> Result<()> {
    lock_host(HostKind::Dsh)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingRecord {
    pub session_id: String,
    pub tool_name: String,
    pub project: Option<String>,
    pub args_hash: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub eager_summary: bool,
    pub expires_at_epoch_secs: u64,
}

pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn home_dir() -> Result<PathBuf> {
    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(profile));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(home));
    }
    Err(CuenibError::io("cannot determine user home directory"))
}

pub fn cuenib_root() -> Result<PathBuf> {
    Ok(home_dir()?.join(".cuenib"))
}

fn validate_existing_root_marker(root: &Path, marker_path: &Path) -> Result<()> {
    if crate::catalog::is_reparse_point(root) || crate::catalog::is_reparse_point(marker_path) {
        return Err(CuenibError::root_conflict(
            "storage root or marker is a reparse point",
        ));
    }
    let bytes = crate::windows::read_safe_file(root, marker_path).map_err(|err| {
        if err.code == "SCOPE_DENIED" || err.code == "UNSAFE_REPLACE" {
            CuenibError::root_conflict(format!("root marker link rejected: {}", err.message))
        } else {
            CuenibError::root_conflict("failed to read cuenib root marker")
        }
    })?;
    let marker: RootMarker = serde_json::from_slice(&bytes)
        .map_err(|_| CuenibError::root_conflict("invalid cuenib root marker"))?;
    if marker.format != ROOT_FORMAT || marker.version != ROOT_VERSION {
        return Err(CuenibError::root_conflict(
            "unsupported cuenib storage root version",
        ));
    }
    // Check existing top-level subdirectories are not reparse points without
    // creating missing knowledge directories on read paths.
    let host_dir = root.join("runtime").join(current_host_dir_name());
    for sub in [
        root.join("global"),
        root.join("projects"),
        root.join("runtime"),
        host_dir,
    ] {
        if crate::catalog::is_reparse_point(&sub) {
            return Err(CuenibError::root_conflict(
                "storage root subdirectory is a reparse point",
            ));
        }
    }
    Ok(())
}

fn inspect_root_state(root: &Path, marker_path: &Path) -> Result<bool> {
    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if crate::catalog::meta_is_reparse_point(&meta) {
                return Err(CuenibError::root_conflict(
                    "storage root or marker is a reparse point",
                ));
            }
            if !meta.is_dir() {
                return Err(CuenibError::root_conflict(
                    "storage root is not a directory",
                ));
            }
        }
        Err(err) => {
            return Err(CuenibError::io(format!(
                "cannot inspect storage root: {err}"
            )));
        }
    }

    match fs::symlink_metadata(marker_path) {
        Ok(_) => {
            validate_existing_root_marker(root, marker_path)?;
            return Ok(true);
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(CuenibError::io(format!(
                "cannot inspect root marker: {err}"
            )));
        }
    }

    let mut entries = fs::read_dir(root)
        .map_err(|err| CuenibError::io(format!("cannot inspect storage root: {err}")))?;
    match entries.next() {
        None => Ok(false),
        Some(Ok(_)) => match fs::symlink_metadata(marker_path) {
            Ok(_) => {
                validate_existing_root_marker(root, marker_path)?;
                Ok(true)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Err(CuenibError::root_conflict(
                    "storage root is non-empty and missing cuenib.root.json",
                ))
            }
            Err(err) => Err(CuenibError::io(format!(
                "cannot inspect root marker: {err}"
            ))),
        },
        Some(Err(err)) => Err(CuenibError::io(format!(
            "failed to read storage root entry: {err}"
        ))),
    }
}

pub fn ensure_root_initialized() -> Result<PathBuf> {
    let home = home_dir()?;
    let root = cuenib_root()?;
    let marker_path = root.join(ROOT_MARKER_FILE);

    // Do NOT reject `home` itself as a reparse point (Windows users may
    // legitimately redirect USERPROFILE via an NTFS junction).
    match fs::symlink_metadata(&root) {
        Ok(meta) => {
            if crate::catalog::meta_is_reparse_point(&meta) {
                return Err(CuenibError::root_conflict(
                    "storage root or marker is a reparse point",
                ));
            }
            if !meta.is_dir() {
                return Err(CuenibError::root_conflict(
                    "storage root is not a directory",
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Err(create_err) = fs::create_dir(&root)
                && create_err.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(CuenibError::io(format!(
                    "failed to create storage root: {create_err}"
                )));
            }
        }
        Err(err) => {
            return Err(CuenibError::io(format!(
                "cannot inspect storage root: {err}"
            )));
        }
    }

    // Re-check marker or non-empty contents before staging a temp marker in parent.
    if inspect_root_state(&root, &marker_path)? {
        return Ok(root);
    }

    let marker = RootMarker {
        format: ROOT_FORMAT.to_string(),
        version: ROOT_VERSION,
    };
    let bytes = serde_json::to_vec_pretty(&marker)
        .map_err(|_| CuenibError::io("failed to serialize root marker"))?;
    let nonce = random_hex(16)?;
    // Stage temp marker OUTSIDE `root` (in its parent `home`) so an interrupted
    // initializer never leaves `root` non-empty without a valid marker.
    let tmp = home.join(format!(".cuenib.root.tmp-{nonce}"));
    let write_res = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| {
            f.write_all(&bytes)?;
            f.sync_all()
        });
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
        return Err(CuenibError::io("failed to write temp root marker"));
    }

    // Re-check root safety and emptiness right before exclusive publish.
    match inspect_root_state(&root, &marker_path) {
        Ok(true) => {
            let _ = fs::remove_file(&tmp);
            return Ok(root);
        }
        Ok(false) => {}
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
    }

    if let Err(move_err) = crate::windows::move_exclusive(&tmp, &marker_path) {
        let _ = fs::remove_file(&tmp);
        return match inspect_root_state(&root, &marker_path) {
            Ok(true) => Ok(root),
            Err(err) => Err(err),
            Ok(false) => Err(move_err),
        };
    }

    let _ = crate::windows::ensure_dir_chain_safe(&root, &["global"], CuenibError::root_conflict)?;
    let _ =
        crate::windows::ensure_dir_chain_safe(&root, &["projects"], CuenibError::root_conflict)?;
    let host_sub = current_host_dir_name();
    let cred_sub = match current_host() {
        HostKind::Agy => "bindings",
        HostKind::Dsh => "dsh-tickets",
    };
    let _ = crate::windows::ensure_dir_chain_safe(
        &root,
        &["runtime", host_sub, cred_sub],
        CuenibError::root_conflict,
    )?;
    let _ = crate::windows::ensure_dir_chain_safe(
        &root,
        &["runtime", host_sub, "sessions"],
        CuenibError::root_conflict,
    )?;
    Ok(root)
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex_encode(&hasher.finalize())
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn random_hex(num_bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf).map_err(|_| CuenibError::io("failed to generate random token"))?;
    Ok(hex_encode(&buf))
}

pub fn is_valid_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn normalize_tool_name(name: &str) -> Option<&str> {
    let stripped = name
        .strip_prefix("mcp_cuenib_cuenib_")
        .or_else(|| name.strip_prefix("cuenib_cuenib_"))
        .or_else(|| name.strip_prefix("mcp_cuenib_"))
        .or_else(|| name.strip_prefix("cuenib_"))
        .unwrap_or(name);
    match stripped {
        "memory_list" | "memory_read" | "memory_write" | "memory_forget" | "memory_restore" => {
            Some(stripped)
        }
        _ => None,
    }
}

/// Recursively sorts JSON object keys and strips `_cuenibBinding` at the top level.
pub fn canonical_args_hash(args: &Value) -> String {
    let normalized = match args {
        Value::Object(map) => {
            let mut filtered = Map::new();
            for (k, v) in map {
                if k == BINDING_FIELD {
                    continue;
                }
                filtered.insert(k.clone(), canonicalize_json(v));
            }
            let mut keys: Vec<String> = filtered.keys().cloned().collect();
            keys.sort();
            let mut sorted = Map::new();
            for k in keys {
                if let Some(v) = filtered.remove(&k) {
                    sorted.insert(k, v);
                }
            }
            Value::Object(sorted)
        }
        other => canonicalize_json(other),
    };
    let bytes = serde_json::to_vec(&normalized).unwrap_or_default();
    sha256_hex(&bytes)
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

pub fn issue_binding(
    session_id: &str,
    tool_name: &str,
    project: Option<&str>,
    args: &Value,
) -> Result<String> {
    issue_call_binding(session_id, tool_name, project, args, false)
}

pub(crate) fn issue_call_binding(
    session_id: &str,
    tool_name: &str,
    project: Option<&str>,
    args: &Value,
    direct: bool,
) -> Result<String> {
    let root = ensure_root_initialized()?;
    let bindings_dir = crate::windows::ensure_dir_chain_safe(
        &root,
        &["runtime", current_host_dir_name(), "bindings"],
        CuenibError::root_conflict,
    )?;

    cleanup_expired_bindings(&bindings_dir);

    let normalized_tool = normalize_tool_name(tool_name)
        .ok_or_else(|| CuenibError::invalid_input("unsupported cuenib tool name"))?;
    let token = random_hex(32)?;
    let eager_summary = direct
        && matches!(
            normalized_tool,
            "memory_list" | "memory_read" | "memory_write"
        );
    let record = BindingRecord {
        session_id: session_id.to_string(),
        tool_name: normalized_tool.to_string(),
        project: project.map(ToOwned::to_owned),
        eager_summary,
        args_hash: canonical_args_hash(&business_args(args, eager_summary)),
        expires_at_epoch_secs: now_epoch_secs().saturating_add(BINDING_TTL_SECS),
    };
    let data = serde_json::to_vec(&record)
        .map_err(|_| CuenibError::io("failed to serialize binding record"))?;
    let target = bindings_dir.join(format!("{token}.json"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map_err(|_| CuenibError::io("failed to create binding record"))?;
    file.write_all(&data)
        .and_then(|_| file.sync_all())
        .map_err(|_| CuenibError::io("failed to flush binding record"))?;
    Ok(token)
}

fn cleanup_expired_bindings(dir: &Path) {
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
        if age > BINDING_CLEANUP_AGE_SECS || (age > BINDING_TTL_SECS && now > 0) {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Validates and atomically consumes a one-time binding produced by `PreToolUse`.
///
/// Expected input shape:
/// ```json
/// {
///   "toolName": "memory_list",
///   "arguments": { ... },
///   "_meta": { "antigravity.google/conversation_id": "..." }
/// }
/// ```
pub fn bind(input: &Value) -> Result<Context> {
    bind_call(input).map(|(ctx, _)| ctx)
}

pub(crate) fn bind_call(input: &Value) -> Result<(Context, Value)> {
    let session_id = input
        .get("_meta")
        .and_then(|m| m.get(CONVERSATION_META_KEY))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CuenibError::untrusted("missing current conversation session id"))?;

    let raw_tool = input
        .get("toolName")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CuenibError::untrusted("missing tool name"))?;
    let tool_name = normalize_tool_name(raw_tool)
        .ok_or_else(|| CuenibError::untrusted("unrecognized cuenib tool name"))?;

    let arguments = input
        .get("arguments")
        .ok_or_else(|| CuenibError::untrusted("missing tool arguments"))?;
    let token = arguments
        .get(BINDING_FIELD)
        .and_then(|v| v.as_str())
        .ok_or_else(|| CuenibError::untrusted("missing PreToolUse binding token"))?;

    if !is_valid_token(token) {
        return Err(CuenibError::untrusted("invalid binding token format"));
    }

    let root = ensure_root_initialized()?;
    let bindings_dir = runtime_dir(&root).join("bindings");
    if crate::catalog::is_reparse_point(&root.join("runtime"))
        || crate::catalog::is_reparse_point(&runtime_dir(&root))
        || crate::catalog::is_reparse_point(&bindings_dir)
    {
        return Err(CuenibError::root_conflict(
            "bindings runtime directory is a reparse point",
        ));
    }
    let binding_path = bindings_dir.join(format!("{token}.json"));
    crate::windows::verify_existing_file_safe(&bindings_dir, &binding_path)?;
    let claim_path = bindings_dir.join(format!(
        "{token}.claimed.{}",
        random_hex(8).unwrap_or_else(|_| std::process::id().to_string())
    ));

    // Atomically claim the binding file so concurrent or replayed calls cannot reuse it.
    if fs::rename(&binding_path, &claim_path).is_err() {
        return Err(CuenibError::untrusted(
            "missing, expired, or already-used binding token",
        ));
    }

    let bytes = crate::windows::read_safe_file(&bindings_dir, &claim_path);
    let _ = fs::remove_file(&claim_path);
    let bytes = bytes.map_err(|_| CuenibError::untrusted("failed to consume binding token"))?;

    let record: BindingRecord = serde_json::from_slice(&bytes)
        .map_err(|_| CuenibError::untrusted("corrupt binding record"))?;

    if now_epoch_secs() > record.expires_at_epoch_secs {
        return Err(CuenibError::untrusted("binding token has expired"));
    }
    if record.session_id != session_id {
        return Err(CuenibError::untrusted(
            "binding token does not belong to this session",
        ));
    }
    if record.tool_name != tool_name {
        return Err(CuenibError::untrusted(
            "binding token does not match this tool",
        ));
    }
    let clean_args = business_args(arguments, record.eager_summary);
    let actual_hash = canonical_args_hash(&clean_args);
    if record.args_hash != actual_hash {
        return Err(CuenibError::untrusted(
            "binding token does not match tool arguments",
        ));
    }

    Ok((
        Context {
            session: session_id.to_string(),
            project: record.project,
        },
        clean_args,
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadStamp {
    pub revision: String,
    pub instance: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub last_read: BTreeMap<String, ReadStamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_digest: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub delivered_entries: BTreeMap<String, String>,
    #[serde(default)]
    pub pending_delivery: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalidated_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_delivery_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_digest: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_entries: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extractor: Option<crate::extractor::turn::AgyCollectorState>,
}

/// Records an explicit `memory_write` result on the active AGY turn without
/// discarding the rest of the turn's troubleshooting context.
pub(crate) fn record_explicit_write_locked(
    root: &Path,
    session_id: &str,
    scope: crate::contracts::Scope,
    id: &str,
    revision: &str,
) {
    let mut state = load_session_state(root, session_id);
    let Some(ext) = state.extractor.as_mut() else {
        return;
    };
    let Some(active) = ext.active_turn.as_mut() else {
        return;
    };
    if active
        .explicit_writes
        .iter()
        .any(|w| w.scope == scope && w.id == id && w.revision == revision)
    {
        return;
    }
    active
        .explicit_writes
        .push(crate::extractor::turn::ExplicitWriteRef {
            scope,
            id: id.to_string(),
            revision: revision.to_string(),
        });
    save_session_state(root, session_id, &state);
}

pub fn session_state_path(root: &Path, session_id: &str) -> PathBuf {
    let key = sha256_hex(session_id.as_bytes());
    runtime_dir(root)
        .join("sessions")
        .join(format!("{}.json", &key[..32]))
}

pub fn load_session_state(root: &Path, session_id: &str) -> SessionState {
    let dir = runtime_dir(root).join("sessions");
    let path = session_state_path(root, session_id);
    if crate::catalog::is_reparse_point(&root.join("runtime"))
        || crate::catalog::is_reparse_point(&runtime_dir(root))
        || crate::catalog::is_reparse_point(&dir)
        || crate::catalog::is_reparse_point(&path)
    {
        return SessionState::default();
    }
    crate::windows::read_instance(&path)
        .ok()
        .and_then(|(b, _)| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub(crate) fn try_save_session_state(root: &Path, session_id: &str, state: &SessionState) -> bool {
    let Ok(dir) = crate::windows::ensure_dir_chain_safe(
        root,
        &["runtime", current_host_dir_name(), "sessions"],
        CuenibError::root_conflict,
    ) else {
        return false;
    };
    let path = session_state_path(root, session_id);
    let Ok(bytes) = serde_json::to_vec(state) else {
        return false;
    };
    crate::windows::write_safe_replace_ephemeral(&dir, &path, &bytes).is_ok()
}

pub fn save_session_state(root: &Path, session_id: &str, state: &SessionState) {
    let _ = try_save_session_state(root, session_id, state);
}

// AGY may drop or rewrite the display summary between PreToolUse and MCP.
// Only a direct call can opt in; wrapped Arguments and nested fields are business data.
fn business_args(args: &Value, eager_summary: bool) -> Value {
    let mut clean = strip_internal_fields(args);
    if eager_summary
        && let Some(map) = clean.as_object_mut()
        && map.get("toolSummary").is_some_and(Value::is_string)
    {
        map.remove("toolSummary");
    }
    clean
}

pub fn strip_internal_fields(args: &Value) -> Value {
    match args {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if k == BINDING_FIELD {
                    continue;
                }
                out.insert(k.clone(), v.clone());
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}
