use crate::catalog;
use crate::contracts::{CuenibError, MemoryRef, Result, Scope};
use crate::host::bind;
use rmcp::ErrorData as McpError;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt};
use rmcp::transport::io::stdio;
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct CuenibServer;

impl CuenibServer {
    fn tool_definitions() -> Vec<Tool> {
        let memory_list_schema = serde_json::from_value::<Map<String, Value>>(json!({
            "type": "object",
            "properties": {
                "cursor": {
                    "type": "string",
                    "description": "Pagination cursor returned by a previous memory_list call."
                },
                "trash": {
                    "type": "boolean",
                    "description": "When true, list soft-deleted entries in the current scope trash."
                },
                "_cuenibBinding": {
                    "type": "string",
                    "description": "Internal field injected by the Cuenib PreToolUse hook. Do not set manually."
                }
            },
            "additionalProperties": false
        }))
        .expect("valid memory_list schema");

        let memory_read_schema = serde_json::from_value::<Map<String, Value>>(json!({
            "type": "object",
            "required": ["scope", "id"],
            "properties": {
                "scope": {
                    "type": "string",
                    "enum": ["global", "project"]
                },
                "id": {
                    "type": "string",
                    "description": "Memory ID (filename stem without .md), or trashId when trash=true."
                },
                "trash": {
                    "type": "boolean",
                    "description": "When true, read from the current scope trash."
                },
                "_cuenibBinding": {
                    "type": "string",
                    "description": "Internal field injected by the Cuenib PreToolUse hook. Do not set manually."
                }
            },
            "additionalProperties": false
        }))
        .expect("valid memory_read schema");

        let memory_write_schema = serde_json::from_value::<Map<String, Value>>(json!({
            "type": "object",
            "required": ["scope", "id", "note"],
            "properties": {
                "scope": {
                    "type": "string",
                    "enum": ["global", "project"]
                },
                "id": {
                    "type": "string",
                    "description": "Target memory ID (filename stem without .md)."
                },
                "expectAbsent": {
                    "type": "boolean",
                    "description": "Set true when creating a new memory entry."
                },
                "base": {
                    "type": "string",
                    "description": "Revision returned by memory_read in this session when updating."
                },
                "note": {
                    "type": "object",
                    "required": ["name", "description", "body"],
                    "properties": {
                        "name": { "type": "string" },
                        "description": { "type": "string" },
                        "body": { "type": "string" }
                    },
                    "additionalProperties": false
                },
                "_cuenibBinding": {
                    "type": "string",
                    "description": "Internal field injected by the Cuenib PreToolUse hook. Do not set manually."
                }
            },
            "additionalProperties": false
        }))
        .expect("valid memory_write schema");

        let memory_forget_schema = serde_json::from_value::<Map<String, Value>>(json!({
            "type": "object",
            "required": ["scope", "id", "base", "reason"],
            "properties": {
                "scope": {
                    "type": "string",
                    "enum": ["global", "project"]
                },
                "id": {
                    "type": "string",
                    "description": "Exact memory ID (or specific trashId when trash=true)."
                },
                "base": {
                    "type": "string",
                    "description": "Revision returned by memory_read in this session."
                },
                "reason": {
                    "type": "string",
                    "description": "Reason for forgetting or permanently deleting."
                },
                "permanent": {
                    "type": "boolean",
                    "description": "Default false (moves to recoverable trash). Set true only when explicitly requested."
                },
                "trash": {
                    "type": "boolean",
                    "description": "When true, target a specific entry inside the current scope trash."
                },
                "_cuenibBinding": {
                    "type": "string",
                    "description": "Internal field injected by the Cuenib PreToolUse hook. Do not set manually."
                }
            },
            "additionalProperties": false
        }))
        .expect("valid memory_forget schema");

        let memory_restore_schema = serde_json::from_value::<Map<String, Value>>(json!({
            "type": "object",
            "required": ["scope", "id", "base", "reason"],
            "properties": {
                "scope": {
                    "type": "string",
                    "enum": ["global", "project"]
                },
                "id": {
                    "type": "string",
                    "description": "Specific trashId returned by memory_list(trash=true)."
                },
                "base": {
                    "type": "string",
                    "description": "Revision returned by memory_read(trash=true) in this session."
                },
                "reason": {
                    "type": "string",
                    "description": "Reason for restoring this entry."
                },
                "_cuenibBinding": {
                    "type": "string",
                    "description": "Internal field injected by the Cuenib PreToolUse hook. Do not set manually."
                }
            },
            "additionalProperties": false
        }))
        .expect("valid memory_restore schema");

        vec![
            Tool::new(
                Cow::Borrowed("memory_list"),
                Cow::Borrowed(
                    "List bounded memory directory entries for the current project and global scopes without bodies.",
                ),
                Arc::new(memory_list_schema),
            ),
            Tool::new(
                Cow::Borrowed("memory_read"),
                Cow::Borrowed(
                    "Read a specific memory entry's full Markdown body and current revision fingerprint.",
                ),
                Arc::new(memory_read_schema),
            ),
            Tool::new(
                Cow::Borrowed("memory_write"),
                Cow::Borrowed(
                    "Create a new memory (expectAbsent=true) or update an existing one using the revision from memory_read (base).",
                ),
                Arc::new(memory_write_schema),
            ),
            Tool::new(
                Cow::Borrowed("memory_forget"),
                Cow::Borrowed(
                    "Soft-delete a memory into scope trash (default) or permanently delete a specific entry when permanent=true.",
                ),
                Arc::new(memory_forget_schema),
            ),
            Tool::new(
                Cow::Borrowed("memory_restore"),
                Cow::Borrowed(
                    "Restore a specific trash entry back into active scope without overwriting existing IDs.",
                ),
                Arc::new(memory_restore_schema),
            ),
        ]
    }

    fn json_ok(value: Value) -> CallToolResponse {
        CallToolResponse::Complete(CallToolResult::success(vec![ContentBlock::text(
            value.to_string(),
        )]))
    }

    fn json_err(err: &CuenibError) -> CallToolResponse {
        CallToolResponse::Complete(CallToolResult::error(vec![ContentBlock::text(
            err.to_error_json(),
        )]))
    }

    fn dispatch(&self, name: &str, args: Value, meta: &Map<String, Value>) -> CallToolResponse {
        if let Err(err) = crate::host::ensure_root_initialized()
            && err.code == "ROOT_CONFLICT"
        {
            return Self::json_err(&err);
        }
        let bind_input = json!({
            "toolName": name,
            "arguments": args,
            "_meta": meta,
        });
        let ctx = match bind(&bind_input) {
            Ok(ctx) => ctx,
            Err(err) => return Self::json_err(&err),
        };
        if let Some(obj) = args.as_object()
            && (obj.contains_key("turbo") || obj.contains_key("approved"))
        {
            return Self::json_err(&CuenibError::invalid_input(
                "forbidden authorization override field",
            ));
        }

        match name {
            "memory_list" => {
                let trash = args.get("trash").and_then(|v| v.as_bool()).unwrap_or(false);
                let cursor = args.get("cursor").and_then(|v| v.as_str());
                match catalog::scan_with_diagnostics(&ctx, trash) {
                    Ok(scan) => match crate::index::page(&scan.entries, cursor) {
                        Ok(p) => Self::json_ok(json!({
                            "items": p.items,
                            "diagnostics": scan.diagnostics,
                            "warn": p.warn,
                            "remainingNames": p.remaining_names,
                            "remainingDescriptions": p.remaining_descriptions,
                            "next": p.next,
                            "renderedBytes": p.rendered_bytes
                        })),
                        Err(err) => Self::json_err(&err),
                    },
                    Err(err) => Self::json_err(&err),
                }
            }
            "memory_read" => {
                let scope = match args.get("scope").and_then(|v| v.as_str()) {
                    Some("global") => Scope::Global,
                    Some("project") => Scope::Project,
                    _ => {
                        return Self::json_err(&CuenibError::invalid_input(
                            "scope must be 'global' or 'project'",
                        ));
                    }
                };
                let Some(id) = args.get("id").and_then(|v| v.as_str()) else {
                    return Self::json_err(&CuenibError::invalid_input("missing memory id"));
                };
                let trash = args.get("trash").and_then(|v| v.as_bool()).unwrap_or(false);
                let item = MemoryRef {
                    scope,
                    id: id.to_string(),
                };
                match catalog::read_inner(&ctx, &item, trash) {
                    Ok(record) => match serde_json::to_value(record) {
                        Ok(val) => Self::json_ok(val),
                        Err(_) => {
                            Self::json_err(&CuenibError::io("failed to serialize memory record"))
                        }
                    },
                    Err(err) => Self::json_err(&err),
                }
            }
            "memory_write" => {
                let scope = match args.get("scope").and_then(|v| v.as_str()) {
                    Some("global") => Scope::Global,
                    Some("project") => Scope::Project,
                    _ => {
                        return Self::json_err(&CuenibError::invalid_input(
                            "scope must be 'global' or 'project'",
                        ));
                    }
                };
                let Some(id) = args.get("id").and_then(|v| v.as_str()) else {
                    return Self::json_err(&CuenibError::invalid_input("missing memory id"));
                };
                let expect_absent = args
                    .get("expectAbsent")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let base = args
                    .get("base")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                let Some(note_val) = args.get("note") else {
                    return Self::json_err(&CuenibError::invalid_input("missing note object"));
                };
                let note: crate::contracts::Note = match serde_json::from_value(note_val.clone()) {
                    Ok(n) => n,
                    Err(_) => {
                        return Self::json_err(&CuenibError::invalid_input(
                            "note must contain non-empty name, description, and body",
                        ));
                    }
                };
                let req = crate::contracts::Write {
                    scope,
                    id: id.to_string(),
                    expect_absent,
                    base,
                    note,
                };
                match crate::store::write(&ctx, req) {
                    Ok(res) => match serde_json::to_value(res) {
                        Ok(val) => Self::json_ok(val),
                        Err(_) => {
                            Self::json_err(&CuenibError::io("failed to serialize write result"))
                        }
                    },
                    Err(err) => Self::json_err(&err),
                }
            }
            "memory_forget" => {
                let scope = match args.get("scope").and_then(|v| v.as_str()) {
                    Some("global") => Scope::Global,
                    Some("project") => Scope::Project,
                    _ => {
                        return Self::json_err(&CuenibError::invalid_input(
                            "scope must be 'global' or 'project'",
                        ));
                    }
                };
                let (Some(id), Some(base), Some(reason)) = (
                    args.get("id").and_then(|v| v.as_str()),
                    args.get("base").and_then(|v| v.as_str()),
                    args.get("reason").and_then(|v| v.as_str()),
                ) else {
                    return Self::json_err(&CuenibError::invalid_input(
                        "memory_forget requires scope, id, base, and reason",
                    ));
                };
                let permanent = args
                    .get("permanent")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let trash = args.get("trash").and_then(|v| v.as_bool()).unwrap_or(false);
                let req = crate::contracts::Forget {
                    scope,
                    id: id.to_string(),
                    base: base.to_string(),
                    reason: reason.to_string(),
                    permanent,
                    trash,
                };
                match crate::store::forget(&ctx, req) {
                    Ok(res) => match serde_json::to_value(res) {
                        Ok(val) => Self::json_ok(val),
                        Err(_) => {
                            Self::json_err(&CuenibError::io("failed to serialize forget result"))
                        }
                    },
                    Err(err) => Self::json_err(&err),
                }
            }
            "memory_restore" => {
                let scope = match args.get("scope").and_then(|v| v.as_str()) {
                    Some("global") => Scope::Global,
                    Some("project") => Scope::Project,
                    _ => {
                        return Self::json_err(&CuenibError::invalid_input(
                            "scope must be 'global' or 'project'",
                        ));
                    }
                };
                let (Some(id), Some(base), Some(reason)) = (
                    args.get("id").and_then(|v| v.as_str()),
                    args.get("base").and_then(|v| v.as_str()),
                    args.get("reason").and_then(|v| v.as_str()),
                ) else {
                    return Self::json_err(&CuenibError::invalid_input(
                        "memory_restore requires scope, id, base, and reason",
                    ));
                };
                let req = crate::contracts::Restore {
                    scope,
                    id: id.to_string(),
                    base: base.to_string(),
                    reason: reason.to_string(),
                };
                match crate::store::restore(&ctx, req) {
                    Ok(entry) => match serde_json::to_value(entry) {
                        Ok(val) => Self::json_ok(val),
                        Err(_) => {
                            Self::json_err(&CuenibError::io("failed to serialize restored entry"))
                        }
                    },
                    Err(err) => Self::json_err(&err),
                }
            }
            _ => Self::json_err(&CuenibError::invalid_input("unknown tool")),
        }
    }
}

impl ServerHandler for CuenibServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("cuenib", env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, McpError> {
        Ok(ListToolsResult {
            tools: Self::tool_definitions(),
            ..Default::default()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, McpError> {
        let args = Value::Object(request.arguments.unwrap_or_default());
        let meta = &context.meta.0;
        Ok(self.dispatch(request.name.as_ref(), args, meta))
    }
}

pub fn run() -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CuenibError::io(format!("failed to start async runtime: {e}")))?;

    rt.block_on(async {
        let service = CuenibServer
            .serve(stdio())
            .await
            .map_err(|e| CuenibError::io(format!("failed to start MCP server: {e}")))?;
        service
            .waiting()
            .await
            .map_err(|e| CuenibError::io(format!("MCP server terminated with error: {e}")))?;
        Ok(())
    })
}
