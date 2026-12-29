use crate::contracts::{BINDING_FIELD, Result};
use crate::extractor::queue::{EnqueueResult, enqueue_turn_locked};
use crate::extractor::turn::{
    ActiveAgyTurn, AgyCollectorState, AgyDeferredSource, CollectedTurn, MAX_STAGED_TOOLS,
    MAX_TOOL_CONTENT_BYTES, StagedToolResult, TURN_SCHEMA_VERSION, TurnEndStatus,
    ensure_or_read_generation, find_agy_user_input_anchor, is_agy_turn_settled, now_epoch_ms,
    read_agy_turn_events, read_generation_if_present, stable_turn_id, truncate_utf8_bytes,
};
use crate::extractor::{ConfigStatus, append_log, load_config_status};
use crate::host::{issue_binding, normalize_tool_name, sha256_hex};
use crate::scope::resolve_project;
use crate::session::LockedDelivery;
use serde_json::{Map, Value, json};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub fn run() -> Result<()> {
    let mut raw = String::new();
    io::stdin()
        .read_to_string(&mut raw)
        .map_err(|e| crate::contracts::CuenibError::io(format!("failed to read stdin: {e}")))?;

    let payload: Value = if raw.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&raw).map_err(|e| {
            crate::contracts::CuenibError::invalid_input(format!("invalid hook JSON: {e}"))
        })?
    };

    crate::windows::with_lock_budget(|| {
        let (output, confirm) = handle_event_with_confirm(&payload)?;
        let encoded = serde_json::to_string(&output).map_err(|e| {
            crate::contracts::CuenibError::io(format!("failed to serialize hook output: {e}"))
        })?;
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{encoded}")
            .and_then(|_| stdout.flush())
            .map_err(|e| {
                crate::contracts::CuenibError::io(format!("failed to write stdout: {e}"))
            })?;
        drop(stdout);

        if let Some(locked) = confirm {
            let _ = locked.confirm();
        }
        Ok(())
    })
}

pub fn handle_event(payload: &Value) -> Result<Value> {
    crate::windows::with_lock_budget(|| {
        let (output, confirm) = handle_event_with_confirm(payload)?;
        if let Some(locked) = confirm {
            locked.confirm()?;
        }
        Ok(output)
    })
}

fn handle_event_with_confirm(payload: &Value) -> Result<(Value, Option<LockedDelivery>)> {
    let event = payload
        .get("hookEventName")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    match event {
        "PreInvocation" => handle_pre_invocation(payload),
        "PreToolUse" => Ok((handle_pre_tool_use(payload)?, None)),
        "PostToolUse" => Ok((handle_post_tool_use(payload), None)),
        "Stop" => Ok((handle_stop(payload), None)),
        _ => Ok((json!({}), None)),
    }
}

fn is_subagent_payload(payload: &Value) -> bool {
    if payload
        .get("isSubagent")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || payload
            .get("subagent")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        return true;
    }
    let session_id = payload
        .get("conversationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    for key in ["parentConversationId", "rootConversationId"] {
        if let Some(other) = payload
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && other != session_id
        {
            return true;
        }
    }
    false
}

fn has_tool_error(payload: &Value) -> bool {
    if payload
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    if payload
        .get("toolResult")
        .and_then(|v| v.get("isError"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    match payload.get("error") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Bool(true))
        | Some(Value::Object(_))
        | Some(Value::Array(_))
        | Some(Value::Number(_)) => true,
    }
}

fn extract_tool_result_text(payload: &Value) -> String {
    for key in ["toolResult", "result", "output"] {
        if let Some(v) = payload.get(key) {
            if let Some(s) = v.as_str() {
                return s.to_string();
            }
            if let Some(obj) = v.as_object() {
                for inner in ["content", "output", "text", "result", "error"] {
                    if let Some(s) = obj.get(inner).and_then(Value::as_str) {
                        return s.to_string();
                    }
                }
            }
            return v.to_string();
        }
    }
    if let Some(err) = payload.get("error").and_then(Value::as_str) {
        return err.to_string();
    }
    String::new()
}

fn handle_post_tool_use(payload: &Value) -> Value {
    if is_subagent_payload(payload) {
        return json!({});
    }
    let Some(session_id) = payload
        .get("conversationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json!({});
    };
    let Ok(root) = crate::host::cuenib_root() else {
        return json!({});
    };
    // Fast zero-lock return when extractor is disabled or invalid.
    let ConfigStatus::Ready(cfg) = load_config_status(&root) else {
        return json!({});
    };
    let Some(tool_call) = payload.get("toolCall") else {
        return json!({});
    };
    let Some(name) = tool_call
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json!({});
    };
    let call_id = tool_call
        .get("id")
        .or_else(|| tool_call.get("callId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let arguments = tool_call.get("args").cloned().unwrap_or(Value::Null);
    let step_idx = payload.get("stepIdx").and_then(Value::as_u64);
    let raw_content = extract_tool_result_text(payload);
    let (content, truncated) = truncate_utf8_bytes(&raw_content, MAX_TOOL_CONTENT_BYTES);
    let is_error = has_tool_error(payload);

    let Ok(_lock) = crate::windows::SessionLock::acquire(&root, session_id) else {
        return json!({});
    };
    let mut state = crate::host::load_session_state(&root, session_id);
    let Some(ext) = state.extractor.as_mut() else {
        return json!({});
    };
    if ext.collector_version != TURN_SCHEMA_VERSION
        || ext.target_fingerprint != cfg.target_fingerprint
    {
        return json!({});
    }
    let Some(active) = ext.active_turn.as_mut() else {
        return json!({});
    };
    if active.suppressed {
        return json!({});
    }
    if active.staged_tools.len() < MAX_STAGED_TOOLS {
        active.staged_tools.push(StagedToolResult {
            call_id,
            name: name.to_string(),
            arguments,
            step_idx,
            content,
            is_error,
            truncated,
        });
        crate::host::save_session_state(&root, session_id, &state);
    }
    json!({})
}

pub fn extract_roots(payload: &Value) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(arr) = payload.get("workspacePaths").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                roots.push(PathBuf::from(s));
            }
        }
    }
    roots
}

fn resolve_payload_project(payload: &Value) -> Result<Option<String>> {
    let roots = extract_roots(payload);
    if !roots.is_empty() {
        return resolve_project(&roots, None);
    }
    let cwd = payload
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match cwd {
        Some(c) => resolve_project(&[], Some(Path::new(c))),
        None => Ok(None),
    }
}

fn io_unavailable_notice(message: &str) -> Value {
    json!({
        "injectSteps": [{
            "systemMessage": {
                "systemMessage": format!("Cuenib 记忆目录暂不可用（IO_ERROR）：{message}")
            }
        }]
    })
}

fn clear_collector_state(root: &Path, session: &str) {
    if crate::host::load_session_state(root, session)
        .extractor
        .is_none()
    {
        return;
    }
    if let Ok(_lock) = crate::windows::SessionLock::acquire(root, session) {
        let mut state = crate::host::load_session_state(root, session);
        if state.extractor.take().is_some() {
            crate::host::save_session_state(root, session, &state);
        }
    }
}

fn observe_agy_pre_invocation(
    ctx: &crate::contracts::Context,
    payload: &Value,
    invocation_num: Option<u64>,
    last_user_input: Option<&str>,
    is_subagent: bool,
) {
    if is_subagent {
        return;
    }
    let Ok(root) = crate::host::ensure_root_initialized() else {
        return;
    };
    let ConfigStatus::Ready(cfg) = load_config_status(&root) else {
        clear_collector_state(&root, &ctx.session);
        return;
    };
    let Some(transcript_path_str) = payload
        .get("transcriptPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let Ok(generation) = ensure_or_read_generation(&root, &ctx.session) else {
        return;
    };
    let Ok(_lock) = crate::windows::SessionLock::acquire(&root, &ctx.session) else {
        return;
    };
    let mut state = crate::host::load_session_state(&root, &ctx.session);
    let mut ext = match state.extractor.take() {
        Some(existing)
            if existing.collector_version == TURN_SCHEMA_VERSION
                && existing.generation == generation
                && existing.target_fingerprint == cfg.target_fingerprint =>
        {
            existing
        }
        _ => AgyCollectorState {
            collector_version: TURN_SCHEMA_VERSION,
            history_version: crate::host::random_hex(8).unwrap_or_else(|_| "v2".to_string()),
            generation: generation.clone(),
            target_fingerprint: cfg.target_fingerprint.clone(),
            project: ctx.project.clone(),
            ..Default::default()
        },
    };

    if ext.project != ctx.project {
        ext.project = ctx.project.clone();
        ext.active_turn = None;
        ext.paused_reason = None;
    }

    let needs_new_turn = ext.active_turn.is_none() || invocation_num == Some(0);
    if !needs_new_turn {
        state.extractor = Some(ext);
        crate::host::save_session_state(&root, &ctx.session, &state);
        return;
    }

    let tr_path = Path::new(transcript_path_str);
    let min_offset = if ext.transcript_path.as_deref() == Some(transcript_path_str) {
        ext.complete_line_end_offset
    } else {
        0
    };
    let anchor = match find_agy_user_input_anchor(tr_path, last_user_input, min_offset) {
        Ok(Some(a)) => a,
        Ok(None) => {
            // Transcript line may not be flushed yet; create a fallback turn anchor only
            // when we have a real lastUserInput string.
            let Some(user_raw) = last_user_input.filter(|s| !s.trim().is_empty()) else {
                state.extractor = Some(ext);
                crate::host::save_session_state(&root, &ctx.session, &state);
                return;
            };
            let suppressed = crate::session::matches_suppression(user_raw);
            let input_hash = sha256_hex(user_raw.trim().as_bytes())[..16].to_string();
            let input_anchor = format!(
                "fallback:{}:{}",
                ext.complete_line_end_offset,
                crate::host::random_hex(6).unwrap_or_else(|_| "0".to_string())
            );
            let turn_id = stable_turn_id("agy", &ctx.session, &ext.history_version, &input_anchor);
            let file_instance = std::fs::File::open(tr_path)
                .ok()
                .and_then(|f| crate::windows::file_instance_of(&f).ok())
                .unwrap_or_default();
            ext.active_turn = Some(ActiveAgyTurn {
                turn_id,
                input_anchor,
                project: ctx.project.clone(),
                transcript_path: transcript_path_str.to_string(),
                file_instance,
                start_offset: ext.complete_line_end_offset,
                user_line_end_offset: ext.complete_line_end_offset,
                start_step_index: None,
                user_text: user_raw.to_string(),
                user_input_hash: input_hash,
                suppressed,
                explicit_writes: Vec::new(),
                staged_tools: Vec::new(),
            });
            state.extractor = Some(ext);
            crate::host::save_session_state(&root, &ctx.session, &state);
            return;
        }
        Err(err) => {
            ext.paused_reason = Some(err.message.clone());
            ext.active_turn = None;
            append_log(&root, "collector", "anchor_paused", None, 0, 0);
            state.extractor = Some(ext);
            crate::host::save_session_state(&root, &ctx.session, &state);
            return;
        }
    };

    if let Some(prev_inst) = ext.file_instance.as_deref()
        && prev_inst != anchor.file_instance
        && ext.transcript_path.as_deref() == Some(transcript_path_str)
    {
        ext.paused_reason = Some("transcript file instance changed".to_string());
        ext.active_turn = None;
        append_log(&root, "collector", "anchor_paused", None, 0, 0);
        state.extractor = Some(ext);
        crate::host::save_session_state(&root, &ctx.session, &state);
        return;
    }

    let user_text = last_user_input
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| anchor.user_text.clone());
    let suppressed = crate::session::matches_suppression(&user_text);
    let input_hash = sha256_hex(user_text.trim().as_bytes())[..16].to_string();
    let input_anchor = format!(
        "{}:{}:{}",
        anchor.start_offset,
        anchor.step_index.unwrap_or(0),
        input_hash
    );
    let turn_id = stable_turn_id("agy", &ctx.session, &ext.history_version, &input_anchor);

    ext.transcript_path = Some(transcript_path_str.to_string());
    ext.file_instance = Some(anchor.file_instance.clone());
    ext.paused_reason = None;
    ext.active_turn = Some(ActiveAgyTurn {
        turn_id,
        input_anchor,
        project: ctx.project.clone(),
        transcript_path: transcript_path_str.to_string(),
        file_instance: anchor.file_instance,
        start_offset: anchor.start_offset,
        user_line_end_offset: anchor.end_offset,
        start_step_index: anchor.step_index,
        user_text,
        user_input_hash: input_hash,
        suppressed,
        explicit_writes: Vec::new(),
        staged_tools: Vec::new(),
    });
    state.extractor = Some(ext);
    crate::host::save_session_state(&root, &ctx.session, &state);
}

fn handle_pre_invocation(payload: &Value) -> Result<(Value, Option<LockedDelivery>)> {
    let session_id = payload
        .get("conversationId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(session_id) = session_id else {
        return Ok((json!({}), None));
    };

    if let Err(err) = crate::host::ensure_root_initialized() {
        if err.code == "ROOT_CONFLICT" {
            return Ok((
                json!({
                    "injectSteps": [{
                        "systemMessage": {
                            "systemMessage": format!("Cuenib ROOT_CONFLICT: {}", err.message)
                        }
                    }]
                }),
                None,
            ));
        }
        if err.code == "IO_ERROR" {
            return Ok((io_unavailable_notice(&err.message), None));
        }
        return Err(err);
    }

    let project = resolve_payload_project(payload)?;
    let ctx = crate::contracts::Context {
        session: session_id.to_string(),
        project,
    };
    let scan = match crate::catalog::scan_for_delivery(&ctx) {
        Ok(scan) => scan,
        Err(err) if err.code == "IO_ERROR" => {
            return Ok((io_unavailable_notice(&err.message), None));
        }
        Err(err) => return Err(err),
    };
    let invocation_num = payload.get("invocationNum").and_then(|v| v.as_u64());
    let last_user_input = payload.get("lastUserInput").and_then(Value::as_str);
    let is_subagent = is_subagent_payload(payload);
    observe_agy_pre_invocation(&ctx, payload, invocation_num, last_user_input, is_subagent);

    let (outcome, locked) = match crate::session::plan_agy_delivery_locked(
        &ctx,
        &scan.entries,
        invocation_num,
        scan.diagnostics.len(),
    ) {
        Ok(pair) => pair,
        Err(err) if err.code == "IO_ERROR" => {
            return Ok((io_unavailable_notice(&err.message), None));
        }
        Err(err) => return Err(err),
    };

    match outcome.message {
        Some(msg) => Ok((
            json!({
                "injectSteps": [{
                    "systemMessage": {
                        "systemMessage": msg
                    }
                }]
            }),
            locked,
        )),
        None => Ok((json!({}), None)),
    }
}

fn spawn_agy_extractor(root: &Path, session_id: &str) {
    // Skip spawning if another worker is already holding ExtractLock for this session.
    match crate::windows::ExtractLock::try_acquire(root, session_id) {
        Ok(Some(_guard)) => {
            drop(_guard);
        }
        Ok(None) => return,
        Err(_) => return,
    }
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    unsafe {
        let _ = SetHandleInformation(std::io::stdin().as_raw_handle(), HANDLE_FLAG_INHERIT, 0);
        let _ = SetHandleInformation(std::io::stdout().as_raw_handle(), HANDLE_FLAG_INHERIT, 0);
        let _ = SetHandleInformation(std::io::stderr().as_raw_handle(), HANDLE_FLAG_INHERIT, 0);
    }

    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = Command::new(exe);
    cmd.args(["extract", "--host", "agy", "--session", session_id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    let _ = cmd.spawn();
}

fn handle_stop(payload: &Value) -> Value {
    if is_subagent_payload(payload) {
        return json!({});
    }
    let Some(session_id) = payload
        .get("conversationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json!({});
    };
    let Ok(root) = crate::host::cuenib_root() else {
        return json!({});
    };
    let ConfigStatus::Ready(cfg) = load_config_status(&root) else {
        clear_collector_state(&root, session_id);
        return json!({});
    };
    let reason = payload
        .get("terminationReason")
        .and_then(Value::as_str)
        .unwrap_or("");
    let has_err = match payload.get("error") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        _ => true,
    };
    let end_status = TurnEndStatus::from_agy(reason, has_err);

    let Ok(_lock) = crate::windows::SessionLock::acquire(&root, session_id) else {
        return json!({});
    };
    let mut state = crate::host::load_session_state(&root, session_id);
    let Some(mut ext) = state.extractor.take() else {
        return json!({});
    };
    if ext.collector_version != TURN_SCHEMA_VERSION
        || ext.target_fingerprint != cfg.target_fingerprint
    {
        return json!({});
    }
    let Ok(Some(cur_gen)) = read_generation_if_present(&root, session_id) else {
        return json!({});
    };
    if cur_gen != ext.generation {
        return json!({});
    }
    let Some(active) = ext.active_turn.take() else {
        state.extractor = Some(ext);
        crate::host::save_session_state(&root, session_id, &state);
        return json!({});
    };

    let tr_path = Path::new(&active.transcript_path);
    let outcome = match read_agy_turn_events(
        tr_path,
        &active.file_instance,
        active.start_offset,
        &active.user_text,
        &active.staged_tools,
    ) {
        Ok(out) => out,
        Err(err) => {
            ext.paused_reason = Some(err.message);
            append_log(&root, "collector", "anchor_paused", None, 0, 0);
            state.extractor = Some(ext);
            crate::host::save_session_state(&root, session_id, &state);
            return json!({});
        }
    };

    if active.suppressed {
        ext.complete_line_end_offset = outcome.complete_end_offset.max(active.user_line_end_offset);
        if ext.file_instance.as_deref().unwrap_or("").is_empty()
            && !outcome.file_instance.is_empty()
        {
            ext.file_instance = Some(outcome.file_instance);
        }
        ext.last_anchor_hash = outcome.last_anchor_hash;
        state.extractor = Some(ext);
        crate::host::save_session_state(&root, session_id, &state);
        return json!({});
    }

    let settled = is_agy_turn_settled(&outcome, &end_status);
    let agy_deferred = if settled {
        None
    } else {
        Some(AgyDeferredSource {
            transcript_path: active.transcript_path.clone(),
            file_instance: if outcome.file_instance.is_empty() {
                active.file_instance.clone()
            } else {
                outcome.file_instance.clone()
            },
            start_offset: active.start_offset,
            fallback_user_text: active.user_text.clone(),
            staged_tools: active.staged_tools.clone(),
            stopped_at_epoch_ms: now_epoch_ms(),
        })
    };

    let turn = CollectedTurn {
        v: TURN_SCHEMA_VERSION,
        host: "agy".to_string(),
        session_id: session_id.to_string(),
        project: active.project.clone(),
        history_version: ext.history_version.clone(),
        turn_id: active.turn_id,
        input_anchor: active.input_anchor,
        end_status,
        generation: ext.generation.clone(),
        target_fingerprint: ext.target_fingerprint.clone(),
        explicit_writes: active.explicit_writes,
        events: outcome.events,
        agy_deferred,
    };

    // Persist queue record FIRST, then advance collector offset.
    // If deferred (final reply or tail line not flushed yet), advance past at most
    // the user input anchor so we never skip over the delayed reply.
    let next_offset = if settled {
        outcome.complete_end_offset
    } else {
        outcome.complete_end_offset.max(active.user_line_end_offset)
    };
    let should_spawn = match enqueue_turn_locked(&root, &turn) {
        Ok(EnqueueResult::Enqueued { .. }) => {
            ext.complete_line_end_offset = ext.complete_line_end_offset.max(next_offset);
            if ext.file_instance.as_deref().unwrap_or("").is_empty()
                && !outcome.file_instance.is_empty()
            {
                ext.file_instance = Some(outcome.file_instance);
            }
            ext.last_anchor_hash = outcome.last_anchor_hash;
            true
        }
        Ok(EnqueueResult::Duplicate | EnqueueResult::Suppressed) => {
            ext.complete_line_end_offset = ext.complete_line_end_offset.max(next_offset);
            ext.last_anchor_hash = outcome.last_anchor_hash;
            false
        }
        Ok(EnqueueResult::StaleGeneration) | Err(_) => false,
    };

    state.extractor = Some(ext);
    crate::host::save_session_state(&root, session_id, &state);
    drop(_lock);

    if should_spawn {
        spawn_agy_extractor(&root, session_id);
    }
    json!({})
}

const DIRECT_FILE_WRITE_TOOLS: &[&str] = &[
    "write_file",
    "edit_file",
    "write_to_file",
    "replace_file_content",
    "multi_replace_file_content",
];

fn expand_home_prefix(raw: &str, home: &Path) -> String {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home.to_string_lossy().to_string();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return home.join(rest).to_string_lossy().to_string();
    }
    let home_str = home.to_string_lossy();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["$env:userprofile", "%userprofile%", "${home}", "$home"] {
        if lower == prefix {
            return home_str.to_string();
        }
        if lower.starts_with(prefix) {
            let after = &trimmed[prefix.len()..];
            if after.starts_with('/') || after.starts_with('\\') {
                return home.join(&after[1..]).to_string_lossy().to_string();
            }
        }
    }
    trimmed.to_string()
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn normalize_for_guard(path: &Path) -> String {
    let lexical = normalize_lexical(path);
    let mut existing = lexical.as_path();
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        let Some(parent) = existing.parent() else {
            break;
        };
        tail.push(name.to_os_string());
        existing = parent;
    }
    let mut base = std::fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    let stripped = crate::scope::strip_verbatim_prefix(&base);
    stripped
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn is_under_root(candidate: &str, base_dir: Option<&Path>, home: &Path, root_norm: &str) -> bool {
    let expanded = expand_home_prefix(candidate, home);
    if expanded.is_empty() {
        return false;
    }
    let p = PathBuf::from(&expanded);
    let abs = if p.is_absolute() {
        p
    } else if let Some(base) = base_dir {
        base.join(p)
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(p)
    } else {
        p
    };
    let norm = normalize_for_guard(&abs);
    norm == root_norm || norm.starts_with(&format!("{root_norm}\\"))
}

fn extract_patch_targets(patch: &str) -> Vec<String> {
    let mut targets = Vec::new();
    for line in patch.lines() {
        let t = line.trim();
        for prefix in [
            "*** Update File:",
            "*** Add File:",
            "*** Delete File:",
            "*** Move to:",
        ] {
            if let Some(rest) = t.strip_prefix(prefix) {
                let p = rest.trim();
                if !p.is_empty() {
                    targets.push(p.to_string());
                }
            }
        }
        if let Some(rest) = t.strip_prefix("+++ ").or_else(|| t.strip_prefix("--- ")) {
            let first = rest.split('\t').next().unwrap_or("").trim();
            if first.is_empty() || first == "/dev/null" {
                continue;
            }
            let cleaned = first
                .strip_prefix("a/")
                .or_else(|| first.strip_prefix("b/"))
                .unwrap_or(first);
            if !cleaned.is_empty() {
                targets.push(cleaned.to_string());
            }
        }
    }
    targets
}

fn collect_write_targets(
    tool_name: &str,
    args: &Value,
    payload_base: Option<&Path>,
) -> (Vec<String>, Option<PathBuf>) {
    let mut targets = Vec::new();
    let mut base = args
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| payload_base.map(Path::to_path_buf));

    let lower_tool = tool_name.to_ascii_lowercase();
    if DIRECT_FILE_WRITE_TOOLS.contains(&lower_tool.as_str()) {
        for key in ["Path", "TargetFile", "path", "file_path", "target_file"] {
            if let Some(v) = args.get(key).and_then(Value::as_str) {
                targets.push(v.to_string());
            }
        }
    } else if lower_tool == "apply_patch" {
        for key in ["input", "patch"] {
            if let Some(v) = args.get(key).and_then(Value::as_str) {
                targets.extend(extract_patch_targets(v));
            }
        }
    } else if lower_tool.ends_with("apply_edits") {
        if let Some(edits) = args.get("edits").and_then(Value::as_array) {
            for item in edits {
                if let Some(p) = item.get("path").and_then(Value::as_str) {
                    targets.push(p.to_string());
                }
            }
        } else if let Some(edits_str) = args.get("edits").and_then(Value::as_str)
            && let Ok(Value::Array(edits)) = serde_json::from_str::<Value>(edits_str)
        {
            for item in edits {
                if let Some(p) = item.get("path").and_then(Value::as_str) {
                    targets.push(p.to_string());
                }
            }
        }
        if base.is_none() {
            base = payload_base.map(Path::to_path_buf);
        }
    }
    (targets, base)
}

fn check_direct_cuenib_write(payload: &Value, raw_name: &str, tool_args: &Value) -> Option<Value> {
    let Ok(home) = crate::host::home_dir() else {
        return None;
    };
    let Ok(root) = crate::host::cuenib_root() else {
        return None;
    };
    let root_norm = normalize_for_guard(&root);
    let payload_base = payload
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| extract_roots(payload).into_iter().next());

    let (eff_name, eff_args) = if raw_name == "call_mcp_tool" {
        let target_tool = tool_args
            .get("ToolName")
            .and_then(Value::as_str)
            .unwrap_or("");
        let inner = tool_args.get("Arguments").unwrap_or(&Value::Null);
        (target_tool, inner)
    } else {
        (raw_name, tool_args)
    };

    let (targets, base_dir) = collect_write_targets(eff_name, eff_args, payload_base.as_deref());
    let base_ref = base_dir
        .as_deref()
        .map(|b| PathBuf::from(expand_home_prefix(&b.to_string_lossy(), &home)));
    if targets
        .iter()
        .any(|t| is_under_root(t, base_ref.as_deref(), &home, &root_norm))
    {
        return Some(json!({
            "decision": "deny",
            "reason": "禁止直接修改 Cuenib 记忆库目录（~/.cuenib/）。请改用 Cuenib 工具（memory_list / memory_read / memory_write / memory_forget / memory_restore）操作；如工具为 Lazy，请先按宿主方式调用。"
        }));
    }
    None
}

fn handle_pre_tool_use(payload: &Value) -> Result<Value> {
    let Some(tool_call) = payload.get("toolCall") else {
        return Ok(json!({}));
    };
    let raw_name = tool_call.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let tool_args = tool_call.get("args").cloned().unwrap_or_else(|| json!({}));

    if let Some(deny) = check_direct_cuenib_write(payload, raw_name, &tool_args) {
        return Ok(deny);
    }

    let session_id = payload
        .get("conversationId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(session_id) = session_id else {
        return Ok(json!({}));
    };

    let project = resolve_payload_project(payload)?;

    if raw_name == "call_mcp_tool" {
        let server_name = tool_args
            .get("ServerName")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if server_name != "cuenib" && server_name != "cuenib_cuenib" {
            return Ok(json!({}));
        }
        let target_tool = tool_args
            .get("ToolName")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let Some(norm_tool) = normalize_tool_name(target_tool) else {
            return Ok(json!({}));
        };
        let mut inner_args = match tool_args.get("Arguments") {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        };
        inner_args.remove(BINDING_FIELD);
        let token = match issue_binding(
            session_id,
            norm_tool,
            project.as_deref(),
            &Value::Object(inner_args.clone()),
        ) {
            Ok(tok) => tok,
            Err(err) if err.code == "ROOT_CONFLICT" => return Ok(json!({})),
            Err(err) => return Err(err),
        };
        inner_args.insert(BINDING_FIELD.to_string(), Value::String(token));
        return Ok(json!({
            "overwrite": {
                "Arguments": Value::Object(inner_args)
            }
        }));
    }

    let Some(norm_tool) = normalize_tool_name(raw_name) else {
        return Ok(json!({}));
    };
    let token = match crate::host::issue_call_binding(
        session_id,
        norm_tool,
        project.as_deref(),
        &tool_args,
        true,
    ) {
        Ok(tok) => tok,
        Err(err) if err.code == "ROOT_CONFLICT" => return Ok(json!({})),
        Err(err) => return Err(err),
    };
    Ok(json!({
        "overwrite": {
            BINDING_FIELD: token
        }
    }))
}
