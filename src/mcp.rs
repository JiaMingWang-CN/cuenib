use crate::contracts::{BINDING_FIELD, CuenibError, Result};
use crate::host::bind_call;
use crate::operations;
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
    fn tool_schema_with_binding(all: &Value, name: &str) -> Map<String, Value> {
        let mut schema = all
            .get(name)
            .and_then(Value::as_object)
            .cloned()
            .expect("missing canonical tool schema");
        let props = schema
            .entry("properties")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .expect("tool schema properties must be an object");
        props.insert(
            BINDING_FIELD.to_string(),
            json!({
                "type": "string",
                "description": "Internal field injected by the Cuenib PreToolUse hook. Do not set manually."
            }),
        );
        schema
    }

    fn tool_definitions() -> Vec<Tool> {
        let all_schemas = operations::schemas();
        let memory_list_schema = Self::tool_schema_with_binding(&all_schemas, "memory_list");
        let memory_read_schema = Self::tool_schema_with_binding(&all_schemas, "memory_read");
        let memory_write_schema = Self::tool_schema_with_binding(&all_schemas, "memory_write");
        let memory_forget_schema = Self::tool_schema_with_binding(&all_schemas, "memory_forget");
        let memory_restore_schema = Self::tool_schema_with_binding(&all_schemas, "memory_restore");

        vec![
            Tool::new(
                Cow::Borrowed("memory_list"),
                Cow::Borrowed(
                    "Call with {} to list active memory summaries and IDs across global and current project memory (when available). Do not pass scope or make separate calls per scope. Use trash=true for deleted entries and pass the returned next value as cursor to continue. Use memory_read for bodies.",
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
                    "Save a reusable preference, project convention or verified correction after checking memory_list. Supply exactly one write condition: expectAbsent=true to create (id=note.name), or base=<revision from memory_read in this session> to update the existing id.",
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
        crate::windows::with_lock_budget(|| {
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
            let (ctx, clean_args) = match bind_call(&bind_input) {
                Ok(bound) => bound,
                Err(err) => return Self::json_err(&err),
            };
            if let Some(obj) = args.as_object()
                && (obj.contains_key("turbo") || obj.contains_key("approved"))
            {
                return Self::json_err(&CuenibError::invalid_input(
                    "forbidden authorization override field",
                ));
            }

            let root = match crate::host::ensure_root_initialized() {
                Ok(root) => root,
                Err(err) => return Self::json_err(&err),
            };
            let _session_lock = match crate::windows::SessionLock::acquire(&root, &ctx.session) {
                Ok(lock) => lock,
                Err(err) => return Self::json_err(&err),
            };
            match operations::execute(&ctx, name, &clean_args) {
                Ok(val) => {
                    if name == "memory_write"
                        && let (Some(scope_str), Some(id), Some(revision)) = (
                            val.get("scope").and_then(Value::as_str),
                            val.get("id").and_then(Value::as_str),
                            val.get("revision").and_then(Value::as_str),
                        )
                    {
                        let scope = if scope_str == "global" {
                            crate::contracts::Scope::Global
                        } else {
                            crate::contracts::Scope::Project
                        };
                        crate::host::record_explicit_write_locked(
                            &root,
                            &ctx.session,
                            scope,
                            id,
                            revision,
                        );
                    }
                    Self::json_ok(val)
                }
                Err(err) => Self::json_err(&err),
            }
        })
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
