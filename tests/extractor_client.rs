use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::thread;
use std::time::Duration;

fn cuenib_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cuenib"))
}

fn temp_home(label: &str) -> (PathBuf, PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::temp_dir()
        .join("cuenib-tests")
        .join(format!("ext-client-{label}-{}-{nanos}", std::process::id()));
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    (base, home)
}

fn run_cli(home: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(cuenib_exe());
    cmd.args(args)
        .env("USERPROFILE", home)
        .env("HOME", home)
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("run cuenib")
}

struct RecordedRequest {
    path: String,
    auth: Option<String>,
    body: Value,
}

fn read_http_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = Some(pos + 4);
            break;
        }
    }
    let header_end = header_end?;
    let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = header_str.lines();
    let request_line = lines.next()?;
    let path = request_line.split_whitespace().nth(1)?.to_string();
    let mut content_length = 0usize;
    let mut auth = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            if kl == "content-length" {
                content_length = v.trim().parse().unwrap_or(0);
            } else if kl == "authorization" {
                auth = Some(v.trim().to_string());
            }
        }
    }
    while buf.len() < header_end + content_length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body_bytes = &buf[header_end..buf.len().min(header_end + content_length)];
    let body = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);
    Some(RecordedRequest { path, auth, body })
}

fn spawn_mock_server(
    status: u16,
    extra_headers: &'static str,
    response_body: Vec<u8>,
) -> (
    String,
    Arc<AtomicUsize>,
    thread::JoinHandle<Vec<RecordedRequest>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let count_clone = Arc::clone(&count);
    let _ = listener.set_nonblocking(true);
    let handle = thread::spawn(move || {
        let mut recorded = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    count_clone.fetch_add(1, Ordering::SeqCst);
                    if let Some(req) = read_http_request(&mut stream) {
                        recorded.push(req);
                    }
                    let resp = format!(
                        "HTTP/1.1 {status} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n",
                        response_body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(&response_body);
                    let _ = stream.flush();
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        recorded
    });
    (format!("http://{addr}"), count, handle)
}

fn write_config(home: &Path, cfg: &Value) {
    let root = home.join(".cuenib");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("config.json"),
        serde_json::to_vec_pretty(cfg).unwrap(),
    )
    .unwrap();
}

#[test]
fn config_only_root_conflicts_and_check_initializes_then_accepts_config() {
    let (base, home) = temp_home("root-conflict");
    write_config(&home, &json!({ "extractor": { "enabled": false } }));

    let out = run_cli(&home, &["extractor", "check"], &[]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("ROOT_CONFLICT"), "stderr={stderr}");

    // Move config aside, initialize via check, then put config back.
    let cfg_path = home.join(".cuenib").join("config.json");
    let backup = base.join("config.json.bak");
    std::fs::rename(&cfg_path, &backup).unwrap();

    let init_out = run_cli(&home, &["extractor", "check"], &[]);
    assert!(
        init_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&init_out.stderr)
    );
    let init_json: Value = serde_json::from_slice(&init_out.stdout).unwrap();
    assert_eq!(init_json["status"], "disabled");
    assert_eq!(init_json["hosts"]["agy"], "unknown");
    assert_eq!(init_json["hosts"]["dsh"], "unknown");

    std::fs::rename(&backup, &cfg_path).unwrap();
    let ok_out = run_cli(&home, &["extractor", "check"], &[]);
    assert!(ok_out.status.success());
    let ok_json: Value = serde_json::from_slice(&ok_out.stdout).unwrap();
    assert_eq!(ok_json["status"], "disabled");

    // Hard-linked config.json must be rejected.
    let outside = base.join("outside.json");
    std::fs::write(&outside, r#"{"extractor":{"enabled":false}}"#).unwrap();
    std::fs::remove_file(&cfg_path).unwrap();
    std::fs::hard_link(&outside, &cfg_path).unwrap();
    let hl_out = run_cli(&home, &["extractor", "check"], &[]);
    assert!(!hl_out.status.success());
    let hl_json: Value = serde_json::from_slice(&hl_out.stdout).unwrap();
    assert_eq!(hl_json["status"], "invalid");

    // Invalid root marker must return ROOT_CONFLICT.
    std::fs::remove_file(&cfg_path).unwrap();
    std::fs::write(home.join(".cuenib").join("cuenib.root.json"), "{bad").unwrap();
    let bad_marker = run_cli(&home, &["extractor", "check"], &[]);
    assert!(!bad_marker.status.success());
    assert!(String::from_utf8_lossy(&bad_marker.stderr).contains("ROOT_CONFLICT"));

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn url_normalization_and_validation_rules() {
    use cuenib::extractor::ProviderKind;
    use cuenib::extractor::client::validate_and_normalize_url;

    assert_eq!(
        validate_and_normalize_url(ProviderKind::Deepseek, None)
            .unwrap()
            .0,
        "https://api.deepseek.com/chat/completions"
    );
    assert_eq!(
        validate_and_normalize_url(ProviderKind::Deepseek, Some("https://api.deepseek.com/"))
            .unwrap()
            .0,
        "https://api.deepseek.com/chat/completions"
    );
    assert_eq!(
        validate_and_normalize_url(
            ProviderKind::Deepseek,
            Some("https://api.deepseek.com/chat/completions/")
        )
        .unwrap()
        .0,
        "https://api.deepseek.com/chat/completions"
    );
    assert_eq!(
        validate_and_normalize_url(ProviderKind::OpenAiChat, Some("https://example.com"))
            .unwrap()
            .0,
        "https://example.com/v1/chat/completions"
    );
    assert_eq!(
        validate_and_normalize_url(
            ProviderKind::OpenAiChat,
            Some("https://example.com/api/v3/")
        )
        .unwrap()
        .0,
        "https://example.com/api/v3/chat/completions"
    );
    assert_eq!(
        validate_and_normalize_url(ProviderKind::OpenAiResponses, Some("http://127.0.0.1:8080"))
            .unwrap()
            .0,
        "http://127.0.0.1:8080/v1/responses"
    );
    assert_eq!(
        validate_and_normalize_url(
            ProviderKind::OpenAiResponses,
            Some("http://[::1]:8080/custom/")
        )
        .unwrap()
        .0,
        "http://[::1]:8080/custom/responses"
    );
    assert!(validate_and_normalize_url(ProviderKind::OpenAiChat, None).is_err());

    for bad in [
        "http://example.com/v1",
        "http://127.0.0.2:8080/v1",
        "http://localhost.evil.com/v1",
        "http://127.0.0.1.evil.com/v1",
        "https://user:pass@example.com/v1",
        "https://example.com/v1?key=1",
        "https://example.com/v1#frag",
        "ftp://example.com/v1",
    ] {
        assert!(
            validate_and_normalize_url(ProviderKind::OpenAiChat, Some(bad)).is_err(),
            "expected error for {bad}"
        );
    }
}

#[test]
fn redirect_is_rejected_without_second_request() {
    let (base, home) = temp_home("redirect");
    let _ = run_cli(&home, &["extractor", "check"], &[]);
    let (url, count, handle) = spawn_mock_server(
        302,
        "Location: http://127.0.0.1:1/never\r\n",
        b"{}".to_vec(),
    );
    write_config(
        &home,
        &json!({
            "extractor": {
                "enabled": true,
                "provider": "openai-chat",
                "modelName": "test-model",
                "apiKey": "fake-secret-redirect",
                "url": url
            }
        }),
    );

    let out = run_cli(&home, &["extractor", "check", "--ping"], &[]);
    assert!(!out.status.success());
    let _ = handle.join().unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!combined.contains("fake-secret-redirect"));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn deepseek_chat_responses_requests_and_parsing_and_no_secret_leak() {
    // 1. DeepSeek with reasoningEffort=none sends thinking.disabled and ignores reasoning_content.
    let (base, home) = temp_home("ds-ping");
    let _ = run_cli(&home, &["extractor", "check"], &[]);
    let (url, _cnt, srv) = spawn_mock_server(
        200,
        "",
        serde_json::to_vec(&json!({
            "choices": [{
                "finish_reason": "stop",
                "message": { "reasoning_content": "secret thought", "content": "ok" }
            }]
        }))
        .unwrap(),
    );
    write_config(
        &home,
        &json!({
            "extractor": {
                "enabled": true,
                "provider": "deepseek",
                "modelName": "deepseek-chat",
                "apiKey": "env:TEST_EXT_KEY",
                "url": url,
                "reasoningEffort": "none"
            }
        }),
    );
    let out = run_cli(
        &home,
        &["extractor", "check", "--ping"],
        &[("TEST_EXT_KEY", "sk-fake-secret-value-1234567890")],
    );
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let reqs = srv.join().unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].path, "/chat/completions");
    assert_eq!(
        reqs[0].auth.as_deref(),
        Some("Bearer sk-fake-secret-value-1234567890")
    );
    assert_eq!(reqs[0].body["thinking"], json!({ "type": "disabled" }));
    assert!(reqs[0].body.get("reasoning_effort").is_none());
    assert!(reqs[0].body.get("temperature").is_none());
    assert!(reqs[0].body.get("presence_penalty").is_none());
    assert!(reqs[0].body.get("frequency_penalty").is_none());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("sk-fake-secret-value-1234567890"));
    let _ = std::fs::remove_dir_all(&base);

    // 2. OpenAI Responses with non-deepseek reasoningEffort emits warning and parses output[].content[].
    let (base2, home2) = temp_home("resp-ping");
    let _ = run_cli(&home2, &["extractor", "check"], &[]);
    let (url2, _cnt2, srv2) = spawn_mock_server(
        200,
        "",
        serde_json::to_vec(&json!({
            "status": "completed",
            "output": [{
                "content": [{ "type": "output_text", "text": "ok" }]
            }]
        }))
        .unwrap(),
    );
    write_config(
        &home2,
        &json!({
            "extractor": {
                "enabled": true,
                "provider": "openai-responses",
                "modelName": "gpt-test",
                "apiKey": "fake-responses-secret",
                "url": url2,
                "reasoningEffort": "high"
            }
        }),
    );
    let out2 = run_cli(&home2, &["extractor", "check", "--ping"], &[]);
    assert!(
        out2.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out2.stdout),
        String::from_utf8_lossy(&out2.stderr)
    );
    let json2: Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert_eq!(json2["warnings"].as_array().unwrap().len(), 1);
    let reqs2 = srv2.join().unwrap();
    assert_eq!(reqs2[0].path, "/v1/responses");
    assert_eq!(reqs2[0].body["stream"], json!(false));
    assert!(reqs2[0].body.get("instructions").is_some());
    assert!(reqs2[0].body.get("input").is_some());
    let _ = std::fs::remove_dir_all(&base2);
}

#[test]
fn response_parsing_handles_errors_truncation_blank_and_oversize() {
    use cuenib::extractor::ProviderKind;
    use cuenib::extractor::client::{ClientErrorKind, parse_response_text};

    // OpenAI Chat text block array
    let chat_blocks = br#"{"choices":[{"finish_reason":"stop","message":{"content":[{"type":"text","text":"hi "},{"type":"text","text":"ok"}]}}]}"#;
    assert_eq!(
        parse_response_text(ProviderKind::OpenAiChat, 200, chat_blocks).unwrap(),
        "hi ok"
    );

    // length -> Transient
    let trunc = br#"{"choices":[{"finish_reason":"length","message":{"content":"partial"}}]}"#;
    assert_eq!(
        parse_response_text(ProviderKind::Deepseek, 200, trunc)
            .unwrap_err()
            .kind,
        ClientErrorKind::Transient
    );

    // reasoning only -> Transient
    let reasoning_only =
        br#"{"choices":[{"finish_reason":"stop","message":{"reasoning_content":"only"}}]}"#;
    assert_eq!(
        parse_response_text(ProviderKind::Deepseek, 200, reasoning_only)
            .unwrap_err()
            .kind,
        ClientErrorKind::Transient
    );

    // Responses incomplete -> Transient
    let inc = br#"{"status":"incomplete","output_text":"half"}"#;
    assert_eq!(
        parse_response_text(ProviderKind::OpenAiResponses, 200, inc)
            .unwrap_err()
            .kind,
        ClientErrorKind::Transient
    );

    // Responses top-level output_text
    let top = br#"{"status":"completed","output_text":"done"}"#;
    assert_eq!(
        parse_response_text(ProviderKind::OpenAiResponses, 200, top).unwrap(),
        "done"
    );

    // Invalid JSON -> Transient
    assert_eq!(
        parse_response_text(ProviderKind::OpenAiChat, 200, b"{not json")
            .unwrap_err()
            .kind,
        ClientErrorKind::Transient
    );

    // 401 -> AuthError, 500 -> Transient, oversize (>1 MiB) -> Transient
    let (base, home) = temp_home("http-errs");
    let _ = run_cli(&home, &["extractor", "check"], &[]);
    for (status, body, needle) in [
        (401, b"server-secret-echo".to_vec(), "HTTP 401"),
        (500, b"server-internal-trace".to_vec(), "HTTP 500"),
        (200, vec![b'a'; 1024 * 1024 + 64], "1 MiB"),
    ] {
        let (url, _cnt, srv) = spawn_mock_server(status, "", body);
        write_config(
            &home,
            &json!({
                "extractor": {
                    "enabled": true,
                    "provider": "openai-chat",
                    "modelName": "m",
                    "apiKey": "fake-key",
                    "url": url
                }
            }),
        );
        let out = run_cli(&home, &["extractor", "check", "--ping"], &[]);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(needle), "expected {needle} in {stderr}");
        assert!(!stderr.contains("server-secret-echo"));
        assert!(!stderr.contains("server-internal-trace"));
        let _ = srv.join();
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn check_without_ping_never_connects_and_validates_interval_and_env() {
    let (base, home) = temp_home("no-net");
    let _ = run_cli(&home, &["extractor", "check"], &[]);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let _ = listener.set_nonblocking(true);

    write_config(
        &home,
        &json!({
            "extractor": {
                "enabled": true,
                "provider": "deepseek",
                "modelName": "deepseek-chat",
                "apiKey": "env:MISSING_CUENIB_KEY",
                "url": format!("http://{addr}")
            }
        }),
    );
    let missing_env = run_cli(&home, &["extractor", "check"], &[]);
    assert!(!missing_env.status.success());

    write_config(
        &home,
        &json!({
            "extractor": {
                "enabled": true,
                "provider": "deepseek",
                "modelName": "deepseek-chat",
                "apiKey": "fake-key",
                "url": format!("http://{addr}"),
                "intervalTurns": 65
            }
        }),
    );
    let bad_interval = run_cli(&home, &["extractor", "check"], &[]);
    assert!(!bad_interval.status.success());

    write_config(
        &home,
        &json!({
            "extractor": {
                "enabled": true,
                "provider": "deepseek",
                "modelName": "deepseek-chat",
                "apiKey": "fake-key",
                "url": format!("http://{addr}"),
                "intervalTurns": 5
            }
        }),
    );
    let ok = run_cli(&home, &["extractor", "check"], &[]);
    assert!(ok.status.success());
    let ok_json: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(ok_json["allowForget"], true);
    assert!(
        listener.accept().is_err(),
        "check without --ping must not connect"
    );

    write_config(
        &home,
        &json!({
            "extractor": {
                "enabled": true,
                "provider": "deepseek",
                "modelName": "deepseek-chat",
                "apiKey": "fake-key",
                "url": format!("http://{addr}"),
                "intervalTurns": 5,
                "allowForget": false
            }
        }),
    );
    let ok_no_forget = run_cli(&home, &["extractor", "check"], &[]);
    assert!(ok_no_forget.status.success());
    let no_forget_json: Value = serde_json::from_slice(&ok_no_forget.stdout).unwrap();
    assert_eq!(no_forget_json["allowForget"], false);

    let _ = std::fs::remove_dir_all(&base);
}
