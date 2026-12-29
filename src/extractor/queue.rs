use crate::contracts::{CuenibError, Result};
use crate::extractor::turn::{CollectedTurn, read_generation_if_present, session_hash};
use crate::host::current_host_dir_name;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SEEN_TURN_IDS: usize = 256;
pub const QUEUE_VERSION: u32 = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    #[serde(default)]
    pub current_goal: String,
    #[serde(default)]
    pub completed: Vec<String>,
    #[serde(default)]
    pub key_decisions: Vec<String>,
    #[serde(default)]
    pub pitfalls_and_fixes: Vec<String>,
    #[serde(default)]
    pub unresolved: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchCheckpoint {
    pub batch_id: String,
    pub upto_seq: u64,
    #[serde(default)]
    pub segment_index: usize,
    pub summary_after_step1: SessionSummary,
    #[serde(default)]
    pub committed_action_keys: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueState {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub generation: String,
    #[serde(default)]
    pub target_fingerprint: String,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub last_enqueued_seq: u64,
    #[serde(default)]
    pub last_consumed_seq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen_turn_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<SessionSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<BatchCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until_epoch_secs: Option<u64>,
    #[serde(default)]
    pub last_result: String,
    #[serde(default)]
    pub skipped_count: u32,
    #[serde(default)]
    pub omitted_turns: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnqueueResult {
    Enqueued { seq: u64 },
    Duplicate,
    Suppressed,
    StaleGeneration,
}

pub fn extractor_base_dir(root: &Path) -> PathBuf {
    root.join("runtime")
        .join(current_host_dir_name())
        .join("extractor")
}

pub fn queue_state_path(root: &Path, session_id: &str) -> PathBuf {
    extractor_base_dir(root).join(format!("{}.state.json", session_hash(session_id)))
}

pub fn session_queue_dir(root: &Path, session_id: &str) -> PathBuf {
    extractor_base_dir(root)
        .join("queue")
        .join(session_hash(session_id))
}

fn ensure_queue_dirs(root: &Path, session_id: &str) -> Result<(PathBuf, PathBuf)> {
    let base = crate::windows::ensure_dir_chain_safe(
        root,
        &["runtime", current_host_dir_name(), "extractor"],
        CuenibError::root_conflict,
    )?;
    let hash = session_hash(session_id);
    let qdir = crate::windows::ensure_dir_chain_safe(
        root,
        &[
            "runtime",
            current_host_dir_name(),
            "extractor",
            "queue",
            &hash,
        ],
        CuenibError::root_conflict,
    )?;
    Ok((base, qdir))
}

pub fn load_queue_state_checked(root: &Path, session_id: &str) -> Result<Option<QueueState>> {
    let base = extractor_base_dir(root);
    let path = queue_state_path(root, session_id);
    if crate::catalog::is_reparse_point(&base) || crate::catalog::is_reparse_point(&path) {
        return Err(CuenibError::scope_denied(
            "queue state path is a reparse point",
        ));
    }
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(CuenibError::io(format!(
                "failed to inspect queue state: {err}"
            )));
        }
        Ok(_) => {}
    }
    let bytes = crate::windows::read_safe_file(&base, &path)?;
    let state: QueueState = serde_json::from_slice(&bytes)
        .map_err(|_| CuenibError::corrupt_file("queue state JSON is invalid"))?;
    if state.version != QUEUE_VERSION || state.last_consumed_seq > state.last_enqueued_seq {
        return Err(CuenibError::corrupt_file("corrupt queue state invariant"));
    }
    Ok(Some(state))
}

pub fn load_queue_state(root: &Path, session_id: &str) -> QueueState {
    load_queue_state_checked(root, session_id)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub fn save_queue_state(root: &Path, session_id: &str, state: &QueueState) -> Result<()> {
    let dir = crate::windows::ensure_dir_chain_safe(
        root,
        &["runtime", current_host_dir_name(), "extractor"],
        CuenibError::root_conflict,
    )?;
    let path = queue_state_path(root, session_id);
    let bytes = serde_json::to_vec(state)
        .map_err(|_| CuenibError::io("failed to serialize queue state"))?;
    crate::windows::write_safe_replace_ephemeral(&dir, &path, &bytes)
}

fn parse_seq_from_filename(name: &str) -> Option<u64> {
    let (prefix, _) = name.split_once('-')?;
    if !name.ends_with(".json") {
        return None;
    }
    prefix.parse::<u64>().ok()
}

/// Persists a `CollectedTurn` into the per-session file queue BEFORE advancing
/// `last_enqueued_seq`. Deduplicates by `turn_id` and rejects suppressed or
/// stale-generation turns.
///
/// Caller must already hold `SessionLock` for `turn.session_id`.
pub fn enqueue_turn_locked(root: &Path, turn: &CollectedTurn) -> Result<EnqueueResult> {
    if turn.session_id.trim().is_empty() || turn.turn_id.trim().is_empty() {
        return Err(CuenibError::invalid_input(
            "turn missing session_id or turn_id",
        ));
    }
    if crate::session::matches_suppression(turn.primary_user_text()) {
        return Ok(EnqueueResult::Suppressed);
    }
    match read_generation_if_present(root, &turn.session_id)? {
        Some(cur) if cur != turn.generation => return Ok(EnqueueResult::StaleGeneration),
        None => return Ok(EnqueueResult::StaleGeneration),
        Some(_) => {}
    }

    let (base, qdir) = ensure_queue_dirs(root, &turn.session_id)?;
    let mut state = match load_queue_state_checked(root, &turn.session_id)? {
        Some(existing) => existing,
        None => QueueState {
            version: QUEUE_VERSION,
            generation: turn.generation.clone(),
            target_fingerprint: turn.target_fingerprint.clone(),
            project: turn.project.clone(),
            ..Default::default()
        },
    };

    if state.seen_turn_ids.iter().any(|id| id == &turn.turn_id) {
        return Ok(EnqueueResult::Duplicate);
    }

    // Also inspect existing unconsumed queue files in case a crash happened
    // after persisting a record file but before updating QueueState.
    let mut max_disk_seq = state.last_enqueued_seq;
    if let Ok(entries) = fs::read_dir(&qdir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if crate::catalog::is_reparse_point(&p) || !p.is_file() {
                continue;
            }
            let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(s) = parse_seq_from_filename(fname)
                && s > max_disk_seq
            {
                max_disk_seq = s;
            }
            if let Ok(bytes) = crate::windows::read_safe_file(&qdir, &p)
                && let Ok(existing) = serde_json::from_slice::<CollectedTurn>(&bytes)
                && existing.turn_id == turn.turn_id
            {
                if !state.seen_turn_ids.iter().any(|id| id == &turn.turn_id) {
                    state.seen_turn_ids.push(turn.turn_id.clone());
                }
                state.last_enqueued_seq = max_disk_seq;
                let _ = save_queue_state(root, &turn.session_id, &state);
                return Ok(EnqueueResult::Duplicate);
            }
        }
    }

    let seq = max_disk_seq.saturating_add(1);
    let prefix: String = turn
        .turn_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(12)
        .collect();
    let file_path = qdir.join(format!("{seq:020}-{prefix}.json"));
    let payload =
        serde_json::to_vec(turn).map_err(|_| CuenibError::io("failed to serialize queued turn"))?;
    // Persist the queue record FIRST before advancing state.
    crate::windows::write_safe_replace_ephemeral(&qdir, &file_path, &payload)?;

    state.generation = turn.generation.clone();
    state.target_fingerprint = turn.target_fingerprint.clone();
    state.project = turn.project.clone();
    state.last_enqueued_seq = seq;
    state.seen_turn_ids.push(turn.turn_id.clone());
    if state.seen_turn_ids.len() > MAX_SEEN_TURN_IDS {
        let drop_n = state.seen_turn_ids.len() - MAX_SEEN_TURN_IDS;
        state.seen_turn_ids.drain(..drop_n);
    }
    let state_bytes = serde_json::to_vec(&state)
        .map_err(|_| CuenibError::io("failed to serialize queue state"))?;
    crate::windows::write_safe_replace_ephemeral(
        &base,
        &queue_state_path(root, &turn.session_id),
        &state_bytes,
    )?;

    Ok(EnqueueResult::Enqueued { seq })
}

pub type PendingTurnRecord = (u64, PathBuf, CollectedTurn);

pub fn load_pending_records(
    root: &Path,
    session_id: &str,
) -> Result<(QueueState, Vec<PendingTurnRecord>)> {
    let qdir = session_queue_dir(root, session_id);
    let state = load_queue_state_checked(root, session_id)?.unwrap_or_else(|| QueueState {
        version: QUEUE_VERSION,
        ..Default::default()
    });
    if !qdir.exists() {
        return Ok((state, Vec::new()));
    }
    if crate::catalog::is_reparse_point(&qdir) {
        return Err(CuenibError::scope_denied(
            "queue directory is a reparse point",
        ));
    }
    let mut records = Vec::new();
    let entries = fs::read_dir(&qdir)
        .map_err(|_| CuenibError::io("failed to read session queue directory"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if crate::catalog::is_reparse_point(&path) || !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(seq) = parse_seq_from_filename(fname) else {
            continue;
        };
        // Never delete queue files on the read path; only purge after confirmed commit.
        if seq <= state.last_consumed_seq {
            continue;
        }
        let Ok(bytes) = crate::windows::read_safe_file(&qdir, &path) else {
            continue;
        };
        if let Ok(turn) = serde_json::from_slice::<CollectedTurn>(&bytes) {
            records.push((seq, path, turn));
        }
    }
    records.sort_by_key(|(seq, _, _)| *seq);
    Ok((state, records))
}

pub fn purge_consumed_records(root: &Path, session_id: &str, upto_seq: u64) {
    let qdir = session_queue_dir(root, session_id);
    if !qdir.exists() || crate::catalog::is_reparse_point(&qdir) {
        return;
    }
    let Ok(entries) = fs::read_dir(&qdir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if crate::catalog::is_reparse_point(&path) || !path.is_file() {
            continue;
        }
        if let Some(fname) = path.file_name().and_then(|n| n.to_str())
            && let Some(seq) = parse_seq_from_filename(fname)
            && seq <= upto_seq
        {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Removes any queued turns, summary, and checkpoint belonging to a previous
/// forgetting generation so forgotten facts cannot be written back.
///
/// Fails closed: if the generation file or queue state is missing, unreadable,
/// or corrupt, NO queue files are deleted.
pub fn purge_stale_generation(root: &Path, session_id: &str) {
    let expected = match read_generation_if_present(root, session_id) {
        Ok(Some(g)) => g,
        Ok(None) | Err(_) => return,
    };

    let qdir = session_queue_dir(root, session_id);
    if qdir.exists()
        && !crate::catalog::is_reparse_point(&qdir)
        && let Ok(entries) = fs::read_dir(&qdir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if crate::catalog::is_reparse_point(&path) || !path.is_file() {
                continue;
            }
            let Ok(bytes) = crate::windows::read_safe_file(&qdir, &path) else {
                continue;
            };
            let Ok(turn) = serde_json::from_slice::<CollectedTurn>(&bytes) else {
                continue;
            };
            if turn.generation != expected {
                let _ = fs::remove_file(&path);
            }
        }
    }

    let Ok(Some(mut state)) = load_queue_state_checked(root, session_id) else {
        return;
    };
    let mut dirty = false;
    if state
        .summary_generation
        .as_deref()
        .is_some_and(|g| g != expected)
    {
        state.summary = None;
        state.summary_project = None;
        state.summary_generation = None;
        dirty = true;
    }
    if !state.generation.is_empty() && state.generation != expected {
        state.generation = expected;
        state.checkpoint = None;
        state.cooldown_until_epoch_secs = None;
        dirty = true;
    }
    if dirty {
        let _ = save_queue_state(root, session_id, &state);
    }
}
