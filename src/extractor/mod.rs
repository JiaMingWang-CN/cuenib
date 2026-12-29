pub mod client;
mod diagnostics;
pub mod pipeline;
pub mod queue;
pub mod turn;

use crate::contracts::{CuenibError, Result};
use crate::host::{
    HostKind, current_host_dir_name, ensure_root_initialized, now_epoch_secs, sha256_hex,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const CONFIG_FILE_NAME: &str = "config.json";
pub const EXTRACTOR_LOG_FILE_NAME: &str = "extractor.log";
pub const EXTRACTOR_LOG_ROTATE_BYTES: u64 = 256 * 1024;
pub const DEFAULT_INTERVAL_TURNS: u32 = 5;
pub const MIN_INTERVAL_TURNS: u32 = 1;
pub const MAX_INTERVAL_TURNS: u32 = 64;

const DEEPSEEK_REASONING_EFFORTS: &[&str] = &[
    "none", "low", "high", "max", "minimal", "medium", "xhigh", "ultra",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderKind {
    #[serde(rename = "deepseek")]
    Deepseek,
    #[serde(rename = "openai-chat")]
    OpenAiChat,
    #[serde(rename = "openai-responses")]
    OpenAiResponses,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::Deepseek => "deepseek",
            ProviderKind::OpenAiChat => "openai-chat",
            ProviderKind::OpenAiResponses => "openai-responses",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "deepseek" => Some(ProviderKind::Deepseek),
            "openai-chat" => Some(ProviderKind::OpenAiChat),
            "openai-responses" => Some(ProviderKind::OpenAiResponses),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedExtractorConfig {
    pub provider: ProviderKind,
    pub model_name: String,
    pub api_key: String,
    pub api_key_env: Option<String>,
    pub endpoint_url: String,
    pub endpoint_summary: String,
    pub reasoning_effort: Option<String>,
    pub interval_turns: u32,
    pub allow_forget: bool,
    pub log_conversations: bool,
    pub target_fingerprint: String,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum ConfigStatus {
    Disabled,
    Invalid(String),
    Ready(ResolvedExtractorConfig),
}

fn is_valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn resolve_api_key(raw: &str) -> std::result::Result<(String, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("extractor.apiKey must be non-empty".to_string());
    }
    if let Some(env_name) = trimmed.strip_prefix("env:") {
        if !is_valid_env_name(env_name) {
            return Err("extractor.apiKey env variable name is invalid".to_string());
        }
        let val = std::env::var(env_name)
            .map_err(|_| format!("environment variable '{env_name}' is not set"))?;
        if val.trim().is_empty() {
            return Err(format!("environment variable '{env_name}' is empty"));
        }
        return Ok((val, Some(env_name.to_string())));
    }
    Ok((trimmed.to_string(), None))
}

pub fn load_config_status(root: &Path) -> ConfigStatus {
    let config_path = root.join(CONFIG_FILE_NAME);
    match fs::symlink_metadata(&config_path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return ConfigStatus::Disabled,
        Err(_) => return ConfigStatus::Invalid("failed to inspect config.json".to_string()),
        Ok(_) => {}
    }

    let bytes = match crate::windows::read_safe_file(root, &config_path) {
        Ok(b) => b,
        Err(err) => {
            return ConfigStatus::Invalid(format!(
                "unsafe or unreadable config.json ({})",
                err.code
            ));
        }
    };

    let parsed: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return ConfigStatus::Invalid("config.json is not valid JSON".to_string()),
    };

    let Some(root_obj) = parsed.as_object() else {
        return ConfigStatus::Invalid("config.json root must be a JSON object".to_string());
    };

    let Some(ext_val) = root_obj.get("extractor") else {
        return ConfigStatus::Disabled;
    };
    let Some(ext_obj) = ext_val.as_object() else {
        return ConfigStatus::Invalid("extractor must be a JSON object".to_string());
    };

    let enabled = match ext_obj.get("enabled") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return ConfigStatus::Invalid("extractor.enabled must be a boolean".to_string()),
    };
    if !enabled {
        return ConfigStatus::Disabled;
    }

    let Some(provider_raw) = ext_obj.get("provider").and_then(Value::as_str) else {
        return ConfigStatus::Invalid("extractor.provider must be a string".to_string());
    };
    let Some(provider) = ProviderKind::parse(provider_raw) else {
        return ConfigStatus::Invalid(
            "extractor.provider must be one of deepseek, openai-chat, openai-responses".to_string(),
        );
    };

    let Some(model_raw) = ext_obj.get("modelName").and_then(Value::as_str) else {
        return ConfigStatus::Invalid("extractor.modelName must be a string".to_string());
    };
    let model_name = model_raw.trim().to_string();
    if model_name.is_empty() {
        return ConfigStatus::Invalid("extractor.modelName must be non-empty".to_string());
    }

    let Some(api_key_raw) = ext_obj.get("apiKey").and_then(Value::as_str) else {
        return ConfigStatus::Invalid("extractor.apiKey must be a string".to_string());
    };
    let (api_key, api_key_env) = match resolve_api_key(api_key_raw) {
        Ok(pair) => pair,
        Err(msg) => return ConfigStatus::Invalid(msg),
    };

    let url_opt = match ext_obj.get("url") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return ConfigStatus::Invalid("extractor.url must be a string".to_string()),
    };
    let (endpoint_url, endpoint_summary) =
        match client::validate_and_normalize_url(provider, url_opt) {
            Ok(pair) => pair,
            Err(msg) => return ConfigStatus::Invalid(msg),
        };

    let interval_turns = match ext_obj.get("intervalTurns") {
        None => DEFAULT_INTERVAL_TURNS,
        Some(v) => {
            let Some(n) = v.as_u64() else {
                return ConfigStatus::Invalid(
                    "extractor.intervalTurns must be an integer between 1 and 64".to_string(),
                );
            };
            if n < u64::from(MIN_INTERVAL_TURNS) || n > u64::from(MAX_INTERVAL_TURNS) {
                return ConfigStatus::Invalid(
                    "extractor.intervalTurns must be between 1 and 64".to_string(),
                );
            }
            n as u32
        }
    };

    let mut warnings = Vec::new();
    let reasoning_effort = match ext_obj.get("reasoningEffort") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else if provider == ProviderKind::Deepseek {
                if !DEEPSEEK_REASONING_EFFORTS.contains(&trimmed) {
                    return ConfigStatus::Invalid(
                        "extractor.reasoningEffort is not supported for deepseek".to_string(),
                    );
                }
                Some(trimmed.to_string())
            } else {
                warnings.push(
                    "extractor.reasoningEffort is ignored for non-deepseek providers".to_string(),
                );
                None
            }
        }
        Some(_) => {
            return ConfigStatus::Invalid("extractor.reasoningEffort must be a string".to_string());
        }
    };

    let allow_forget = match ext_obj.get("allowForget") {
        None => true,
        Some(Value::Bool(value)) => *value,
        Some(_) => return ConfigStatus::Invalid("extractor.allowForget must be a boolean".into()),
    };
    let log_conversations = match ext_obj.get("logConversations") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return ConfigStatus::Invalid("extractor.logConversations must be a boolean".into());
        }
    };
    let target_fingerprint =
        sha256_hex(format!("{}\0{}\0{}", provider.as_str(), model_name, endpoint_url).as_bytes());

    ConfigStatus::Ready(ResolvedExtractorConfig {
        provider,
        model_name,
        api_key,
        api_key_env,
        endpoint_url,
        endpoint_summary,
        reasoning_effort,
        interval_turns,
        allow_forget,
        log_conversations,
        target_fingerprint,
        warnings,
    })
}

pub(crate) fn extractor_dir_for_host(root: &Path, host: HostKind) -> PathBuf {
    let sub = match host {
        HostKind::Agy => "agy",
        HostKind::Dsh => "dsh",
    };
    root.join("runtime").join(sub).join("extractor")
}

pub(crate) fn append_log(
    root: &Path,
    stage: &str,
    outcome: &str,
    status: Option<u16>,
    count: usize,
    elapsed_ms: u64,
) {
    append_event(
        root,
        json!({
            "stage": stage, "outcome": outcome, "status": status,
            "count": count, "elapsedMs": elapsed_ms,
        }),
    );
}

fn append_event(root: &Path, mut line: Value) {
    let host_sub = current_host_dir_name();
    let Ok(dir) = crate::windows::ensure_dir_chain_safe(
        root,
        &["runtime", host_sub, "extractor"],
        CuenibError::root_conflict,
    ) else {
        return;
    };
    let log_path = dir.join(EXTRACTOR_LOG_FILE_NAME);
    if let Ok(meta) = fs::symlink_metadata(&log_path)
        && meta.len() >= EXTRACTOR_LOG_ROTATE_BYTES
    {
        let backup = dir.join("extractor.log.1");
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(&log_path, &backup);
    }
    line["ts"] = json!(now_epoch_secs());
    line["host"] = json!(host_sub);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let _ = writeln!(f, "{line}");
    }
}

fn latest_host_status(root: &Path, host: HostKind) -> Value {
    let dir = extractor_dir_for_host(root, host);
    let log_path = dir.join(EXTRACTOR_LOG_FILE_NAME);
    if crate::catalog::is_reparse_point(&dir) || crate::catalog::is_reparse_point(&log_path) {
        return json!("unknown");
    }
    let Ok(bytes) = crate::windows::read_safe_file(&dir, &log_path) else {
        return json!("unknown");
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return json!("unknown");
    };
    let Some(last_line) = text.lines().rev().find(|l| !l.trim().is_empty()) else {
        return json!("unknown");
    };
    let Ok(val) = serde_json::from_str::<Value>(last_line) else {
        return json!("unknown");
    };
    json!({
        "ts": val.get("ts"),
        "stage": val.get("stage"),
        "outcome": val.get("outcome"),
        "status": val.get("status"),
    })
}

pub fn run_check(ping: bool) -> Result<()> {
    let root = ensure_root_initialized().map_err(|err| {
        if err.code == "ROOT_CONFLICT" {
            CuenibError::root_conflict(format!(
                "{}. If this directory only contains a config.json you just created, move it out as a backup, run `cuenib extractor check` to initialize v2 storage, then move config.json back.",
                err.message
            ))
        } else {
            err
        }
    })?;

    let status = load_config_status(&root);
    let hosts = json!({
        "agy": latest_host_status(&root, HostKind::Agy),
        "dsh": latest_host_status(&root, HostKind::Dsh),
    });

    match status {
        ConfigStatus::Disabled => {
            let out = json!({
                "status": "disabled",
                "hosts": hosts,
            });
            println!("{out}");
            Ok(())
        }
        ConfigStatus::Invalid(reason) => {
            let out = json!({
                "status": "invalid",
                "error": reason,
                "hosts": hosts,
            });
            println!("{out}");
            Err(CuenibError::invalid_input(reason))
        }
        ConfigStatus::Ready(cfg) => {
            let mut out = json!({
                "status": "ready",
                "provider": cfg.provider.as_str(),
                "modelName": cfg.model_name,
                "endpoint": cfg.endpoint_summary,
                "targetFingerprint": &cfg.target_fingerprint[..16],
                "intervalTurns": cfg.interval_turns,
                "allowForget": cfg.allow_forget,
                "logConversations": cfg.log_conversations,
                "apiKeySource": if cfg.api_key_env.is_some() { "env" } else { "inline" },
                "warnings": cfg.warnings,
                "hosts": hosts,
            });
            if ping {
                let res = client::ping(&cfg)?;
                out["ping"] = json!({
                    "ok": true,
                    "status": res.status,
                    "elapsedMs": res.elapsed_ms,
                });
            }
            println!("{out}");
            Ok(())
        }
    }
}

pub fn run_extract(args: &[String]) -> Result<()> {
    pipeline::run_extract_cli(args)
}
