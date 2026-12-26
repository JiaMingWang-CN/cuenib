use crate::contracts::{BINDING_FIELD, Context, CuenibError, Result};
use crate::dsh_ticket::{consume_ticket, issue_ticket};
use crate::host::{ensure_root_initialized, lock_dsh_host};
use crate::operations;
use crate::scope::resolve_project;
use crate::windows::SessionLock;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::path::PathBuf;

const ALLOWED_DSH_TOOLS: &[&str] = &[
    "memory_list",
    "memory_read",
    "memory_write",
    "memory_forget",
    "memory_restore",
];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScopeSnapshot {
    session: String,
    #[serde(default)]
    cwd: Option<String>,
    epoch: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CallRequest {
    scope: ScopeSnapshot,
    call: String,
    tool: String,
    args: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProtocolRequest {
    v: u32,
    op: String,
    #[serde(default)]
    request: Option<CallRequest>,
    #[serde(default)]
    ticket: Option<String>,
    #[serde(default)]
    scope: Option<ScopeSnapshot>,
    #[serde(default)]
    message_id: Option<String>,
    #[serde(default)]
    delivery_id: Option<String>,
    #[serde(default)]
    force: Option<bool>,
    #[serde(default)]
    ptc: Option<bool>,
    #[serde(default)]
    rules_suppressed: Option<bool>,
}

fn validate_non_empty(val: &str, label: &str) -> Result<String> {
    let trimmed = val.trim();
    if trimmed.is_empty() || trimmed != val {
        return Err(CuenibError::invalid_input(format!(
            "{label} must be a non-empty string without surrounding whitespace"
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_call_args_no_auth_fields(args: &Value) -> Result<()> {
    let map = args
        .as_object()
        .ok_or_else(|| CuenibError::invalid_input("tool arguments must be a JSON object"))?;
    for key in map.keys() {
        if key == BINDING_FIELD || key == "turbo" || key == "approved" {
            return Err(CuenibError::invalid_input(
                "forbidden authorization override field",
            ));
        }
    }
    if let Some(note) = map.get("note").and_then(Value::as_object) {
        for key in note.keys() {
            if key == BINDING_FIELD || key == "turbo" || key == "approved" {
                return Err(CuenibError::invalid_input(
                    "forbidden authorization override field",
                ));
            }
        }
    }
    Ok(())
}

fn resolve_scope_project(cwd: Option<&str>) -> Result<Option<String>> {
    match cwd {
        None => Ok(None),
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err(CuenibError::scope_denied(
                    "workspace cwd must be a non-empty absolute directory or null",
                ));
            }
            let path = PathBuf::from(raw);
            if !path.is_absolute() || !path.is_dir() {
                return Err(CuenibError::scope_denied(
                    "workspace cwd must be an existing absolute directory",
                ));
            }
            resolve_project(&[path], None)
        }
    }
}

fn handle_request(raw: &str) -> Result<Value> {
    if raw.trim().is_empty() {
        return Err(CuenibError::invalid_input("empty protocol request"));
    }

    let mut stream = serde_json::Deserializer::from_str(raw).into_iter::<ProtocolRequest>();
    let req = stream
        .next()
        .ok_or_else(|| CuenibError::invalid_input("empty protocol request"))?
        .map_err(|e| CuenibError::invalid_input(format!("invalid protocol JSON: {e}")))?;

    // Reject trailing bytes or multiple concatenated requests.
    let remainder = &raw[stream.byte_offset()..];
    if !remainder.trim().is_empty() {
        return Err(CuenibError::invalid_input(
            "expected exactly one JSON request per process",
        ));
    }

    if req.v != 1 {
        return Err(CuenibError::invalid_input("unsupported protocol version"));
    }

    match req.op.as_str() {
        "schemas" => {
            if req.request.is_some() || req.ticket.is_some() {
                return Err(CuenibError::invalid_input(
                    "schemas operation does not accept request or ticket",
                ));
            }
            Ok(operations::schemas())
        }
        "issue" => {
            if req.ticket.is_some() {
                return Err(CuenibError::invalid_input(
                    "issue operation does not accept ticket",
                ));
            }
            let call_req = req
                .request
                .ok_or_else(|| CuenibError::invalid_input("missing request for issue"))?;
            let session = validate_non_empty(&call_req.scope.session, "scope.session")?;
            let epoch = validate_non_empty(&call_req.scope.epoch, "scope.epoch")?;
            let call_id = validate_non_empty(&call_req.call, "call")?;
            if !ALLOWED_DSH_TOOLS.contains(&call_req.tool.as_str()) {
                return Err(CuenibError::invalid_input(
                    "unsupported or disabled DSH tool",
                ));
            }
            validate_call_args_no_auth_fields(&call_req.args)?;

            let project = resolve_scope_project(call_req.scope.cwd.as_deref())?;
            let ticket = issue_ticket(
                &session,
                &call_id,
                &call_req.tool,
                project.as_deref(),
                &epoch,
                &call_req.args,
            )?;
            Ok(json!({ "ticket": ticket }))
        }
        "invoke" => {
            let call_req = req
                .request
                .ok_or_else(|| CuenibError::invalid_input("missing request for invoke"))?;
            let ticket = req
                .ticket
                .as_deref()
                .ok_or_else(|| CuenibError::untrusted("missing ticket for invoke"))?;

            let session = validate_non_empty(&call_req.scope.session, "scope.session")?;
            let epoch = validate_non_empty(&call_req.scope.epoch, "scope.epoch")?;
            let call_id = validate_non_empty(&call_req.call, "call")?;
            if !ALLOWED_DSH_TOOLS.contains(&call_req.tool.as_str()) {
                return Err(CuenibError::untrusted("unsupported or disabled DSH tool"));
            }
            validate_call_args_no_auth_fields(&call_req.args)?;

            let root = ensure_root_initialized()?;
            let _session_lock = SessionLock::acquire(&root, &session)?;

            let project = resolve_scope_project(call_req.scope.cwd.as_deref())?;
            consume_ticket(
                ticket,
                &session,
                &call_id,
                &call_req.tool,
                project.as_deref(),
                &epoch,
                &call_req.args,
            )?;

            let ctx = Context { session, project };
            operations::execute(&ctx, &call_req.tool, &call_req.args)
        }
        "plan" => {
            let scope = req
                .scope
                .ok_or_else(|| CuenibError::invalid_input("missing scope for plan"))?;
            let message_id = req
                .message_id
                .as_deref()
                .ok_or_else(|| CuenibError::invalid_input("missing messageId for plan"))?;
            let session = validate_non_empty(&scope.session, "scope.session")?;
            let _epoch = validate_non_empty(&scope.epoch, "scope.epoch")?;
            let message_id = validate_non_empty(message_id, "messageId")?;
            let force = req.force.unwrap_or(false);
            let opts = crate::session::CatalogOptions {
                ptc: req.ptc.unwrap_or(false),
                rules_suppressed: req.rules_suppressed.unwrap_or(false),
                reserve_bytes: 36,
            };

            let root = ensure_root_initialized()?;
            let _session_lock = SessionLock::acquire(&root, &session)?;
            let project = resolve_scope_project(scope.cwd.as_deref())?;
            let ctx = Context { session, project };
            let scan = crate::catalog::scan_for_delivery(&ctx)?;
            let (message, delivery_id) = crate::session::plan_dsh_delivery(
                &ctx,
                &scan.entries,
                &scan.diagnostics,
                &message_id,
                force,
                opts,
            )?;
            Ok(json!({
                "message": message,
                "deliveryId": delivery_id
            }))
        }
        "confirm" => {
            let scope = req
                .scope
                .ok_or_else(|| CuenibError::invalid_input("missing scope for confirm"))?;
            let message_id = req
                .message_id
                .as_deref()
                .ok_or_else(|| CuenibError::invalid_input("missing messageId for confirm"))?;
            let delivery_id = req
                .delivery_id
                .as_deref()
                .ok_or_else(|| CuenibError::invalid_input("missing deliveryId for confirm"))?;
            let session = validate_non_empty(&scope.session, "scope.session")?;
            let _epoch = validate_non_empty(&scope.epoch, "scope.epoch")?;
            let message_id = validate_non_empty(message_id, "messageId")?;
            let delivery_id = validate_non_empty(delivery_id, "deliveryId")?;

            let root = ensure_root_initialized()?;
            let _session_lock = SessionLock::acquire(&root, &session)?;
            let project = resolve_scope_project(scope.cwd.as_deref())?;
            let accepted = crate::session::confirm_dsh_delivery(
                &session,
                project.as_deref(),
                &message_id,
                &delivery_id,
            )?;
            Ok(json!({ "accepted": accepted }))
        }
        _ => Err(CuenibError::invalid_input("unsupported protocol operation")),
    }
}

/// Runs one private DSH protocol v1 exchange over stdin/stdout.
/// Locks this process to the DSH host identity (`~/.cuenib/runtime/dsh/`) before any file I/O.
pub fn run() -> Result<()> {
    lock_dsh_host()?;

    let mut raw = String::new();
    io::stdin()
        .read_to_string(&mut raw)
        .map_err(|e| CuenibError::io(format!("failed to read stdin: {e}")))?;

    let response = match crate::windows::with_lock_budget(|| handle_request(&raw)) {
        Ok(value) => json!({ "ok": true, "value": value }),
        Err(err) => json!({
            "ok": false,
            "error": {
                "code": err.code,
                "message": err.message,
            }
        }),
    };

    let encoded = serde_json::to_string(&response)
        .map_err(|e| CuenibError::io(format!("failed to serialize dsh response: {e}")))?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{encoded}")
        .and_then(|_| stdout.flush())
        .map_err(|e| CuenibError::io(format!("failed to write stdout: {e}")))?;
    Ok(())
}
