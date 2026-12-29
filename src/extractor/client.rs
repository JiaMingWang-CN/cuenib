use crate::contracts::{CuenibError, Result};
use crate::extractor::{ProviderKind, ResolvedExtractorConfig};
use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::{Host, Url};

pub const HTTP_TIMEOUT_SECS: u64 = 60;
pub const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
const DEEPSEEK_DEFAULT_URL: &str = "https://api.deepseek.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientErrorKind {
    ConfigInvalid,
    AuthError,
    RedirectRejected,
    HttpError,
    Transient,
}

#[derive(Debug, Clone)]
pub struct ClientError {
    pub kind: ClientErrorKind,
    pub status: Option<u16>,
    pub message: &'static str,
}

impl ClientError {
    fn new(kind: ClientErrorKind, status: Option<u16>, message: &'static str) -> Self {
        Self {
            kind,
            status,
            message,
        }
    }

    pub fn kind_str(&self) -> &'static str {
        match self.kind {
            ClientErrorKind::ConfigInvalid => "config_invalid",
            ClientErrorKind::AuthError => "auth_error",
            ClientErrorKind::RedirectRejected => "redirect_rejected",
            ClientErrorKind::HttpError => "http_error",
            ClientErrorKind::Transient => "transient",
        }
    }

    pub fn to_cuenib_error(&self) -> CuenibError {
        let code = match self.kind {
            ClientErrorKind::ConfigInvalid => "INVALID_INPUT",
            _ => "IO_ERROR",
        };
        match self.status {
            Some(status) => CuenibError::new(code, format!("{} (HTTP {status})", self.message)),
            None => CuenibError::new(code, self.message),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelCallResult {
    pub status: u16,
    pub text: String,
    pub elapsed_ms: u64,
}

fn is_exact_loopback(host: Option<Host<&str>>) -> bool {
    match host {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip == Ipv4Addr::LOCALHOST,
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

pub fn validate_and_normalize_url(
    provider: ProviderKind,
    raw_url: Option<&str>,
) -> std::result::Result<(String, String), String> {
    let trimmed = raw_url.map(str::trim).filter(|s| !s.is_empty());
    let effective = match (provider, trimmed) {
        (ProviderKind::Deepseek, None) => DEEPSEEK_DEFAULT_URL,
        (_, Some(val)) => val,
        (ProviderKind::OpenAiChat | ProviderKind::OpenAiResponses, None) => {
            return Err("url is required for openai-chat and openai-responses".to_string());
        }
    };

    let parsed = Url::parse(effective).map_err(|_| "invalid extractor url".to_string())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("extractor url must not contain userinfo".to_string());
    }
    if parsed.query().is_some() {
        return Err("extractor url must not contain query parameters".to_string());
    }
    if parsed.fragment().is_some() {
        return Err("extractor url must not contain fragments".to_string());
    }

    match parsed.scheme() {
        "https" => {}
        "http" => {
            if !is_exact_loopback(parsed.host()) {
                return Err(
                    "http:// is only allowed for exact loopback hosts (localhost, 127.0.0.1, [::1])"
                        .to_string(),
                );
            }
        }
        _ => return Err("extractor url scheme must be https (or http for loopback)".to_string()),
    }

    if parsed.host().is_none() {
        return Err("extractor url must include a valid host".to_string());
    }

    let raw_path = parsed.path().trim_end_matches('/');
    let normalized_path = match provider {
        ProviderKind::Deepseek => {
            if raw_path.ends_with("/chat/completions") {
                raw_path.to_string()
            } else {
                format!("{raw_path}/chat/completions")
            }
        }
        ProviderKind::OpenAiChat => {
            if raw_path.ends_with("/chat/completions") {
                raw_path.to_string()
            } else if raw_path.is_empty() {
                "/v1/chat/completions".to_string()
            } else {
                format!("{raw_path}/chat/completions")
            }
        }
        ProviderKind::OpenAiResponses => {
            if raw_path.ends_with("/responses") {
                raw_path.to_string()
            } else if raw_path.is_empty() {
                "/v1/responses".to_string()
            } else {
                format!("{raw_path}/responses")
            }
        }
    };

    let mut normalized = parsed.clone();
    normalized.set_path(&normalized_path);
    let summary = format!(
        "{}://{}{}",
        normalized.scheme(),
        normalized.host_str().unwrap_or(""),
        normalized
            .port()
            .map(|p| format!(":{p}"))
            .unwrap_or_default()
    );
    Ok((normalized.to_string(), summary))
}

pub fn build_request_body(
    cfg: &ResolvedExtractorConfig,
    instructions: &str,
    user_input: &str,
) -> Value {
    match cfg.provider {
        ProviderKind::Deepseek => {
            let mut body = json!({
                "model": cfg.model_name,
                "messages": [
                    { "role": "system", "content": instructions },
                    { "role": "user", "content": user_input }
                ]
            });
            if let Some(effort) = cfg.reasoning_effort.as_deref() {
                if effort == "none" {
                    body["thinking"] = json!({ "type": "disabled" });
                } else if !effort.is_empty() {
                    body["reasoning_effort"] = json!(effort);
                }
            }
            body
        }
        ProviderKind::OpenAiChat => json!({
            "model": cfg.model_name,
            "messages": [
                { "role": "system", "content": instructions },
                { "role": "user", "content": user_input }
            ]
        }),
        ProviderKind::OpenAiResponses => json!({
            "model": cfg.model_name,
            "instructions": instructions,
            "input": user_input,
            "stream": false
        }),
    }
}

pub fn parse_response_text(
    provider: ProviderKind,
    status: u16,
    raw_bytes: &[u8],
) -> std::result::Result<String, ClientError> {
    let val: Value = serde_json::from_slice(raw_bytes).map_err(|_| {
        ClientError::new(
            ClientErrorKind::Transient,
            Some(status),
            "invalid JSON response from extractor endpoint",
        )
    })?;

    match provider {
        ProviderKind::Deepseek | ProviderKind::OpenAiChat => {
            let Some(choice) = val
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
            else {
                return Err(ClientError::new(
                    ClientErrorKind::Transient,
                    Some(status),
                    "missing choices[0] in chat response",
                ));
            };
            if choice.get("finish_reason").and_then(Value::as_str) == Some("length") {
                return Err(ClientError::new(
                    ClientErrorKind::Transient,
                    Some(status),
                    "chat response truncated (finish_reason=length)",
                ));
            }
            let content = choice.get("message").and_then(|m| m.get("content"));
            let extracted = match content {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(parts)) if provider == ProviderKind::OpenAiChat => {
                    let mut buf = String::new();
                    for part in parts {
                        if part.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(t) = part.get("text").and_then(Value::as_str)
                        {
                            buf.push_str(t);
                        }
                    }
                    buf
                }
                _ => String::new(),
            };
            if extracted.trim().is_empty() {
                return Err(ClientError::new(
                    ClientErrorKind::Transient,
                    Some(status),
                    "empty or whitespace-only chat content",
                ));
            }
            Ok(extracted)
        }
        ProviderKind::OpenAiResponses => {
            if val.get("status").and_then(Value::as_str) == Some("incomplete") {
                return Err(ClientError::new(
                    ClientErrorKind::Transient,
                    Some(status),
                    "responses API returned status=incomplete",
                ));
            }
            let mut buf = String::new();
            if let Some(outputs) = val.get("output").and_then(Value::as_array) {
                for item in outputs {
                    if let Some(contents) = item.get("content").and_then(Value::as_array) {
                        for c in contents {
                            if c.get("type").and_then(Value::as_str) == Some("output_text")
                                && let Some(t) = c.get("text").and_then(Value::as_str)
                            {
                                buf.push_str(t);
                            }
                        }
                    }
                }
            }
            if buf.trim().is_empty()
                && let Some(top) = val.get("output_text").and_then(Value::as_str)
            {
                buf = top.to_string();
            }
            if buf.trim().is_empty() {
                return Err(ClientError::new(
                    ClientErrorKind::Transient,
                    Some(status),
                    "empty or whitespace-only responses output_text",
                ));
            }
            Ok(buf)
        }
    }
}

fn build_agent(timeout: Duration) -> ureq::Agent {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(provider)
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build();
    ureq::Agent::new_with_config(config)
}

pub fn call_model(
    cfg: &ResolvedExtractorConfig,
    instructions: &str,
    user_input: &str,
) -> std::result::Result<ModelCallResult, ClientError> {
    call_model_with_timeout(
        cfg,
        instructions,
        user_input,
        Duration::from_secs(HTTP_TIMEOUT_SECS),
    )
}

pub fn call_model_with_timeout(
    cfg: &ResolvedExtractorConfig,
    instructions: &str,
    user_input: &str,
    timeout: Duration,
) -> std::result::Result<ModelCallResult, ClientError> {
    let agent = build_agent(timeout);
    let body = build_request_body(cfg, instructions, user_input);
    let start = Instant::now();

    let mut resp = agent
        .post(&cfg.endpoint_url)
        .header("Authorization", format!("Bearer {}", cfg.api_key))
        .header("Content-Type", "application/json")
        .send_json(&body)
        .map_err(|err| match err {
            ureq::Error::Timeout(_) => ClientError::new(
                ClientErrorKind::Transient,
                None,
                "extractor HTTP request timed out",
            ),
            _ => ClientError::new(
                ClientErrorKind::Transient,
                None,
                "extractor HTTP request failed",
            ),
        })?;

    let status = resp.status().as_u16();
    if (300..400).contains(&status) {
        return Err(ClientError::new(
            ClientErrorKind::RedirectRejected,
            Some(status),
            "extractor endpoint redirect rejected",
        ));
    }

    let raw_bytes = resp
        .body_mut()
        .with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_to_vec()
        .map_err(|err| match err {
            ureq::Error::BodyExceedsLimit(_) => ClientError::new(
                ClientErrorKind::Transient,
                Some(status),
                "extractor response exceeded 1 MiB limit",
            ),
            ureq::Error::Timeout(_) => ClientError::new(
                ClientErrorKind::Transient,
                Some(status),
                "extractor response body read timed out",
            ),
            _ => ClientError::new(
                ClientErrorKind::Transient,
                Some(status),
                "failed to read extractor response body",
            ),
        })?;

    if status == 401 || status == 403 {
        return Err(ClientError::new(
            ClientErrorKind::AuthError,
            Some(status),
            "extractor authentication failed",
        ));
    }
    if status == 429 || (500..600).contains(&status) {
        return Err(ClientError::new(
            ClientErrorKind::Transient,
            Some(status),
            "extractor endpoint temporarily unavailable",
        ));
    }
    if !(200..300).contains(&status) {
        return Err(ClientError::new(
            ClientErrorKind::HttpError,
            Some(status),
            "extractor endpoint returned non-success status",
        ));
    }

    let text = parse_response_text(cfg.provider, status, &raw_bytes)?;
    let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(ModelCallResult {
        status,
        text,
        elapsed_ms,
    })
}

pub fn ping(cfg: &ResolvedExtractorConfig) -> Result<ModelCallResult> {
    call_model(
        cfg,
        "You are a connectivity check. Reply with the single word: ok",
        "ping",
    )
    .map_err(|e| e.to_cuenib_error())
}
