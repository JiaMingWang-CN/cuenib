use cuenib::contracts::{Context, Forget, Note, Scope, Write as MemoryWrite};
use cuenib::extractor::queue::{
    EnqueueResult, enqueue_turn_locked, load_pending_records, load_queue_state,
};
use cuenib::extractor::turn::{
    CollectedTurn, ExplicitWriteRef, TURN_SCHEMA_VERSION, TurnEndStatus, TurnEvent,
    clean_turn_for_model, has_substantive_event, read_agy_turn_events, split_cleaned_turn_segments,
    stable_turn_id,
};
use cuenib::host::sha256_hex;
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

fn cuenib_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cuenib"))
}

struct TempHome {
    base: PathBuf,
    home: PathBuf,
}

impl TempHome {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "cuenib-e2e-refactor-{label}-{}",
            cuenib::host::random_hex(6).unwrap()
        ));
        let home = base.join("home");
        fs::create_dir_all(&home).unwrap();
        let root = home.join(".cuenib");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("cuenib.root.json"),
            r#"{"format":"cuenib","version":2}"#,
        )
        .unwrap();
        Self { base, home }
    }

    fn root(&self) -> PathBuf {
        self.home.join(".cuenib")
    }

    fn write_config(&self, url: &str, interval_turns: u32, allow_forget: bool) {
        let cfg = json!({
            "extractor": {
                "enabled": true,
                "provider": "openai-chat",
                "modelName": "test-model",
                "apiKey": "sk-test-secret-value-123456",
                "url": url,
                "intervalTurns": interval_turns,
                "allowForget": allow_forget
            }
        });
        fs::write(self.root().join("config.json"), cfg.to_string()).unwrap();
    }

    fn run_dsh_extract(&self, payload: &Value, flush: bool, idle_ms: u64) -> std::process::Output {
        let mut cmd = Command::new(cuenib_exe());
        cmd.args([
            "extract",
            "--host",
            "dsh",
            "--idle-ms",
            &idle_ms.to_string(),
        ]);
        if flush {
            cmd.arg("--flush");
        }
        let mut child = cmd
            .env("USERPROFILE", &self.home)
            .env("HOME", &self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn spawn_scripted_server(
    replies: Vec<(u16, String)>,
) -> (String, Arc<Mutex<Vec<String>>>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let url = format!("http://127.0.0.1:{port}");
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let rec = Arc::clone(&recorded);
    let handle = thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(12);
        let mut idx = 0usize;
        while std::time::Instant::now() < deadline && idx < replies.len() {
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
                    rec.lock().unwrap().push(body);
                    let (status, content) = &replies[idx];
                    idx += 1;
                    let reply_body = if *status == 200 {
                        json!({
                            "choices": [{
                                "finish_reason": "stop",
                                "message": { "content": content }
                            }]
                        })
                        .to_string()
                    } else {
                        content.clone()
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply_body.len(),
                        reply_body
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

fn target_fp(url: &str) -> String {
    let endpoint = format!("{}/v1/chat/completions", url.trim_end_matches('/'));
    sha256_hex(format!("openai-chat\0test-model\0{endpoint}").as_bytes())
}

fn make_gen(root: &Path, host: &str, session_id: &str) -> String {
    let dir = root.join("runtime").join(host).join("extractor");
    fs::create_dir_all(&dir).unwrap();
    let gen_id = "0123456789abcdef0123456789abcdef".to_string();
    let hash = sha256_hex(session_id.as_bytes())[..32].to_string();
    fs::write(dir.join(format!("{hash}.generation")), &gen_id).unwrap();
    gen_id
}

fn make_turn(
    session_id: &str,
    project: Option<String>,
    anchor: &str,
    gen_id: &str,
    fp: &str,
    events: Vec<TurnEvent>,
) -> CollectedTurn {
    CollectedTurn {
        v: TURN_SCHEMA_VERSION,
        host: "dsh".to_string(),
        session_id: session_id.to_string(),
        project,
        history_version: "hv1".to_string(),
        turn_id: stable_turn_id("dsh", session_id, "hv1", anchor),
        input_anchor: anchor.to_string(),
        end_status: TurnEndStatus::Completed,
        generation: gen_id.to_string(),
        target_fingerprint: fp.to_string(),
        explicit_writes: Vec::new(),
        events,
        agy_deferred: None,
    }
}

#[test]
fn duplicate_delivery_three_times_consumes_once() {
    let home = TempHome::new("dedup");
    let s1 = json!({
        "currentGoal": "save rule",
        "completed": ["done"],
        "keyDecisions": ["use pnpm"],
        "pitfallsAndFixes": [],
        "unresolved": []
    })
    .to_string();
    let s2 = json!({
        "actions": [{
            "op": "create",
            "scope": "global",
            "name": "pkg-manager",
            "description": "Use pnpm",
            "body": "- Prefer pnpm over npm."
        }]
    })
    .to_string();
    let (url, recorded, handle) = spawn_scripted_server(vec![(200, s1), (200, s2)]);
    home.write_config(&url, 1, true);
    let gen_id = make_gen(&home.root(), "dsh", "sess-dedup");
    let fp = target_fp(&url);
    let turn = make_turn(
        "sess-dedup",
        None,
        "u1:0",
        &gen_id,
        &fp,
        vec![
            TurnEvent::User {
                text: "Use pnpm globally.".to_string(),
            },
            TurnEvent::Assistant {
                text: "Understood, using pnpm.".to_string(),
            },
        ],
    );
    let payload = json!({ "turn": turn, "flush": true });
    for _ in 0..3 {
        let out = home.run_dsh_extract(&payload, true, 50);
        assert!(
            out.status.success(),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let log = fs::read_to_string(
        home.root()
            .join("runtime")
            .join("dsh")
            .join("extractor")
            .join("extractor.log"),
    )
    .unwrap_or_default();
    assert_eq!(recorded.lock().unwrap().len(), 2, "log={log}");
    assert!(home.root().join("global").join("pkg-manager.md").exists());
    let _ = handle.join();
}

#[test]
fn allow_forget_true_soft_deletes_and_allow_forget_false_skips() {
    // 1. allowForget = true (default): soft delete to .trash
    let home_allow = TempHome::new("forget-allow");
    let md_path = home_allow.root().join("global").join("old-rule.md");
    fs::create_dir_all(md_path.parent().unwrap()).unwrap();
    fs::write(
        &md_path,
        "---\nname: \"old-rule\"\ndescription: \"Old npm rule\"\n---\n\n- Use npm.\n",
    )
    .unwrap();

    let s1 = json!({
        "currentGoal": "replace old-rule",
        "completed": ["obsoleted"],
        "keyDecisions": ["stop using npm"],
        "pitfallsAndFixes": [],
        "unresolved": []
    })
    .to_string();
    let s2 = json!({
        "actions": [{
            "op": "forget",
            "scope": "global",
            "id": "old-rule",
            "reason": "superseded by pnpm"
        }]
    })
    .to_string();
    let (url, _, handle) = spawn_scripted_server(vec![(200, s1.clone()), (200, s2.clone())]);
    home_allow.write_config(&url, 1, true);
    let gen_id = make_gen(&home_allow.root(), "dsh", "sess-f1");
    let fp = target_fp(&url);
    let turn = make_turn(
        "sess-f1",
        None,
        "u1:0",
        &gen_id,
        &fp,
        vec![TurnEvent::User {
            text: "old-rule is obsolete, drop it.".to_string(),
        }],
    );
    let out = home_allow.run_dsh_extract(&json!({ "turn": turn, "flush": true }), true, 50);
    assert!(out.status.success());
    assert!(!md_path.exists());
    let trash_dir = home_allow.root().join("global").join(".trash");
    assert!(trash_dir.exists());
    let trashed_count = fs::read_dir(&trash_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
        .count();
    assert_eq!(trashed_count, 1);
    let _ = handle.join();

    // 2. allowForget = false: skip forget and keep file intact while creating other notes.
    let home_deny = TempHome::new("forget-deny");
    let md_path2 = home_deny.root().join("global").join("old-rule.md");
    fs::create_dir_all(md_path2.parent().unwrap()).unwrap();
    fs::write(
        &md_path2,
        "---\nname: \"old-rule\"\ndescription: \"Old npm rule\"\n---\n\n- Use npm.\n",
    )
    .unwrap();
    let s2_mixed = json!({
        "actions": [
            { "op": "forget", "scope": "global", "id": "old-rule", "reason": "obsolete" },
            { "op": "create", "scope": "global", "name": "new-rule", "description": "Use pnpm", "body": "- Use pnpm." }
        ]
    })
    .to_string();
    let (url2, _, handle2) = spawn_scripted_server(vec![(200, s1), (200, s2_mixed)]);
    home_deny.write_config(&url2, 1, false);
    let gen2 = make_gen(&home_deny.root(), "dsh", "sess-f2");
    let fp2 = target_fp(&url2);
    let turn2 = make_turn(
        "sess-f2",
        None,
        "u1:0",
        &gen2,
        &fp2,
        vec![TurnEvent::User {
            text: "old-rule is obsolete, use new-rule.".to_string(),
        }],
    );
    let out2 = home_deny.run_dsh_extract(&json!({ "turn": turn2, "flush": true }), true, 50);
    assert!(out2.status.success());
    assert!(
        md_path2.exists(),
        "old-rule must remain when allowForget=false"
    );
    assert!(
        home_deny.root().join("global").join("new-rule.md").exists(),
        "sibling create must still commit"
    );
    let log = fs::read_to_string(
        home_deny
            .root()
            .join("runtime")
            .join("dsh")
            .join("extractor")
            .join("extractor.log"),
    )
    .unwrap();
    assert!(log.contains("forget_unauthorized"));
    let _ = handle2.join();
}

#[test]
fn step2_failure_reuses_step1_checkpoint_on_retry() {
    let home = TempHome::new("checkpoint");
    let s1 = json!({
        "currentGoal": "keep summary",
        "completed": ["step1 ok"],
        "keyDecisions": ["reuse checkpoint"],
        "pitfallsAndFixes": [],
        "unresolved": []
    })
    .to_string();
    let s2_ok = json!({
        "actions": [{
            "op": "create",
            "scope": "global",
            "name": "checkpoint-ok",
            "description": "Created on retry",
            "body": "- Step 1 was reused."
        }]
    })
    .to_string();

    // Single server: 1) Step 1 ok, 2) Step 2 fails 500, 3) retry Step 2 ok.
    let (url, rec, h) = spawn_scripted_server(vec![
        (200, s1),
        (500, r#"{"error":"boom"}"#.to_string()),
        (200, s2_ok),
    ]);
    home.write_config(&url, 1, true);
    let gen_id = make_gen(&home.root(), "dsh", "sess-cp");
    let fp = target_fp(&url);
    let turn = make_turn(
        "sess-cp",
        None,
        "u1:0",
        &gen_id,
        &fp,
        vec![TurnEvent::User {
            text: "remember checkpoint rule".to_string(),
        }],
    );
    let out1 = home.run_dsh_extract(&json!({ "turn": turn, "flush": true }), true, 50);
    assert!(out1.status.success());
    assert_eq!(rec.lock().unwrap().len(), 2);

    // Clear cooldown in state file so immediate retry resumes Step 2 using Step 1 checkpoint.
    let hash = sha256_hex("sess-cp".as_bytes())[..32].to_string();
    let state_path = home
        .root()
        .join("runtime")
        .join("dsh")
        .join("extractor")
        .join(format!("{hash}.state.json"));
    let mut state_val: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert!(
        state_val.get("checkpoint").is_some(),
        "step1 checkpoint must be persisted"
    );
    state_val["cooldownUntilEpochSecs"] = Value::Null;
    fs::write(&state_path, serde_json::to_vec(&state_val).unwrap()).unwrap();

    let out2 = Command::new(cuenib_exe())
        .args([
            "extract",
            "--host",
            "dsh",
            "--session",
            "sess-cp",
            "--flush",
            "--idle-ms",
            "50",
        ])
        .env("USERPROFILE", &home.home)
        .env("HOME", &home.home)
        .output()
        .unwrap();
    assert!(
        out2.status.success(),
        "retry failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        rec.lock().unwrap().len(),
        3,
        "retry must reuse Step 1 checkpoint and only call Step 2 once"
    );
    assert!(home.root().join("global").join("checkpoint-ok.md").exists());
    let _ = h.join();
}

#[test]
fn rolling_summary_resolves_reference_and_project_switch_isolates() {
    let home = TempHome::new("rolling");
    let ws_a = home.base.join("ws-a");
    let ws_b = home.base.join("ws-b");
    fs::create_dir_all(&ws_a).unwrap();
    fs::create_dir_all(&ws_b).unwrap();

    let s1_a1 = json!({
        "currentGoal": "choose test runner",
        "completed": ["listed options"],
        "keyDecisions": ["option 1: jest, option 2: vitest"],
        "pitfallsAndFixes": [],
        "unresolved": ["waiting user choice"]
    })
    .to_string();
    let s2_noop = json!({ "actions": [] }).to_string();
    let s1_a2 = json!({
        "currentGoal": "use vitest",
        "completed": ["selected option 2 (vitest)"],
        "keyDecisions": ["use vitest"],
        "pitfallsAndFixes": [],
        "unresolved": []
    })
    .to_string();
    let s2_a2 = json!({
        "actions": [{
            "op": "create",
            "scope": "project",
            "name": "test-runner",
            "description": "Use vitest",
            "body": "- Selected option 2: vitest."
        }]
    })
    .to_string();
    let s1_b1 = json!({
        "currentGoal": "project b task",
        "completed": [],
        "keyDecisions": [],
        "pitfallsAndFixes": [],
        "unresolved": []
    })
    .to_string();

    let (url, recorded, handle) = spawn_scripted_server(vec![
        (200, s1_a1),
        (200, s2_noop.clone()),
        (200, s1_a2),
        (200, s2_a2),
        (200, s1_b1),
        (200, s2_noop),
    ]);
    home.write_config(&url, 1, true);
    let gen_id = make_gen(&home.root(), "dsh", "sess-roll");
    let fp = target_fp(&url);

    let t1 = make_turn(
        "sess-roll",
        Some(ws_a.to_string_lossy().to_string()),
        "u1:0",
        &gen_id,
        &fp,
        vec![TurnEvent::User {
            text: "Should we use option 1 jest or option 2 vitest?".to_string(),
        }],
    );
    assert!(
        home.run_dsh_extract(&json!({ "turn": t1, "flush": true }), true, 50)
            .status
            .success()
    );

    let t2 = make_turn(
        "sess-roll",
        Some(ws_a.to_string_lossy().to_string()),
        "u2:1",
        &gen_id,
        &fp,
        vec![TurnEvent::User {
            text: "Pick the second one.".to_string(),
        }],
    );
    assert!(
        home.run_dsh_extract(&json!({ "turn": t2, "flush": true }), true, 50)
            .status
            .success()
    );

    let t3 = make_turn(
        "sess-roll",
        Some(ws_b.to_string_lossy().to_string()),
        "u3:2",
        &gen_id,
        &fp,
        vec![TurnEvent::User {
            text: "Fresh start in project B.".to_string(),
        }],
    );
    assert!(
        home.run_dsh_extract(&json!({ "turn": t3, "flush": true }), true, 50)
            .status
            .success()
    );

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 6);
    assert!(
        reqs[2].contains("option 2: vitest"),
        "batch 2 Step 1 must include previous summary from project A"
    );
    assert!(
        reqs[4].contains("PREVIOUS_SUMMARY:\\nnull"),
        "project B Step 1 must not inherit project A summary; got: {}",
        reqs[4]
    );
    let _ = handle.join();
}

#[test]
fn cross_session_conflict_rereads_and_retries_step2() {
    let home = TempHome::new("conflict");
    let md_path = home.root().join("global").join("shared-rule.md");
    fs::create_dir_all(md_path.parent().unwrap()).unwrap();
    fs::write(
        &md_path,
        "---\nname: \"shared-rule\"\ndescription: \"Shared rule\"\n---\n\n- Initial line.\n",
    )
    .unwrap();

    let s1 = json!({
        "currentGoal": "update shared-rule",
        "completed": [],
        "keyDecisions": ["add second line"],
        "pitfallsAndFixes": [],
        "unresolved": []
    })
    .to_string();
    let s2_first = json!({
        "actions": [{
            "op": "update",
            "scope": "global",
            "id": "shared-rule",
            "name": "shared-rule",
            "description": "Shared rule",
            "body": "- Initial line.\n- Extractor line 1."
        }]
    })
    .to_string();
    let s2_retry = json!({
        "actions": [{
            "op": "update",
            "scope": "global",
            "id": "shared-rule",
            "name": "shared-rule",
            "description": "Shared rule",
            "body": "- Concurrent edit line.\n- Extractor merged."
        }]
    })
    .to_string();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let url = format!("http://127.0.0.1:{port}");
    let md_clone = md_path.clone();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let rec = Arc::clone(&recorded);
    let replies = [s1, s2_first, s2_retry];

    let handle = thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(12);
        let mut idx = 0usize;
        while std::time::Instant::now() < deadline && idx < replies.len() {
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
                    rec.lock().unwrap().push(body);
                    // Simulate a concurrent edit from another session before returning Step 2 #1.
                    if idx == 1 {
                        fs::write(
                            &md_clone,
                            "---\nname: \"shared-rule\"\ndescription: \"Shared rule\"\n---\n\n- Concurrent edit line.\n",
                        )
                        .unwrap();
                    }
                    let content = &replies[idx];
                    idx += 1;
                    let reply_body = json!({
                        "choices": [{
                            "finish_reason": "stop",
                            "message": { "content": content }
                        }]
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply_body.len(),
                        reply_body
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

    home.write_config(&url, 1, true);
    let gen_id = make_gen(&home.root(), "dsh", "sess-conflict");
    let fp = target_fp(&url);
    let turn = make_turn(
        "sess-conflict",
        None,
        "u1:0",
        &gen_id,
        &fp,
        vec![TurnEvent::User {
            text: "Update shared-rule.".to_string(),
        }],
    );
    let out = home.run_dsh_extract(&json!({ "turn": turn, "flush": true }), true, 50);
    assert!(out.status.success());

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 3, "must retry Step 2 after CONFLICT");
    assert!(
        reqs[2].contains("Concurrent edit line."),
        "retried Step 2 must see latest disk body"
    );
    let final_md = fs::read_to_string(&md_path).unwrap();
    assert!(final_md.contains("Extractor merged."));
    let _ = handle.join();
}

#[test]
fn noise_folding_and_event_segmentation_preserve_error_context_and_redact_secrets() {
    let long_read = "line\n".repeat(200);
    let long_ok_log = (0..100)
        .map(|i| format!("log line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let turn = CollectedTurn {
        v: TURN_SCHEMA_VERSION,
        host: "agy".to_string(),
        session_id: "s-fold".to_string(),
        project: None,
        history_version: "h1".to_string(),
        turn_id: "t-fold".to_string(),
        input_anchor: "0:0".to_string(),
        end_status: TurnEndStatus::Completed,
        generation: "g1".to_string(),
        target_fingerprint: "fp1".to_string(),
        explicit_writes: vec![ExplicitWriteRef {
            scope: Scope::Global,
            id: "manual-note".to_string(),
            revision: "abcdef1234567890".to_string(),
        }],
        events: vec![
            TurnEvent::User {
                text: "Check with Bearer supersecretvalue999".to_string(),
            },
            TurnEvent::ToolCall {
                call_id: Some("r1".to_string()),
                parent_call_id: None,
                name: "read_file".to_string(),
                arguments: json!({ "Path": "src/main.rs", "StartLine": 1, "EndLine": 200 }),
            },
            TurnEvent::ToolResult {
                call_id: Some("r1".to_string()),
                name: Some("read_file".to_string()),
                content: long_read,
                is_error: false,
                truncated: false,
                unknown_link: false,
            },
            TurnEvent::ToolCall {
                call_id: Some("c1".to_string()),
                parent_call_id: None,
                name: "run_command".to_string(),
                arguments: json!({ "CommandLine": "cargo test" }),
            },
            TurnEvent::ToolResult {
                call_id: Some("c1".to_string()),
                name: Some("run_command".to_string()),
                content: long_ok_log,
                is_error: false,
                truncated: false,
                unknown_link: false,
            },
            TurnEvent::ToolCall {
                call_id: Some("c2".to_string()),
                parent_call_id: None,
                name: "run_command".to_string(),
                arguments: json!({ "CommandLine": "cargo check" }),
            },
            TurnEvent::ToolResult {
                call_id: Some("c2".to_string()),
                name: Some("run_command".to_string()),
                content: "info line\nerror[E0425]: cannot find value `foo`\n  --> src/lib.rs:12:5"
                    .to_string(),
                is_error: true,
                truncated: false,
                unknown_link: false,
            },
            TurnEvent::ToolCall {
                call_id: Some("e1".to_string()),
                parent_call_id: None,
                name: "edit_file".to_string(),
                arguments: json!({ "Path": "src/lib.rs", "Target": "foo", "Replacement": "bar" }),
            },
            TurnEvent::ToolResult {
                call_id: Some("e1".to_string()),
                name: Some("edit_file".to_string()),
                content: "ok".to_string(),
                is_error: false,
                truncated: false,
                unknown_link: false,
            },
        ],
        agy_deferred: None,
    };

    assert!(has_substantive_event(&turn));
    let cleaned = clean_turn_for_model(&turn, None);
    assert!(cleaned.contains("[EXPLICIT_WRITES: global:manual-note@abcdef123456]"));
    assert!(cleaned.contains("[REDACTED]"));
    assert!(!cleaned.contains("supersecretvalue999"));
    assert!(cleaned.contains("[read folded:"));
    assert!(cleaned.contains("[output folded:"));
    assert!(cleaned.contains("error[E0425]"));
    assert!(cleaned.contains("src/lib.rs:12:5"));

    let segs = split_cleaned_turn_segments(&turn, 300, None);
    assert!(segs.len() > 1);
    for seg in &segs {
        assert!(seg.contains("id=t-fold"));
    }
}

#[test]
fn forget_purges_stale_queue_and_summary() {
    let home = TempHome::new("forget-purge");
    let prev_user = std::env::var_os("USERPROFILE");
    let prev_home = std::env::var_os("HOME");
    unsafe {
        std::env::set_var("USERPROFILE", &home.home);
        std::env::set_var("HOME", &home.home);
    }

    let root = home.root();
    let gen_id = make_gen(&root, "agy", "s-purge");
    let turn = make_turn(
        "s-purge",
        None,
        "a1",
        &gen_id,
        "fp",
        vec![TurnEvent::User {
            text: "remember forgotten secret".to_string(),
        }],
    );
    {
        let res = enqueue_turn_locked(&root, &turn).unwrap();
        assert!(matches!(res, EnqueueResult::Enqueued { seq: 1 }));
    }

    let ctx = Context {
        session: "s-purge".to_string(),
        project: None,
    };
    let created = cuenib::store::write(
        &ctx,
        MemoryWrite {
            scope: Scope::Global,
            id: "to-forget".to_string(),
            expect_absent: true,
            base: None,
            note: Note {
                name: "to-forget".to_string(),
                description: "desc".to_string(),
                body: "body".to_string(),
            },
        },
    )
    .unwrap();

    cuenib::store::forget(
        &ctx,
        Forget {
            scope: Scope::Global,
            id: "to-forget".to_string(),
            base: created.revision,
            reason: "user asked".to_string(),
            permanent: false,
            trash: false,
        },
    )
    .unwrap();

    let (_, pending) = load_pending_records(&root, "s-purge").unwrap();
    assert!(
        pending.is_empty(),
        "stale queued turn must be purged on explicit forget"
    );
    let st = load_queue_state(&root, "s-purge");
    assert!(st.summary.is_none());

    if let Some(v) = prev_user {
        unsafe { std::env::set_var("USERPROFILE", v) };
    }
    if let Some(v) = prev_home {
        unsafe { std::env::set_var("HOME", v) };
    }
}

#[test]
fn agy_parallel_unlinked_generic_marks_unknown_link() {
    let home = TempHome::new("unknown-link");
    let tr = home.base.join("tr.jsonl");
    let lines = [
        json!({"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"<USER_REQUEST>\nrun two\n</USER_REQUEST>"}),
        json!({"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"id":"c1","name":"tool_a","args":{}},{"id":"c2","name":"tool_b","args":{}}]}),
        json!({"step_index":2,"source":"MODEL","type":"GENERIC","content":"ambiguous output"}),
    ];
    let body = lines
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&tr, body).unwrap();
    let anchor = cuenib::extractor::turn::find_agy_user_input_anchor(&tr, Some("run two"), 0)
        .unwrap()
        .unwrap();
    let out = read_agy_turn_events(&tr, &anchor.file_instance, 0, "run two", &[]).unwrap();
    let tr_ev = out
        .events
        .iter()
        .find_map(|ev| match ev {
            TurnEvent::ToolResult { unknown_link, .. } => Some(*unknown_link),
            _ => None,
        })
        .unwrap();
    assert!(
        tr_ev,
        "unlinked GENERIC with multiple open tool calls must set unknown_link"
    );
}

#[test]
fn turn_event_serde_requires_camel_case_and_rejects_unknown_fields() {
    let ok_json = json!({
        "kind": "tool_result",
        "callId": "c1",
        "name": "run_command",
        "content": "boom",
        "isError": true,
        "truncated": false,
        "unknownLink": true
    });
    let parsed: TurnEvent = serde_json::from_value(ok_json).unwrap();
    assert_eq!(
        parsed,
        TurnEvent::ToolResult {
            call_id: Some("c1".to_string()),
            name: Some("run_command".to_string()),
            content: "boom".to_string(),
            is_error: true,
            truncated: false,
            unknown_link: true,
        }
    );

    // Old snake_case field must fail loudly rather than silently defaulting is_error to false.
    let bad_json = json!({
        "kind": "tool_result",
        "content": "boom",
        "is_error": true
    });
    assert!(serde_json::from_value::<TurnEvent>(bad_json).is_err());
}

#[test]
fn corrupt_state_or_generation_never_deletes_unprocessed_queue() {
    let home = TempHome::new("corrupt-queue");
    let (url, _, _) = spawn_scripted_server(vec![]);
    home.write_config(&url, 1, true);
    let root = home.root();
    let sid = "sess-corrupt-q";
    let hash = sha256_hex(sid.as_bytes())[..32].to_string();
    let ext_dir = root.join("runtime").join("dsh").join("extractor");
    let qdir = ext_dir.join("queue").join(&hash);
    fs::create_dir_all(&qdir).unwrap();

    let gen_id = "0123456789abcdef0123456789abcdef".to_string();
    let gen_path = ext_dir.join(format!("{hash}.generation"));
    fs::write(&gen_path, &gen_id).unwrap();

    let turn = make_turn(
        sid,
        None,
        "u1:0",
        &gen_id,
        &target_fp(&url),
        vec![TurnEvent::User {
            text: "important queued turn".to_string(),
        }],
    );
    let qfile = qdir.join("00000000000000000001-important.json");
    fs::write(&qfile, serde_json::to_vec(&turn).unwrap()).unwrap();

    // Case A: invalid JSON state file.
    let state_path = ext_dir.join(format!("{hash}.state.json"));
    fs::write(&state_path, "{broken json").unwrap();
    let out_a = Command::new(cuenib_exe())
        .args([
            "extract",
            "--host",
            "dsh",
            "--session",
            sid,
            "--flush",
            "--idle-ms",
            "50",
        ])
        .env("USERPROFILE", &home.home)
        .env("HOME", &home.home)
        .output()
        .unwrap();
    assert!(out_a.status.success());
    assert!(
        qfile.exists(),
        "invalid state JSON must never delete queued turn"
    );

    // Case B: impossible sequence invariant (lastConsumedSeq > lastEnqueuedSeq).
    fs::write(
        &state_path,
        json!({
            "version": 2,
            "generation": gen_id,
            "targetFingerprint": target_fp(&url),
            "lastEnqueuedSeq": 1,
            "lastConsumedSeq": 99
        })
        .to_string(),
    )
    .unwrap();
    let out_b = Command::new(cuenib_exe())
        .args([
            "extract",
            "--host",
            "dsh",
            "--session",
            sid,
            "--flush",
            "--idle-ms",
            "50",
        ])
        .env("USERPROFILE", &home.home)
        .env("HOME", &home.home)
        .output()
        .unwrap();
    assert!(out_b.status.success());
    assert!(
        qfile.exists(),
        "corrupt seq invariant must never delete queued turn"
    );

    // Case C: empty/corrupt generation file.
    fs::remove_file(&state_path).unwrap();
    for invalid in ["", "01234", "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"] {
        fs::write(&gen_path, invalid).unwrap();
        let out_c = Command::new(cuenib_exe())
            .args([
                "extract",
                "--host",
                "dsh",
                "--session",
                sid,
                "--flush",
                "--idle-ms",
                "50",
            ])
            .env("USERPROFILE", &home.home)
            .env("HOME", &home.home)
            .output()
            .unwrap();
        assert!(out_c.status.success());
        assert!(
            qfile.exists(),
            "corrupt generation file must never delete queued turn"
        );
    }
}
