use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

fn cuenib_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cuenib"))
}

struct TempEnv {
    base: PathBuf,
    home: PathBuf,
    ws: PathBuf,
    transcript: PathBuf,
}

impl TempEnv {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "cuenib-agy-refactor-{label}-{}",
            cuenib::host::random_hex(6).unwrap()
        ));
        let home = base.join("home");
        let ws = base.join("ws");
        let transcript = base.join("transcript.jsonl");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws).unwrap();
        Self {
            base,
            home,
            ws,
            transcript,
        }
    }

    fn root(&self) -> PathBuf {
        self.home.join(".cuenib")
    }

    fn init_root(&self) {
        let root = self.root();
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("cuenib.root.json"),
            r#"{"format":"cuenib","version":2}"#,
        )
        .unwrap();
    }

    fn write_config(&self, url: &str, interval_turns: u32, allow_forget: bool) {
        let root = self.root();
        let cfg = json!({
            "extractor": {
                "enabled": true,
                "provider": "openai-chat",
                "modelName": "test-model",
                "apiKey": "test-secret-key",
                "url": url,
                "intervalTurns": interval_turns,
                "allowForget": allow_forget
            }
        });
        fs::write(root.join("config.json"), cfg.to_string()).unwrap();
    }

    fn append_line(&self, value: &Value) {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.transcript)
            .unwrap();
        writeln!(f, "{value}").unwrap();
        f.flush().unwrap();
    }

    fn run_hook(&self, payload: &Value, idle_ms: Option<u64>) -> Value {
        self.run_hook_with_timeout(payload, idle_ms, None)
    }

    fn run_hook_with_timeout(
        &self,
        payload: &Value,
        idle_ms: Option<u64>,
        timeout: Option<u64>,
    ) -> Value {
        let mut cmd = Command::new(cuenib_exe());
        if let Some(ms) = timeout {
            cmd.env("CUENIB_AGY_SETTLE_TIMEOUT_MS", ms.to_string());
        }
        cmd.arg("hook")
            .env("USERPROFILE", &self.home)
            .env("HOME", &self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(ms) = idle_ms {
            cmd.env("CUENIB_EXTRACTOR_IDLE_MS", ms.to_string());
        }
        let mut child = cmd.spawn().unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "hook failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

impl Drop for TempEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn spawn_mock_server(
    responses: Vec<String>,
) -> (String, Arc<Mutex<Vec<String>>>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://127.0.0.1:{}", addr.port());
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let rec_clone = Arc::clone(&recorded);
    let handle = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut idx = 0usize;
        while Instant::now() < deadline && idx < responses.len() {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut content_len = 0usize;
                    let mut header_end = None;
                    loop {
                        match stream.read(&mut tmp) {
                            Ok(0) => break,
                            Ok(n) => {
                                buf.extend_from_slice(&tmp[..n]);
                                if header_end.is_none()
                                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                                {
                                    header_end = Some(pos + 4);
                                    let hdr = String::from_utf8_lossy(&buf[..pos]);
                                    for line in hdr.lines() {
                                        if let Some(rest) = line
                                            .to_ascii_lowercase()
                                            .strip_prefix("content-length:")
                                        {
                                            content_len = rest.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                                if let Some(he) = header_end
                                    && buf.len() >= he + content_len
                                {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let body = if let Some(he) = header_end {
                        String::from_utf8_lossy(&buf[he..]).to_string()
                    } else {
                        String::new()
                    };
                    rec_clone.lock().unwrap().push(body);
                    let content = &responses[idx];
                    idx += 1;
                    let reply_json = json!({
                        "choices": [{
                            "finish_reason": "stop",
                            "message": { "content": content }
                        }]
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply_json.len(),
                        reply_json
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    });
    (url, recorded, handle)
}

fn wait_for_requests(
    recorded: &Arc<Mutex<Vec<String>>>,
    min_count: usize,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if recorded.lock().unwrap().len() >= min_count {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

#[test]
fn agy_collects_failure_fix_verify_via_post_tool_use_and_flushes_immediately() {
    let env = TempEnv::new("ffv");
    env.init_root();
    let step1_resp = json!({
        "currentGoal": "fix pnpm build",
        "completed": ["reproduced error, patched script, verified build"],
        "keyDecisions": ["use pnpm run build"],
        "pitfallsAndFixes": ["npm failed; pnpm succeeded"],
        "unresolved": []
    })
    .to_string();
    let step2_resp = json!({ "actions": [] }).to_string();
    let (url, recorded, handle) = spawn_mock_server(vec![step1_resp, step2_resp]);
    env.write_config(&url, 5, true);

    env.append_line(&json!({
        "step_index": 0,
        "source": "USER_EXPLICIT",
        "type": "USER_INPUT",
        "content": "<USER_REQUEST>\nFix the failing build.\n</USER_REQUEST>"
    }));
    let out_pre = env.run_hook(
        &json!({
            "hookEventName": "PreInvocation",
            "conversationId": "agy-s1",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "invocationNum": 0,
            "lastUserInput": "Fix the failing build."
        }),
        Some(5000),
    );
    assert!(out_pre.is_object());

    env.append_line(&json!({
        "step_index": 1,
        "source": "MODEL",
        "type": "PLANNER_RESPONSE",
        "status": "DONE",
        "content": "Trying npm build first.",
        "tool_calls": [{ "id": "c1", "name": "run_command", "args": { "CommandLine": "npm run build" } }]
    }));
    env.append_line(&json!({
        "step_index": 2,
        "source": "MODEL",
        "type": "GENERIC",
        "content": "truncated..."
    }));
    env.run_hook(
        &json!({
            "hookEventName": "PostToolUse",
            "conversationId": "agy-s1",
            "stepIdx": 2,
            "toolCall": { "id": "c1", "name": "run_command", "args": { "CommandLine": "npm run build" } },
            "toolResult": "ERROR: npm ERR! missing script build",
            "isError": true
        }),
        Some(5000),
    );

    env.append_line(&json!({
        "step_index": 3,
        "source": "MODEL",
        "type": "PLANNER_RESPONSE",
        "status": "DONE",
        "content": "Switching to pnpm.",
        "tool_calls": [{ "id": "c2", "name": "run_command", "args": { "CommandLine": "pnpm run build" } }]
    }));
    env.append_line(&json!({
        "step_index": 4,
        "source": "MODEL",
        "type": "GENERIC",
        "content": "Build OK"
    }));
    env.run_hook(
        &json!({
            "hookEventName": "PostToolUse",
            "conversationId": "agy-s1",
            "stepIdx": 4,
            "toolCall": { "id": "c2", "name": "run_command", "args": { "CommandLine": "pnpm run build" } },
            "toolResult": "pnpm build succeeded in 1.2s",
            "isError": false
        }),
        Some(5000),
    );

    // NO_TOOL_CALL ends with a model response, following the last tool result.
    env.append_line(&json!({
        "step_index": 5,
        "source": "MODEL",
        "type": "PLANNER_RESPONSE",
        "status": "DONE",
        "content": "Build verified."
    }));
    let stop_out = env.run_hook(
        &json!({
            "hookEventName": "Stop",
            "conversationId": "agy-s1",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "terminationReason": "NO_TOOL_CALL"
        }),
        Some(5000),
    );
    assert_eq!(stop_out, json!({}));

    assert!(
        wait_for_requests(&recorded, 2, Duration::from_secs(6)),
        "expected substantive error-fix-verify turn to trigger immediately"
    );
    let reqs = recorded.lock().unwrap();
    assert!(reqs[0].contains("Build verified."));
    assert!(reqs[0].contains("Trying npm build first."));
    assert!(reqs[0].contains("missing script build"));
    assert!(reqs[0].contains("ERROR"));
    assert!(reqs[0].contains("pnpm build succeeded in 1.2s"));
    drop(reqs);
    let _ = handle.join();
}

#[test]
fn agy_short_qa_batches_until_idle_flush_and_excludes_privacy_and_subagents() {
    let env = TempEnv::new("idle");
    env.init_root();
    let step1_resp = json!({
        "currentGoal": "answer quick questions",
        "completed": ["answered"],
        "keyDecisions": [],
        "pitfallsAndFixes": [],
        "unresolved": []
    })
    .to_string();
    let step2_resp = json!({ "actions": [] }).to_string();
    let (url, recorded, handle) = spawn_mock_server(vec![step1_resp, step2_resp]);
    env.write_config(&url, 5, true);

    // Subagent payload must be completely ignored.
    env.run_hook(
        &json!({
            "hookEventName": "PreInvocation",
            "conversationId": "sub-1",
            "parentConversationId": "main-1",
            "transcriptPath": env.transcript.to_string_lossy(),
            "invocationNum": 0,
            "lastUserInput": "subagent work"
        }),
        Some(300),
    );
    env.run_hook(
        &json!({
            "hookEventName": "Stop",
            "conversationId": "sub-1",
            "parentConversationId": "main-1",
            "terminationReason": "NO_TOOL_CALL"
        }),
        Some(300),
    );

    // Suppressed privacy turn must never enqueue.
    env.append_line(&json!({
        "step_index": 0,
        "source": "USER_EXPLICIT",
        "type": "USER_INPUT",
        "content": "<USER_REQUEST>\n不要记住 SECRET_PRIVACY_TOKEN\n</USER_REQUEST>"
    }));
    env.run_hook(
        &json!({
            "hookEventName": "PreInvocation",
            "conversationId": "agy-qa",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "invocationNum": 0,
            "lastUserInput": "不要记住 SECRET_PRIVACY_TOKEN"
        }),
        Some(600),
    );
    env.run_hook(
        &json!({
            "hookEventName": "Stop",
            "conversationId": "agy-qa",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "terminationReason": "NO_TOOL_CALL"
        }),
        Some(600),
    );

    // Normal short Q&A turn waits for idle timeout (600ms) then flushes.
    env.append_line(&json!({
        "step_index": 1,
        "source": "USER_EXPLICIT",
        "type": "USER_INPUT",
        "content": "<USER_REQUEST>\nWhat is 1+1?\n</USER_REQUEST>"
    }));
    env.run_hook(
        &json!({
            "hookEventName": "PreInvocation",
            "conversationId": "agy-qa",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "invocationNum": 0,
            "lastUserInput": "What is 1+1?"
        }),
        Some(600),
    );
    env.append_line(&json!({
        "step_index": 2,
        "source": "MODEL",
        "type": "PLANNER_RESPONSE",
        "status": "DONE",
        "content": "It is 2."
    }));
    env.run_hook(
        &json!({
            "hookEventName": "Stop",
            "conversationId": "agy-qa",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "terminationReason": "NO_TOOL_CALL"
        }),
        Some(600),
    );

    // Should NOT have fired immediately at 100ms.
    thread::sleep(Duration::from_millis(120));
    assert_eq!(recorded.lock().unwrap().len(), 0);

    // Should flush after idle 600ms.
    assert!(
        wait_for_requests(&recorded, 2, Duration::from_secs(5)),
        "expected idle tail flush after 600ms"
    );
    let reqs = recorded.lock().unwrap();
    assert!(reqs[0].contains("What is 1+1?"));
    assert!(!reqs[0].contains("SECRET_PRIVACY_TOKEN"));
    assert!(!reqs[0].contains("subagent work"));
    drop(reqs);
    let _ = handle.join();
}

#[test]
fn agy_fork_excludes_copied_prefix_and_partial_tail_does_not_skip_ahead() {
    let env = TempEnv::new("fork");
    env.init_root();
    let step1_resp = json!({
        "currentGoal": "forked task",
        "completed": [],
        "keyDecisions": [],
        "pitfallsAndFixes": [],
        "unresolved": []
    })
    .to_string();
    let step2_resp = json!({ "actions": [] }).to_string();
    let (url, recorded, handle) = spawn_mock_server(vec![step1_resp, step2_resp]);
    env.write_config(&url, 1, true);

    // Simulate /fork copied prefix + new real user input + partial trailing line.
    env.append_line(&json!({
        "step_index": 0,
        "source": "USER_EXPLICIT",
        "type": "USER_INPUT",
        "content": "<USER_REQUEST>\nOLD_COPIED_HISTORY\n</USER_REQUEST>"
    }));
    env.append_line(&json!({
        "step_index": 1,
        "source": "USER_EXPLICIT",
        "type": "USER_INPUT",
        "content": "<USER_REQUEST>\nNEW_FORKED_INPUT\n</USER_REQUEST>"
    }));
    env.run_hook(
        &json!({
            "hookEventName": "PreInvocation",
            "conversationId": "agy-fork-2",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "invocationNum": 0,
            "lastUserInput": "NEW_FORKED_INPUT"
        }),
        Some(100),
    );
    env.append_line(&json!({
        "step_index": 2,
        "source": "MODEL",
        "type": "PLANNER_RESPONSE",
        "status": "DONE",
        "content": "Fork reply complete."
    }));
    // Append an incomplete JSONL tail without trailing newline.
    let mut f = OpenOptions::new()
        .append(true)
        .open(&env.transcript)
        .unwrap();
    write!(
        f,
        "{{\"step_index\":3,\"type\":\"PLANNER_RESPONSE\",\"content\":\"PARTIAL"
    )
    .unwrap();
    f.flush().unwrap();

    env.run_hook_with_timeout(
        &json!({
            "hookEventName": "Stop",
            "conversationId": "agy-fork-2",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "terminationReason": "NO_TOOL_CALL"
        }),
        Some(100),
        Some(0),
    );

    let log = env.root().join("runtime/agy/extractor/extractor.log");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !fs::read_to_string(&log)
        .unwrap_or_default()
        .contains("collector_deferred")
    {
        assert!(
            Instant::now() < deadline,
            "worker did not defer incomplete turn"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert!(recorded.lock().unwrap().is_empty());
    writeln!(f, "_RECOVERED\",\"source\":\"MODEL\",\"status\":\"DONE\"}}").unwrap();
    f.flush().unwrap();
    let retry = Command::new(cuenib_exe())
        .args([
            "extract",
            "--host",
            "agy",
            "--session",
            "agy-fork-2",
            "--flush",
        ])
        .env("USERPROFILE", &env.home)
        .env("HOME", &env.home)
        .output()
        .unwrap();
    assert!(retry.status.success());
    assert!(wait_for_requests(&recorded, 2, Duration::from_secs(5)));
    let reqs = recorded.lock().unwrap();
    assert!(reqs[0].contains("NEW_FORKED_INPUT"));
    assert!(reqs[0].contains("Fork reply complete."));
    assert!(!reqs[0].contains("OLD_COPIED_HISTORY"));
    assert!(reqs[0].contains("PARTIAL_RECOVERED"));
    drop(reqs);
    let _ = handle.join();
}

#[test]
fn agy_disabled_post_tool_use_is_noop() {
    let env = TempEnv::new("disabled");
    env.init_root();
    let out = env.run_hook(
        &json!({
            "hookEventName": "PostToolUse",
            "conversationId": "dis-1",
            "toolCall": { "id": "c1", "name": "run_command", "args": { "CommandLine": "echo hi" } },
            "toolResult": "hi"
        }),
        None,
    );
    assert_eq!(out, json!({}));
    assert!(
        !env.root()
            .join("runtime")
            .join("agy")
            .join("extractor")
            .exists()
    );
}

#[test]
fn agy_delayed_final_reply_is_recovered_by_worker() {
    let env = TempEnv::new("delayed-reply");
    env.init_root();
    let s1 = json!({
        "currentGoal": "delayed reply",
        "completed": ["done"],
        "keyDecisions": [],
        "pitfallsAndFixes": [],
        "unresolved": []
    })
    .to_string();
    let s2 = json!({ "actions": [] }).to_string();
    let (url, recorded, handle) = spawn_mock_server(vec![s1, s2]);
    env.write_config(&url, 1, true);

    env.append_line(&json!({
        "step_index": 0,
        "source": "USER_EXPLICIT",
        "type": "USER_INPUT",
        "content": "<USER_REQUEST>\nAnswer slowly\n</USER_REQUEST>"
    }));
    env.run_hook(
        &json!({
            "hookEventName": "PreInvocation",
            "conversationId": "agy-delay-1",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "invocationNum": 0,
            "lastUserInput": "Answer slowly"
        }),
        Some(100),
    );

    // Stop fires BEFORE the final PLANNER_RESPONSE line is flushed!
    let t0 = Instant::now();
    let stop_out = env.run_hook(
        &json!({
            "hookEventName": "Stop",
            "conversationId": "agy-delay-1",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "terminationReason": "NO_TOOL_CALL"
        }),
        Some(100),
    );
    assert_eq!(stop_out, json!({}));
    assert!(
        t0.elapsed() < Duration::from_secs(1),
        "Stop must not block waiting for flush"
    );

    // Simulate 150ms delayed flush of the final assistant reply.
    let tr_clone = env.transcript.clone();
    let writer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        let mut f = OpenOptions::new().append(true).open(&tr_clone).unwrap();
        writeln!(
            f,
            "{}",
            json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "content": "DELAYED_FINAL_REPLY_OK"
            })
        )
        .unwrap();
        f.flush().unwrap();
    });

    assert!(wait_for_requests(&recorded, 2, Duration::from_secs(5)));
    let reqs = recorded.lock().unwrap();
    assert!(
        reqs[0].contains("DELAYED_FINAL_REPLY_OK"),
        "worker must recover delayed final reply; got: {}",
        reqs[0]
    );
    drop(reqs);
    let _ = writer.join();
    let _ = handle.join();
}

#[test]
fn agy_partial_tail_completed_later_is_recovered() {
    let env = TempEnv::new("partial-recover");
    env.init_root();
    let s1 = json!({
        "currentGoal": "partial line recovery",
        "completed": ["done"],
        "keyDecisions": [],
        "pitfallsAndFixes": [],
        "unresolved": []
    })
    .to_string();
    let s2 = json!({ "actions": [] }).to_string();
    let (url, recorded, handle) = spawn_mock_server(vec![s1, s2]);
    env.write_config(&url, 1, true);

    env.append_line(&json!({
        "step_index": 0,
        "source": "USER_EXPLICIT",
        "type": "USER_INPUT",
        "content": "<USER_REQUEST>\nHalf line test\n</USER_REQUEST>"
    }));
    env.run_hook(
        &json!({
            "hookEventName": "PreInvocation",
            "conversationId": "agy-partial-1",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "invocationNum": 0,
            "lastUserInput": "Half line test"
        }),
        Some(100),
    );

    // Write only the first half of the JSONL line without trailing newline.
    let full_line = json!({
        "step_index": 1,
        "source": "MODEL",
        "type": "PLANNER_RESPONSE",
        "status": "DONE",
        "content": "PARTIAL_RECOVERED_REPLY"
    })
    .to_string();
    let split_at = full_line.len() / 2;
    {
        let mut f = OpenOptions::new()
            .append(true)
            .open(&env.transcript)
            .unwrap();
        f.write_all(&full_line.as_bytes()[..split_at]).unwrap();
        f.flush().unwrap();
    }

    env.run_hook(
        &json!({
            "hookEventName": "Stop",
            "conversationId": "agy-partial-1",
            "workspacePaths": [env.ws.to_string_lossy()],
            "transcriptPath": env.transcript.to_string_lossy(),
            "terminationReason": "NO_TOOL_CALL"
        }),
        Some(100),
    );

    let tr_clone = env.transcript.clone();
    let tail = full_line[split_at..].to_string();
    let writer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(2500));
        let mut f = OpenOptions::new().append(true).open(&tr_clone).unwrap();
        writeln!(f, "{tail}").unwrap();
        f.flush().unwrap();
    });

    assert!(wait_for_requests(&recorded, 2, Duration::from_secs(5)));
    let reqs = recorded.lock().unwrap();
    assert!(
        reqs[0].contains("PARTIAL_RECOVERED_REPLY"),
        "worker must recover completed partial tail; got: {}",
        reqs[0]
    );
    drop(reqs);
    let _ = writer.join();
    let _ = handle.join();
}
