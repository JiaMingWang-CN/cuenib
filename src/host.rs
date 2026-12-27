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
pub(crate) fn lock_dsh_host() -> Result<()> {
    match HOST_KIND.get() {
        Some(HostKind::Dsh) => Ok(()),
        Some(HostKind::Agy) => Err(CuenibError::root_conflict(
            "process host is already locked to AGY",
        )),
        None => {
            let _ = HOST_KIND.set(HostKind::Dsh);
            if current_host() == HostKind::Dsh {
                Ok(())
            } else {
                Err(CuenibError::root_conflict(
                    "failed to lock process host to DSH",
                ))
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingRecord {
    pub session_id: String,
    pub tool_name: String,
    pub project: Option<String>,
    pub args_hash: String,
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
    let record = BindingRecord {
        session_id: session_id.to_string(),
        tool_name: normalized_tool.to_string(),
        project: project.map(ToOwned::to_owned),
        args_hash: canonical_args_hash(args),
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
    let actual_hash = canonical_args_hash(arguments);
    if record.args_hash != actual_hash {
        return Err(CuenibError::untrusted(
            "binding token does not match tool arguments",
        ));
    }

    Ok(Context {
        session: session_id.to_string(),
        project: record.project,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadStamp {
    pub revision: String,
    pub instance: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PendingTaskCandidate {
    Stage,
    Wrapup,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskReminderState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checklist_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub checklist_total: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub checklist_max_done: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub checklist_last_done: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub checklist_all_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_candidate: Option<PendingTaskCandidate>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stage_or_fallback_reminded: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub wrapup_reminded: bool,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub auto_reminder_count: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_auto_call_index: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_progress_inv: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub progress_anchor_pending: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mutation_cooldown_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutation_cooldown_until_inv: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub turn_suppressed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_step_idx: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen_tool_call_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_input_hash: Option<String>,
}

impl TaskReminderState {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn reset_turn(&mut self) {
        let last_user_input_hash = self.last_user_input_hash.take();
        *self = Self {
            last_user_input_hash,
            ..Self::default()
        };
    }

    pub fn has_checklist(&self) -> bool {
        self.checklist_fingerprint.is_some()
    }

    pub fn clear_checklist(&mut self) -> bool {
        let changed = self.checklist_fingerprint.is_some()
            || self.checklist_total != 0
            || self.checklist_max_done != 0
            || self.checklist_last_done != 0
            || self.checklist_all_completed
            || self.pending_candidate.is_some()
            || self.progress_anchor_pending
            || self.last_progress_inv.is_some();
        self.checklist_fingerprint = None;
        self.checklist_total = 0;
        self.checklist_max_done = 0;
        self.checklist_last_done = 0;
        self.checklist_all_completed = false;
        self.pending_candidate = None;
        self.progress_anchor_pending = false;
        self.last_progress_inv = None;
        changed
    }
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
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub turns_since_reminder: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reminded_steps: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub long_loop_reminded: bool,
    #[serde(default, skip_serializing_if = "TaskReminderState::is_default")]
    pub task: TaskReminderState,
}

/// Resets reminder counters while the caller already holds `SessionLock`
/// for `session_id`.
pub(crate) fn record_tool_activity_locked(root: &Path, session_id: &str, is_mutation: bool) {
    let mut state = load_session_state(root, session_id);
    let mut changed = false;
    if state.turns_since_reminder != 0 {
        state.turns_since_reminder = 0;
        changed = true;
    }
    if is_mutation {
        if !state.long_loop_reminded {
            state.long_loop_reminded = true;
            changed = true;
        }
        if !state.task.mutation_cooldown_pending {
            state.task.mutation_cooldown_pending = true;
            changed = true;
        }
        if state.task.mutation_cooldown_until_inv.is_some() {
            state.task.mutation_cooldown_until_inv = None;
            changed = true;
        }
        if state.task.pending_candidate.is_some() {
            state.task.pending_candidate = None;
            changed = true;
        }
    }
    if !changed {
        return;
    }
    save_session_state(root, session_id, &state);
}

/// Resets reminder counters after a successful Cuenib memory tool call.
/// Only mutating operations suppress the legacy long-loop wrap-up reminder for
/// the current turn and start the 5-call cooldown for checklist-triggered
/// reminders so a read-only `memory_list` dedup check at turn start does not
/// silence end-of-loop or stage reminders.
pub fn record_tool_activity(session_id: &str, is_mutation: bool) {
    let Ok(root) = ensure_root_initialized() else {
        return;
    };
    let Ok(_lock) = crate::windows::SessionLock::acquire(&root, session_id) else {
        return;
    };
    record_tool_activity_locked(&root, session_id, is_mutation);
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
