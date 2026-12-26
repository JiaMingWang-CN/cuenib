use crate::contracts::{BINDING_FIELD, Result};
use crate::host::{issue_binding, normalize_tool_name};
use crate::scope::resolve_project;
use crate::session::PendingDelivery;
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

        if let Some((session_id, pending)) = confirm {
            let _ = crate::session::confirm_delivery(&session_id, &pending);
        }
        Ok(())
    })
}

pub fn handle_event(payload: &Value) -> Result<Value> {
    crate::windows::with_lock_budget(|| {
        let (output, confirm) = handle_event_with_confirm(payload)?;
        if let Some((session_id, pending)) = confirm {
            crate::session::confirm_delivery(&session_id, &pending)?;
        }
        Ok(output)
    })
}

fn handle_event_with_confirm(
    payload: &Value,
) -> Result<(Value, Option<(String, PendingDelivery)>)> {
    let event = payload
        .get("hookEventName")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    match event {
        "PreInvocation" => handle_pre_invocation(payload),
        "PreToolUse" => Ok((handle_pre_tool_use(payload)?, None)),
        "PostToolUse" => Ok((handle_post_tool_use(payload), None)),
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
        Some(Value::Bool(true)) | Some(Value::Object(_)) | Some(Value::Array(_)) => true,
        Some(Value::Number(_)) => true,
    }
}

fn handle_post_tool_use(payload: &Value) -> Value {
    if has_tool_error(payload) || is_subagent_payload(payload) {
        return json!({});
    }
    let Some(tool_call) = payload.get("toolCall") else {
        return json!({});
    };
    let name = tool_call.get("name").and_then(Value::as_str).unwrap_or("");
    if name != "update_steps" {
        return json!({});
    }
    let Some(args) = tool_call.get("args") else {
        return json!({});
    };
    let Some(session_id) = payload
        .get("conversationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json!({});
    };
    if crate::host::ensure_root_initialized().is_err() {
        return json!({});
    }
    let Ok(project) = resolve_payload_project(payload) else {
        return json!({});
    };
    let ctx = crate::contracts::Context {
        session: session_id.to_string(),
        project,
    };
    let tool_call_id = tool_call.get("id").and_then(Value::as_str);
    let step_idx = payload.get("stepIdx").and_then(Value::as_u64);
    crate::session::observe_agy_steps(&ctx, args, tool_call_id, step_idx);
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

fn handle_pre_invocation(payload: &Value) -> Result<(Value, Option<(String, PendingDelivery)>)> {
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
    let initial_num_steps = payload.get("initialNumSteps").and_then(|v| v.as_u64());
    let last_user_input = payload.get("lastUserInput").and_then(Value::as_str);
    let is_subagent = is_subagent_payload(payload);
    let outcome = match crate::session::plan_agy_delivery(
        &ctx,
        &scan.entries,
        invocation_num,
        initial_num_steps,
        scan.diagnostics.len(),
        last_user_input,
        is_subagent,
    ) {
        Ok(outcome) => outcome,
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
            outcome.pending.map(|p| (session_id.to_string(), p)),
        )),
        None => Ok((json!({}), None)),
    }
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
    let clean_args = crate::host::strip_internal_fields(&tool_args);
    let token = match issue_binding(session_id, norm_tool, project.as_deref(), &clean_args) {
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
