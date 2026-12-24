use serde::{Deserialize, Serialize};
use std::fmt;

pub const ROOT_MARKER_FILE: &str = "cuenib.root.json";
pub const ROOT_FORMAT: &str = "cuenib";
pub const ROOT_VERSION: u32 = 1;
pub const CONVERSATION_META_KEY: &str = "antigravity.google/conversation_id";
pub const BINDING_FIELD: &str = "_cuenibBinding";

pub type Result<T> = std::result::Result<T, CuenibError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CuenibError {
    pub code: &'static str,
    pub message: String,
}

impl CuenibError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn untrusted(message: impl Into<String>) -> Self {
        Self::new("UNTRUSTED", message)
    }

    pub fn root_conflict(message: impl Into<String>) -> Self {
        Self::new("ROOT_CONFLICT", message)
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new("INVALID_INPUT", message)
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new("IO_ERROR", message)
    }

    pub fn to_error_json(&self) -> String {
        serde_json::json!({
            "code": self.code,
            "message": self.message,
        })
        .to_string()
    }
}

impl fmt::Display for CuenibError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CuenibError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    Global,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub session: String,
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRef {
    pub scope: Scope,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub name: String,
    pub description: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub scope: Scope,
    pub id: String,
    pub revision: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub summary_stale: bool,
    #[serde(default)]
    pub needs_read: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trash_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    #[serde(flatten)]
    pub entry: Entry,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RootMarker {
    pub format: String,
    pub version: u32,
}
