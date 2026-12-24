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

    let (output, confirm) = handle_event_with_confirm(&payload)?;
    let encoded = serde_json::to_string(&output).map_err(|e| {
        crate::contracts::CuenibError::io(format!("failed to serialize hook output: {e}"))
    })?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{encoded}")
        .and_then(|_| stdout.flush())
        .map_err(|e| crate::contracts::CuenibError::io(format!("failed to write stdout: {e}")))?;

    if let Some((session_id, pending)) = confirm {
        let _ = crate::session::confirm_delivery(&session_id, &pending);
    }
    Ok(())
}

pub fn handle_event(payload: &Value) -> Result<Value> {
    let (output, confirm) = handle_event_with_confirm(payload)?;
    if let Some((session_id, pending)) = confirm {
        crate::session::confirm_delivery(&session_id, &pending)?;
    }
    Ok(output)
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
        _ => Ok((json!({}), None)),
    }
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
        return Err(err);
    }

    let project = resolve_payload_project(payload)?;
    let ctx = crate::contracts::Context {
        session: session_id.to_string(),
        project,
    };
    let entries = crate::catalog::scan(&ctx)?;
    let invocation_num = payload.get("invocationNum").and_then(|v| v.as_u64());
    let outcome = crate::session::plan_delivery(&ctx, &entries, invocation_num)?;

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

fn handle_pre_tool_use(payload: &Value) -> Result<Value> {
    let session_id = payload
        .get("conversationId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(session_id) = session_id else {
        return Ok(json!({}));
    };

    let Some(tool_call) = payload.get("toolCall") else {
        return Ok(json!({}));
    };
    let raw_name = tool_call.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let tool_args = tool_call.get("args").cloned().unwrap_or_else(|| json!({}));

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
