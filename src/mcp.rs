use crate::contracts::{CuenibError, Result};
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

        vec![Tool::new(
            Cow::Borrowed("memory_list"),
            Cow::Borrowed(
                "List bounded memory directory entries for the current project and global scopes without bodies.",
            ),
            Arc::new(memory_list_schema),
        )]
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
        let bind_input = json!({
            "toolName": name,
            "arguments": args,
            "_meta": meta,
        });
        let _ctx = match bind(&bind_input) {
            Ok(ctx) => ctx,
            Err(err) => return Self::json_err(&err),
        };

        match name {
            "memory_list" => {
                if let Err(err) = crate::host::ensure_root_initialized() {
                    return Self::json_err(&err);
                }
                Self::json_ok(json!({
                    "items": [],
                    "warn": false,
                    "remainingNames": 0,
                    "remainingDescriptions": 0,
                    "next": Value::Null
                }))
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
