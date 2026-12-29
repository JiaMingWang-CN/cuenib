use crate::contracts::{CuenibError, Result, Scope};
use crate::host::{current_host_dir_name, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const TURN_SCHEMA_VERSION: u32 = 2;
pub const MAX_DSH_PAYLOAD_BYTES: usize = 512 * 1024;
pub const MAX_TOOL_CONTENT_BYTES: usize = 16 * 1024;
pub const MAX_STAGED_TOOLS: usize = 64;
pub const MAX_AGY_READ_BYTES: u64 = 16 * 1024 * 1024;
const TAIL_SEARCH_BYTES: u64 = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnEndStatus {
    Completed,
    Cancelled,
    Error,
    Other(String),
}

impl TurnEndStatus {
    pub fn as_str(&self) -> &str {
        match self {
            TurnEndStatus::Completed => "completed",
            TurnEndStatus::Cancelled => "cancelled",
            TurnEndStatus::Error => "error",
            TurnEndStatus::Other(s) => s.as_str(),
        }
    }

    pub fn from_agy(reason: &str, has_error: bool) -> Self {
        if has_error {
            return TurnEndStatus::Error;
        }
        let lower = reason.trim().to_ascii_lowercase();
        if lower == "no_tool_call" {
            TurnEndStatus::Completed
        } else if lower.contains("cancel") || lower.contains("abort") || lower.contains("interrupt")
        {
            TurnEndStatus::Cancelled
        } else if lower.contains("error") || lower.contains("fail") {
            TurnEndStatus::Error
        } else {
            TurnEndStatus::Other(if reason.trim().is_empty() {
                "unknown".to_string()
            } else {
                reason.trim().to_string()
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExplicitWriteRef {
    pub scope: Scope,
    pub id: String,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum TurnEvent {
    User {
        text: String,
    },
    Assistant {
        text: String,
    },
    ToolCall {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_call_id: Option<String>,
        name: String,
        #[serde(default)]
        arguments: Value,
    },
    ToolResult {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        content: String,
        #[serde(default)]
        is_error: bool,
        #[serde(default)]
        truncated: bool,
        #[serde(default)]
        unknown_link: bool,
    },
}

/// Optional local-only pointer retained inside a queued AGY turn when `Stop`
/// fires before the transcript has finished flushing the final reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgyDeferredSource {
    pub transcript_path: String,
    pub file_instance: String,
    pub start_offset: u64,
    #[serde(default)]
    pub fallback_user_text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged_tools: Vec<StagedToolResult>,
    pub stopped_at_epoch_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CollectedTurn {
    pub v: u32,
    pub host: String,
    pub session_id: String,
    #[serde(default)]
    pub project: Option<String>,
    pub history_version: String,
    pub turn_id: String,
    pub input_anchor: String,
    pub end_status: TurnEndStatus,
    pub generation: String,
    pub target_fingerprint: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub explicit_writes: Vec<ExplicitWriteRef>,
    #[serde(default)]
    pub events: Vec<TurnEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agy_deferred: Option<AgyDeferredSource>,
}

pub fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

impl CollectedTurn {
    pub fn primary_user_text(&self) -> &str {
        self.events
            .iter()
            .find_map(|ev| match ev {
                TurnEvent::User { text } => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or("")
    }
}

pub fn stable_turn_id(
    host: &str,
    session_id: &str,
    history_version: &str,
    input_anchor: &str,
) -> String {
    let hex =
        sha256_hex(format!("{host}\0{session_id}\0{history_version}\0{input_anchor}").as_bytes());
    hex[..32].to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedToolResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_idx: Option<u64>,
    pub content: String,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveAgyTurn {
    pub turn_id: String,
    pub input_anchor: String,
    #[serde(default)]
    pub project: Option<String>,
    pub transcript_path: String,
    pub file_instance: String,
    pub start_offset: u64,
    #[serde(default)]
    pub user_line_end_offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_step_index: Option<u64>,
    #[serde(default)]
    pub user_text: String,
    pub user_input_hash: String,
    #[serde(default)]
    pub suppressed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub explicit_writes: Vec<ExplicitWriteRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged_tools: Vec<StagedToolResult>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyCollectorState {
    #[serde(default)]
    pub collector_version: u32,
    #[serde(default)]
    pub history_version: String,
    #[serde(default)]
    pub generation: String,
    #[serde(default)]
    pub target_fingerprint: String,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_instance: Option<String>,
    #[serde(default)]
    pub complete_line_end_offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_anchor_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn: Option<ActiveAgyTurn>,
}

pub fn session_hash(session_id: &str) -> String {
    sha256_hex(session_id.as_bytes())[..32].to_string()
}

pub fn generation_path(root: &Path, session_id: &str) -> PathBuf {
    root.join("runtime")
        .join(current_host_dir_name())
        .join("extractor")
        .join(format!("{}.generation", session_hash(session_id)))
}

pub(crate) fn ensure_or_read_generation(root: &Path, session_id: &str) -> Result<String> {
    let dir = crate::windows::ensure_dir_chain_safe(
        root,
        &["runtime", current_host_dir_name(), "extractor"],
        CuenibError::root_conflict,
    )?;
    if let Some(existing) = read_generation_if_present(root, session_id)? {
        return Ok(existing);
    }
    let path = generation_path(root, session_id);
    let generation = crate::host::random_hex(16)?;
    match crate::windows::exclusive_create_via_move(&dir, &path, generation.as_bytes()) {
        Ok(()) => Ok(generation),
        Err(e) if e.code == "EXISTS" => read_generation_if_present(root, session_id)?.ok_or(e),
        Err(e) => Err(e),
    }
}

pub(crate) fn read_generation_if_present(root: &Path, session_id: &str) -> Result<Option<String>> {
    let dir = root
        .join("runtime")
        .join(current_host_dir_name())
        .join("extractor");
    let path = generation_path(root, session_id);
    if crate::catalog::is_reparse_point(&dir) || crate::catalog::is_reparse_point(&path) {
        return Err(CuenibError::scope_denied(
            "extractor generation path is a reparse point",
        ));
    }
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(CuenibError::io(format!(
            "failed to inspect generation file: {err}"
        ))),
        Ok(_) => {
            let bytes = crate::windows::read_safe_file(&dir, &path)?;
            let generation = String::from_utf8(bytes)
                .map_err(|_| CuenibError::io("invalid generation file encoding"))?;
            let trimmed = generation.trim();
            if trimmed.len() != 32 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(CuenibError::corrupt_file("invalid generation file"));
            }
            Ok(Some(trimmed.to_string()))
        }
    }
}

pub(crate) fn rotate_generation_if_present(root: &Path, session_id: &str) -> Result<()> {
    let dir = root
        .join("runtime")
        .join(current_host_dir_name())
        .join("extractor");
    let path = generation_path(root, session_id);
    if crate::catalog::is_reparse_point(&dir) || crate::catalog::is_reparse_point(&path) {
        return Err(CuenibError::scope_denied(
            "extractor generation path is a reparse point",
        ));
    }
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(CuenibError::io(format!(
                "failed to inspect generation file: {err}"
            )));
        }
        Ok(_) => {}
    }
    let next_gen = crate::host::random_hex(16)?;
    crate::windows::write_safe_replace(&dir, &path, next_gen.as_bytes())
}

pub fn redact_sensitive(input: &str, api_key: Option<&str>) -> String {
    let mut out = input.to_string();

    if let Some(key) = api_key.map(str::trim).filter(|k| k.len() >= 4) {
        out = out.replace(key, "[REDACTED]");
    }

    for header in [
        "-----BEGIN PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "-----BEGIN EC PRIVATE KEY-----",
        "-----BEGIN ENCRYPTED PRIVATE KEY-----",
        "-----BEGIN DSA PRIVATE KEY-----",
    ] {
        let footer = header.replace("BEGIN", "END");
        while let Some(start) = out.find(header) {
            let end = out[start..]
                .find(&footer)
                .map_or(out.len(), |offset| start + offset + footer.len());
            out.replace_range(start..end, "[REDACTED]");
        }
    }

    let mut idx = 0;
    while let Some(rel) = out[idx..].find("Bearer ") {
        let pos = idx + rel;
        let tok_start = pos + 7;
        let tok_len = out[tok_start..]
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != '"' && *c != '\'' && *c != ',' && *c != ';')
            .map(char::len_utf8)
            .sum::<usize>();
        if tok_len >= 8 {
            out.replace_range(tok_start..tok_start + tok_len, "[REDACTED]");
            idx = tok_start + "[REDACTED]".len();
        } else {
            idx = tok_start;
        }
    }

    for (prefix, min_len) in [
        ("sk-", 16usize),
        ("AKIA", 12usize),
        ("ghp_", 16usize),
        ("github_pat_", 16usize),
        ("AIza", 16usize),
    ] {
        let mut start = 0;
        while let Some(rel) = out[start..].find(prefix) {
            let pos = start + rel;
            let rest_start = pos + prefix.len();
            let mut char_count = 0usize;
            let mut byte_len = 0usize;
            for ch in out[rest_start..].chars() {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                    char_count += 1;
                    byte_len += ch.len_utf8();
                } else {
                    break;
                }
            }
            if char_count >= min_len {
                out.replace_range(pos..rest_start + byte_len, "[REDACTED]");
                start = pos + "[REDACTED]".len();
            } else {
                start = rest_start;
            }
        }
    }

    out
}

pub fn extract_user_request_text(raw: &str) -> String {
    if let Some(start) = raw.find("<USER_REQUEST>") {
        let after = &raw[start + "<USER_REQUEST>".len()..];
        if let Some(end) = after.find("</USER_REQUEST>") {
            return after[..end].trim().to_string();
        }
        return after.trim().to_string();
    }
    let mut cleaned = raw.to_string();
    for tag in ["ADDITIONAL_METADATA", "USER_SETTINGS_CHANGE"] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        while let Some(s) = cleaned.find(&open) {
            if let Some(e_rel) = cleaned[s..].find(&close) {
                cleaned.replace_range(s..s + e_rel + close.len(), "");
            } else {
                cleaned.truncate(s);
                break;
            }
        }
    }
    cleaned.trim().to_string()
}

pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_string(), true)
}

fn truncate_chars_head_tail(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars <= 40 {
        return s.chars().take(max_chars).collect();
    }
    let keep = max_chars - 24;
    let head_len = keep / 2;
    let tail_len = keep - head_len;
    let head: String = s.chars().take(head_len).collect();
    let tail: String = s.chars().skip(count - tail_len).collect();
    let omitted = count - head_len - tail_len;
    format!("{head}\n[...omitted {omitted} chars...]\n{tail}")
}

fn is_file_read_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "read_file" | "view_file" | "read" | "view_file_outline" | "view_code_item"
    )
}

fn is_code_mutation_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "write_file"
            | "edit_file"
            | "apply_patch"
            | "apply_edits"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "write_to_file"
            | "write"
            | "edit"
            | "replace"
            | "mcp_agy-fast_fast_apply_edits"
    )
}

fn is_verify_or_exec_tool(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "run_command"
            | "bash"
            | "shell"
            | "run_code"
            | "command_status"
            | "mcp_agy-fast_fast_run_checks"
    )
}

pub fn has_substantive_event(turn: &CollectedTurn) -> bool {
    if turn.end_status != TurnEndStatus::Completed {
        return false;
    }
    let mut call_names: Vec<(Option<&str>, &str)> = Vec::new();
    let mut saw_error = false;
    let mut had_error_then_verified = false;
    let mut had_successful_mutation = false;

    for ev in &turn.events {
        match ev {
            TurnEvent::ToolCall { call_id, name, .. } => {
                call_names.push((call_id.as_deref(), name.as_str()));
            }
            TurnEvent::ToolResult {
                call_id,
                name,
                is_error,
                ..
            } => {
                let resolved_name = name.as_deref().or_else(|| {
                    call_id.as_deref().and_then(|cid| {
                        call_names
                            .iter()
                            .rev()
                            .find(|(id, _)| *id == Some(cid))
                            .map(|(_, n)| *n)
                    })
                });
                if *is_error {
                    saw_error = true;
                } else {
                    if resolved_name.is_some_and(is_code_mutation_tool) {
                        had_successful_mutation = true;
                    }
                    if saw_error
                        && resolved_name
                            .is_some_and(|n| is_code_mutation_tool(n) || is_verify_or_exec_tool(n))
                    {
                        had_error_then_verified = true;
                    }
                }
            }
            _ => {}
        }
    }

    had_successful_mutation || had_error_then_verified
}

fn summarize_tool_args(name: &str, args: &Value, api_key: Option<&str>) -> String {
    let Some(obj) = args.as_object() else {
        let raw = args.to_string();
        if raw == "null" || raw.is_empty() {
            return String::new();
        }
        return truncate_chars_head_tail(&redact_sensitive(&raw, api_key), 240);
    };
    let mut parts = Vec::new();
    if is_file_read_tool(name) {
        for key in ["Path", "path", "file_path", "AbsolutePath"] {
            if let Some(v) = obj.get(key).and_then(Value::as_str) {
                parts.push(format!("path={}", redact_sensitive(v, api_key)));
                break;
            }
        }
        let s = obj
            .get("StartLine")
            .or_else(|| obj.get("startLine"))
            .and_then(Value::as_u64);
        let e = obj
            .get("EndLine")
            .or_else(|| obj.get("endLine"))
            .and_then(Value::as_u64);
        if let (Some(s), Some(e)) = (s, e) {
            parts.push(format!("lines={s}-{e}"));
        }
        return parts.join(" ");
    }
    if is_code_mutation_tool(name) {
        for key in ["Path", "path", "file_path", "TargetFile"] {
            if let Some(v) = obj.get(key).and_then(Value::as_str) {
                parts.push(format!("path={}", redact_sensitive(v, api_key)));
                break;
            }
        }
        for key in ["Target", "target"] {
            if let Some(v) = obj.get(key).and_then(Value::as_str) {
                parts.push(format!(
                    "target={}",
                    truncate_chars_head_tail(&redact_sensitive(v, api_key), 180)
                ));
                break;
            }
        }
        for key in ["Replacement", "replacement", "Content", "content"] {
            if let Some(v) = obj.get(key).and_then(Value::as_str) {
                parts.push(format!(
                    "new={}",
                    truncate_chars_head_tail(&redact_sensitive(v, api_key), 220)
                ));
                break;
            }
        }
        if let Some(edits) = obj.get("edits").and_then(Value::as_array) {
            parts.push(format!("edits={} items", edits.len()));
        }
        if let Some(patch) = obj
            .get("patch")
            .or_else(|| obj.get("input"))
            .and_then(Value::as_str)
        {
            parts.push(truncate_chars_head_tail(
                &redact_sensitive(patch, api_key),
                360,
            ));
        }
        return parts.join(" ");
    }
    for key in ["CommandLine", "command", "cmd", "code", "query", "pattern"] {
        if let Some(v) = obj.get(key).and_then(Value::as_str) {
            return format!(
                "{key}={}",
                truncate_chars_head_tail(&redact_sensitive(v, api_key), 300)
            );
        }
    }
    truncate_chars_head_tail(&redact_sensitive(&args.to_string(), api_key), 240)
}

fn fold_tool_result_content(
    name: Option<&str>,
    content: &str,
    is_error: bool,
    truncated: bool,
    api_key: Option<&str>,
) -> String {
    let clean = redact_sensitive(content, api_key);
    let line_count = clean.lines().count();
    let char_count = clean.chars().count();
    let tool = name.unwrap_or("");

    if is_error {
        let mut error_lines = Vec::new();
        for line in clean.lines() {
            let l = line.to_ascii_lowercase();
            if l.contains("error")
                || l.contains("fail")
                || l.contains("panic")
                || l.contains("exception")
                || l.contains("trace")
                || l.contains("cannot ")
                || l.contains("denied")
                || l.contains("not found")
                || l.contains("--> ")
                || l.trim_start().starts_with("at ")
            {
                error_lines.push(line);
            }
        }
        let body = if char_count <= 1600 || error_lines.is_empty() {
            truncate_chars_head_tail(&clean, 1600)
        } else {
            let picked = error_lines
                .into_iter()
                .take(24)
                .collect::<Vec<_>>()
                .join("\n");
            format!(
                "[error excerpt ({line_count} lines, {char_count} chars)]\n{}",
                truncate_chars_head_tail(&picked, 1400)
            )
        };
        return if truncated {
            format!("{body}\n[host_truncated]")
        } else {
            body
        };
    }

    if is_file_read_tool(tool) && char_count > 450 {
        let snippet: String = clean.chars().take(220).collect();
        return format!(
            "[read folded: {line_count} lines, {char_count} chars]{}\nsnippet: {snippet}...",
            if truncated { " [host_truncated]" } else { "" }
        );
    }

    if char_count > 800 {
        let tail_lines: Vec<&str> = clean.lines().rev().take(8).collect();
        let tail = tail_lines.into_iter().rev().collect::<Vec<_>>().join("\n");
        let folded = format!(
            "[output folded: {line_count} lines, {char_count} chars]{}\ntail:\n{}",
            if truncated { " [host_truncated]" } else { "" },
            truncate_chars_head_tail(&tail, 480)
        );
        return folded;
    }

    if truncated {
        format!("{clean}\n[host_truncated]")
    } else {
        clean
    }
}

fn format_turn_header(turn: &CollectedTurn, api_key: Option<&str>) -> String {
    let id = redact_sensitive(&turn.turn_id, api_key);
    let mut header = format!(
        "[TURN host={} id={id} end_status={}]",
        turn.host,
        turn.end_status.as_str()
    );
    if !turn.explicit_writes.is_empty() {
        let refs = turn
            .explicit_writes
            .iter()
            .map(|w| {
                format!(
                    "{}:{}@{}",
                    w.scope.as_str(),
                    w.id,
                    &w.revision[..w.revision.len().min(12)]
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        header.push_str(&format!("\n[EXPLICIT_WRITES: {refs}]"));
    }
    header
}

fn format_single_event(
    ev: &TurnEvent,
    call_name_map: &[(Option<&str>, &str)],
    api_key: Option<&str>,
) -> String {
    match ev {
        TurnEvent::User { text } => {
            format!(
                "USER: {}",
                truncate_chars_head_tail(&redact_sensitive(text, api_key), 2400)
            )
        }
        TurnEvent::Assistant { text } => {
            format!(
                "ASSISTANT: {}",
                truncate_chars_head_tail(&redact_sensitive(text, api_key), 2400)
            )
        }
        TurnEvent::ToolCall {
            call_id,
            parent_call_id,
            name,
            arguments,
        } => {
            let mut meta = Vec::new();
            if let Some(cid) = call_id {
                meta.push(format!("id={cid}"));
            }
            if let Some(pid) = parent_call_id {
                meta.push(format!("parent={pid}"));
            }
            let meta_str = if meta.is_empty() {
                String::new()
            } else {
                format!(" ({})", meta.join(" "))
            };
            let args_str = summarize_tool_args(name, arguments, api_key);
            if args_str.is_empty() {
                format!("TOOL_CALL {name}{meta_str}")
            } else {
                format!("TOOL_CALL {name}{meta_str}: {args_str}")
            }
        }
        TurnEvent::ToolResult {
            call_id,
            name,
            content,
            is_error,
            truncated,
            unknown_link,
        } => {
            let resolved_name = name.as_deref().or_else(|| {
                call_id.as_deref().and_then(|cid| {
                    call_name_map
                        .iter()
                        .rev()
                        .find(|(id, _)| *id == Some(cid))
                        .map(|(_, n)| *n)
                })
            });
            let mut flags = Vec::new();
            if let Some(cid) = call_id {
                flags.push(format!("id={cid}"));
            }
            if *is_error {
                flags.push("ERROR".to_string());
            } else {
                flags.push("ok".to_string());
            }
            if *unknown_link {
                flags.push("UNKNOWN_LINK".to_string());
            }
            let label = resolved_name.unwrap_or("tool");
            let body =
                fold_tool_result_content(resolved_name, content, *is_error, *truncated, api_key);
            format!("TOOL_RESULT {label} ({}): {body}", flags.join(" "))
        }
    }
}

pub fn clean_turn_for_model(turn: &CollectedTurn, api_key: Option<&str>) -> String {
    let mut call_names: Vec<(Option<&str>, &str)> = Vec::new();
    let mut lines = vec![format_turn_header(turn, api_key)];
    for ev in &turn.events {
        if let TurnEvent::ToolCall { call_id, name, .. } = ev {
            call_names.push((call_id.as_deref(), name.as_str()));
        }
        lines.push(format_single_event(ev, &call_names, api_key));
    }
    lines.join("\n")
}

/// Splits an oversized turn cleanly along event boundaries while preserving its `turn_id`.
pub fn split_cleaned_turn_segments(
    turn: &CollectedTurn,
    max_chars: usize,
    api_key: Option<&str>,
) -> Vec<String> {
    let full = clean_turn_for_model(turn, api_key);
    if full.chars().count() <= max_chars || turn.events.len() <= 1 {
        return vec![full];
    }
    let header = format_turn_header(turn, api_key);
    let mut call_names: Vec<(Option<&str>, &str)> = Vec::new();
    let mut segments = Vec::new();
    let mut current = header.clone();
    let mut current_len = current.chars().count();
    let mut seg_has_event = false;

    for ev in &turn.events {
        if let TurnEvent::ToolCall { call_id, name, .. } = ev {
            call_names.push((call_id.as_deref(), name.as_str()));
        }
        let rendered = format_single_event(ev, &call_names, api_key);
        let rlen = rendered.chars().count() + 1;
        if seg_has_event && current_len + rlen > max_chars {
            segments.push(current);
            current = format!("{header} [continued]");
            current_len = current.chars().count();
        }
        current.push('\n');
        current.push_str(&rendered);
        current_len += rlen;
        seg_has_event = true;
    }
    if seg_has_event {
        segments.push(current);
    }
    segments
}

#[derive(Debug, Clone)]
pub struct AgyUserAnchor {
    pub file_instance: String,
    pub start_offset: u64,
    pub end_offset: u64,
    pub step_index: Option<u64>,
    pub user_text: String,
}

/// Locates the current real `USER_EXPLICIT` + `USER_INPUT` line at or after `min_offset`.
/// On first attachment (e.g., `/fork`), scans only a bounded tail window and matches
/// `last_user_input` when supplied so copied prefix history is excluded.
pub fn find_agy_user_input_anchor(
    path: &Path,
    last_user_input: Option<&str>,
    min_offset: u64,
) -> Result<Option<AgyUserAnchor>> {
    if crate::catalog::is_reparse_point(path) {
        return Err(CuenibError::scope_denied(
            "transcript path is a reparse point",
        ));
    }
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(CuenibError::io("failed to open transcript")),
    };
    let meta = file
        .metadata()
        .map_err(|_| CuenibError::io("failed to stat transcript"))?;
    if crate::catalog::meta_is_reparse_point(&meta) || !meta.is_file() {
        return Err(CuenibError::scope_denied("unsafe transcript file"));
    }
    let file_len = meta.len();
    let file_instance = crate::windows::file_instance_of(&file)?;
    if file_len < min_offset {
        return Err(CuenibError::conflict(
            "transcript truncated before previous offset",
        ));
    }

    let scan_from = if min_offset > 0 {
        min_offset
    } else {
        file_len.saturating_sub(TAIL_SEARCH_BYTES)
    };
    file.seek(SeekFrom::Start(scan_from))
        .map_err(|_| CuenibError::io("failed to seek transcript"))?;
    let mut reader = BufReader::new(file);
    let mut cursor = scan_from;
    let mut line_buf = Vec::new();
    let mut skipped_partial_head = false;
    let mut last_match: Option<AgyUserAnchor> = None;
    let target_trimmed = last_user_input.map(str::trim).filter(|s| !s.is_empty());

    loop {
        line_buf.clear();
        let line_start = cursor;
        let n = reader
            .read_until(b'\n', &mut line_buf)
            .map_err(|_| CuenibError::io("failed to read transcript"))?;
        if n == 0 {
            break;
        }
        if !line_buf.ends_with(b"\n") {
            break;
        }
        cursor += n as u64;
        if min_offset == 0 && scan_from > 0 && !skipped_partial_head {
            skipped_partial_head = true;
            continue;
        }
        let Ok(line) = std::str::from_utf8(&line_buf) else {
            continue;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if val.get("source").and_then(Value::as_str) != Some("USER_EXPLICIT")
            || val.get("type").and_then(Value::as_str) != Some("USER_INPUT")
        {
            continue;
        }
        let raw_content = val.get("content").and_then(Value::as_str).unwrap_or("");
        let extracted = extract_user_request_text(raw_content);
        let step_index = val.get("step_index").and_then(Value::as_u64);
        let candidate = AgyUserAnchor {
            file_instance: file_instance.clone(),
            start_offset: line_start,
            end_offset: cursor,
            step_index,
            user_text: extracted.clone(),
        };
        if let Some(target) = target_trimmed {
            if extracted.trim() == target || raw_content.trim() == target {
                last_match = Some(candidate);
            }
        } else {
            last_match = Some(candidate);
        }
    }

    Ok(last_match)
}

#[derive(Debug)]
pub struct AgyReadOutcome {
    pub events: Vec<TurnEvent>,
    pub file_instance: String,
    pub complete_end_offset: u64,
    pub has_partial_tail: bool,
    pub stopped_at_next_user: bool,
    pub last_anchor_hash: Option<String>,
}

/// Returns true when an AGY transcript read appears complete for `end_status`.
/// On a normal `Completed` stop, if the final event is not yet an `Assistant`
/// message (and no next user turn exists), the transcript may still be flushing.
pub fn is_agy_turn_settled(outcome: &AgyReadOutcome, end_status: &TurnEndStatus) -> bool {
    if outcome.has_partial_tail {
        return false;
    }
    if outcome.stopped_at_next_user {
        return true;
    }
    if *end_status == TurnEndStatus::Completed {
        return matches!(outcome.events.last(), Some(TurnEvent::Assistant { .. }));
    }
    true
}

fn extract_generic_text(val: &Value) -> String {
    if let Some(s) = val.get("content").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(s) = val.get("result").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(v) = val.get("result").or_else(|| val.get("content")) {
        return v.to_string();
    }
    String::new()
}

pub fn read_agy_turn_events(
    path: &Path,
    expected_instance: &str,
    start_offset: u64,
    fallback_user_text: &str,
    staged_tools: &[StagedToolResult],
) -> Result<AgyReadOutcome> {
    if crate::catalog::is_reparse_point(path) {
        return Err(CuenibError::scope_denied(
            "transcript path is a reparse point",
        ));
    }
    let mut file = File::open(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            CuenibError::conflict("transcript file disappeared")
        } else {
            CuenibError::io("failed to open transcript")
        }
    })?;
    let meta = file
        .metadata()
        .map_err(|_| CuenibError::io("failed to stat transcript"))?;
    if crate::catalog::meta_is_reparse_point(&meta) || !meta.is_file() {
        return Err(CuenibError::scope_denied("unsafe transcript file"));
    }
    let actual_instance = crate::windows::file_instance_of(&file)?;
    if !expected_instance.is_empty() && actual_instance != expected_instance {
        return Err(CuenibError::conflict(
            "transcript file replaced since turn start",
        ));
    }
    if meta.len() < start_offset {
        return Err(CuenibError::conflict(
            "transcript truncated since turn start",
        ));
    }
    if meta.len() - start_offset > MAX_AGY_READ_BYTES {
        return Err(CuenibError::conflict(
            "turn transcript slice exceeds 16 MiB",
        ));
    }

    file.seek(SeekFrom::Start(start_offset))
        .map_err(|_| CuenibError::io("failed to seek transcript"))?;
    let mut reader = BufReader::new(file.take(MAX_AGY_READ_BYTES));
    let mut line_buf = Vec::new();
    let mut cursor = start_offset;
    let mut complete_end_offset = start_offset;
    let mut has_partial_tail = false;
    let mut stopped_at_next_user = false;
    let mut last_anchor_hash = None;

    let mut events = Vec::new();
    let mut saw_user = false;
    let mut pending_calls: Vec<(Option<String>, String)> = Vec::new();
    let mut used_staged: BTreeSet<usize> = BTreeSet::new();

    let take_staged = |call_id: Option<&str>,
                       step_idx: Option<u64>,
                       used: &mut BTreeSet<usize>|
     -> Option<usize> {
        if let Some(cid) = call_id
            && let Some(pos) = staged_tools
                .iter()
                .enumerate()
                .position(|(idx, s)| !used.contains(&idx) && s.call_id.as_deref() == Some(cid))
        {
            used.insert(pos);
            return Some(pos);
        }
        if let Some(si) = step_idx
            && let Some(pos) = staged_tools
                .iter()
                .enumerate()
                .position(|(idx, s)| !used.contains(&idx) && s.step_idx == Some(si))
        {
            used.insert(pos);
            return Some(pos);
        }
        None
    };

    loop {
        line_buf.clear();
        let line_start = cursor;
        let n = reader
            .read_until(b'\n', &mut line_buf)
            .map_err(|_| CuenibError::io("failed to read transcript"))?;
        if n == 0 {
            break;
        }
        if !line_buf.ends_with(b"\n") {
            has_partial_tail = true;
            break;
        }
        cursor += n as u64;
        complete_end_offset = cursor;

        let Ok(line) = std::str::from_utf8(&line_buf) else {
            continue;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let source = val.get("source").and_then(Value::as_str).unwrap_or("");
        let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
        let step_idx = val.get("step_index").and_then(Value::as_u64);

        if source == "USER_EXPLICIT" && kind == "USER_INPUT" {
            if saw_user && line_start > start_offset {
                // Stop before the next user turn starts.
                complete_end_offset = line_start;
                stopped_at_next_user = true;
                break;
            }
            saw_user = true;
            let raw = val.get("content").and_then(Value::as_str).unwrap_or("");
            let text = extract_user_request_text(raw);
            last_anchor_hash = Some(sha256_hex(trimmed.as_bytes())[..16].to_string());
            if !text.is_empty() {
                events.push(TurnEvent::User { text });
            }
            continue;
        }

        if source == "MODEL" && kind == "PLANNER_RESPONSE" {
            if let Some(status) = val.get("status").and_then(Value::as_str)
                && status.eq_ignore_ascii_case("STREAMING")
            {
                continue;
            }
            if let Some(c) = val
                .get("content")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                events.push(TurnEvent::Assistant {
                    text: c.to_string(),
                });
            }
            if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let Some(name) = call
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let call_id = call
                        .get("id")
                        .or_else(|| call.get("callId"))
                        .or_else(|| call.get("call_id"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                    let arguments = call
                        .get("args")
                        .or_else(|| call.get("arguments"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    pending_calls.push((call_id.clone(), name.to_string()));
                    events.push(TurnEvent::ToolCall {
                        call_id,
                        parent_call_id: None,
                        name: name.to_string(),
                        arguments,
                    });
                }
            }
            last_anchor_hash = Some(sha256_hex(trimmed.as_bytes())[..16].to_string());
            continue;
        }

        if kind == "GENERIC" {
            let call_id = val
                .get("toolCallId")
                .or_else(|| val.get("callId"))
                .or_else(|| val.get("call_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let is_err_line = val
                .get("isError")
                .or_else(|| val.get("is_error"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || val
                    .get("error")
                    .is_some_and(|e| !e.is_null() && e.as_bool() != Some(false));

            if let Some(sidx) = take_staged(call_id.as_deref(), step_idx, &mut used_staged) {
                let st = &staged_tools[sidx];
                let linked_id = st.call_id.clone().or(call_id);
                if let Some(id) = linked_id.as_deref() {
                    pending_calls.retain(|(cid, _)| cid.as_deref() != Some(id));
                }
                events.push(TurnEvent::ToolResult {
                    call_id: linked_id,
                    name: Some(st.name.clone()),
                    content: st.content.clone(),
                    is_error: st.is_error || is_err_line,
                    truncated: st.truncated,
                    unknown_link: false,
                });
            } else {
                let raw_text = extract_generic_text(&val);
                let (content, truncated) = truncate_utf8_bytes(&raw_text, MAX_TOOL_CONTENT_BYTES);
                let (resolved_id, resolved_name, unknown_link) = if let Some(cid) = call_id {
                    let found_name = pending_calls
                        .iter()
                        .position(|(id, _)| id.as_deref() == Some(cid.as_str()))
                        .map(|idx| pending_calls.remove(idx).1);
                    (Some(cid), found_name, false)
                } else if pending_calls.len() == 1 {
                    let (cid, name) = pending_calls.remove(0);
                    (cid, Some(name), false)
                } else {
                    (None, None, !pending_calls.is_empty())
                };
                events.push(TurnEvent::ToolResult {
                    call_id: resolved_id,
                    name: resolved_name,
                    content,
                    is_error: is_err_line,
                    truncated,
                    unknown_link,
                });
            }
            last_anchor_hash = Some(sha256_hex(trimmed.as_bytes())[..16].to_string());
        }
    }

    // Supplemental results precede the final reply, even if their GENERIC row is missing.
    let final_reply = if matches!(events.last(), Some(TurnEvent::Assistant { .. })) {
        events.pop()
    } else {
        None
    };
    // Append any remaining PostToolUse results that did not appear as GENERIC rows.
    for (idx, st) in staged_tools.iter().enumerate() {
        if used_staged.contains(&idx) {
            continue;
        }
        let has_call = st.call_id.as_deref().is_some_and(|cid| {
            events
                .iter()
                .any(|ev| matches!(ev, TurnEvent::ToolCall { call_id: Some(c), .. } if c == cid))
        });
        if !has_call {
            events.push(TurnEvent::ToolCall {
                call_id: st.call_id.clone(),
                parent_call_id: None,
                name: st.name.clone(),
                arguments: st.arguments.clone(),
            });
        }
        events.push(TurnEvent::ToolResult {
            call_id: st.call_id.clone(),
            name: Some(st.name.clone()),
            content: st.content.clone(),
            is_error: st.is_error,
            truncated: st.truncated,
            unknown_link: st.call_id.is_none() && pending_calls.len() > 1,
        });
    }

    events.extend(final_reply);

    if !saw_user && !fallback_user_text.trim().is_empty() {
        events.insert(
            0,
            TurnEvent::User {
                text: fallback_user_text.trim().to_string(),
            },
        );
    }

    Ok(AgyReadOutcome {
        events,
        file_instance: actual_instance,
        complete_end_offset,
        has_partial_tail,
        stopped_at_next_user,
        last_anchor_hash,
    })
}

pub fn read_stdin_bounded(limit: usize) -> Result<Vec<u8>> {
    let mut stdin = std::io::stdin();
    let mut buf = Vec::new();
    let mut handle = stdin.by_ref().take((limit as u64) + 1);
    handle
        .read_to_end(&mut buf)
        .map_err(|_| CuenibError::io("failed to read extractor stdin"))?;
    if buf.len() > limit {
        return Err(CuenibError::invalid_input(
            "extractor payload exceeds limit",
        ));
    }
    Ok(buf)
}
