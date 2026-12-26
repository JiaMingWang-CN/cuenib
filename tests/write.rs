mod common;

use common::Fixture;
use cuenib::contracts::{Context, MemoryRef, Note, Scope, Write};
use cuenib::host::sha256_hex;
use cuenib::store::write_with_post_close_hook;
use cuenib::windows::{open_guarded_rw, recover_orphaned_tx};
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::path::Path;

fn make_write_note(name: &str, desc: &str, body: &str) -> Note {
    Note {
        name: name.to_string(),
        description: desc.to_string(),
        body: body.to_string(),
    }
}

#[test]
fn missing_write_intent_explains_both_options_without_writing() {
    let mut fx = Fixture::new("write-intent");
    let roots = [fx.workspace_dir.clone()];
    let mut args = json!({
        "scope": "global",
        "id": "runner",
        "note": {"name": "runner", "description": "测试", "body": "使用虚拟环境"}
    });
    let path = fx.root_dir().join("global/runner.md");
    let err = fx.call_bound("sess-i", &roots, "memory_write", args.clone());
    assert_eq!(err["code"], "PRECONDITION_REQUIRED", "{err}");
    assert!(!path.exists());
    let message = err["message"].as_str().unwrap();
    for hint in ["expectAbsent=true", "id=note.name", "memory_read", "base="] {
        assert!(message.contains(hint), "{message}");
    }

    args["expectAbsent"] = json!(true);
    let created = fx.call_bound("sess-i", &roots, "memory_write", args.clone());
    assert_eq!(created["status"], "created", "{created}");
    let original = fs::read(&path).unwrap();
    args.as_object_mut().unwrap().remove("expectAbsent");
    args["note"]["body"] = json!("禁止覆盖");
    let err = fx.call_bound("sess-i", &roots, "memory_write", args);
    assert_eq!(err["code"], "PRECONDITION_REQUIRED");
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn create_dedup_name_conflict_case_alias_and_sensitive_rejection() {
    let mut fx = Fixture::new("write-create");
    let ws = fx.workspace_dir.clone();

    // Create new entry
    let c1 = fx.call_bound(
        "sess-w",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "pkg-mgr",
            "expectAbsent": true,
            "note": {
                "name": "pkg-mgr",
                "description": "默认使用 pnpm",
                "body": "安装依赖请使用 pnpm install。"
            }
        }),
    );
    assert_ne!(c1["isError"], json!(true), "{c1}");
    assert_eq!(c1["status"], "created");
    assert!(c1["previousRevision"].is_null());
    let rev1 = c1["revision"].as_str().unwrap().to_string();
    let disk_path = fx.root_dir().join("global").join("pkg-mgr.md");
    assert_eq!(sha256_hex(&fs::read(&disk_path).unwrap()), rev1);

    // Case-insensitive alias conflict on create
    let alias = fx.call_bound(
        "sess-w",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "Pkg-Mgr",
            "expectAbsent": true,
            "note": {
                "name": "Pkg-Mgr",
                "description": "测试大小写冲突",
                "body": "不同内容。"
            }
        }),
    );
    assert_eq!(alias["isError"], json!(true));
    assert_eq!(alias["code"], "EXISTS");
    assert!(
        alias["message"].as_str().unwrap().contains(&rev1)
            && alias["message"].as_str().unwrap().contains("memory_read"),
        "expected self-correction hint with revision: {alias}"
    );

    // Exact same content returns unchanged (no duplicate write)
    let dup = fx.call_bound(
        "sess-w",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "pkg-mgr",
            "expectAbsent": true,
            "note": {
                "name": "pkg-mgr",
                "description": "默认使用 pnpm",
                "body": "安装依赖请使用 pnpm install。"
            }
        }),
    );
    assert_ne!(dup["isError"], json!(true), "{dup}");
    assert_eq!(dup["status"], "unchanged");
    assert_eq!(dup["id"], "pkg-mgr");
    assert!(dup["previousRevision"].is_null());
    assert_eq!(sha256_hex(&fs::read(&disk_path).unwrap()), rev1);

    // Normalized same name with different content returns NAME_CONFLICT
    let name_conf = fx.call_bound(
        "sess-w",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "pkg-mgr",
            "expectAbsent": true,
            "note": {
                "name": "pkg-mgr",
                "description": "不同摘要",
                "body": "完全不同的内容。"
            }
        }),
    );
    assert_eq!(name_conf["isError"], json!(true));
    assert_eq!(name_conf["code"], "NAME_CONFLICT");
    assert!(
        name_conf["message"].as_str().unwrap().contains(&rev1)
            && name_conf["message"]
                .as_str()
                .unwrap()
                .contains("different topic"),
        "expected self-correction hint for NAME_CONFLICT: {name_conf}"
    );

    // Sensitive content rejected and not written
    let secret = fx.call_bound(
        "sess-w",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "my-secret",
            "expectAbsent": true,
            "note": {
                "name": "my-secret",
                "description": "私钥",
                "body": "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----"
            }
        }),
    );
    assert_eq!(secret["isError"], json!(true));
    assert_eq!(secret["code"], "SENSITIVE_CONTENT");
    assert!(!fx.root_dir().join("global").join("my-secret.md").exists());
}

#[test]
fn update_requires_read_merges_manual_edit_and_rejects_stale_base() {
    let mut fx = Fixture::new("write-update");
    let ws = fx.workspace_dir.clone();

    // Initialize root first, then seed entry on disk
    let _ = fx.call_bound(
        "sess-u",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );
    let global_dir = fx.root_dir().join("global");
    fs::create_dir_all(&global_dir).unwrap();
    let note_path = global_dir.join("pkg-mgr.md");
    fs::write(
        &note_path,
        "---\nname: \"pkg-mgr\"\ndescription: \"使用 pnpm\"\n---\n\n使用 pnpm install。\n",
    )
    .unwrap();
    let seed_rev = sha256_hex(&fs::read(&note_path).unwrap());

    // Listing does NOT count as reading body -> PRECONDITION_REQUIRED
    let _ = fx.call_bound(
        "sess-u",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );
    let no_read = fx.call_bound(
        "sess-u",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "pkg-mgr",
            "base": seed_rev,
            "note": {
                "name": "pkg-mgr",
                "description": "使用 pnpm",
                "body": "未读覆盖测试。"
            }
        }),
    );
    assert_eq!(no_read["isError"], json!(true));
    assert_eq!(no_read["code"], "PRECONDITION_REQUIRED");
    assert!(
        no_read["message"]
            .as_str()
            .unwrap()
            .contains("memory_read(scope='global', id='pkg-mgr')"),
        "expected self-correction hint for PRECONDITION_REQUIRED: {no_read}"
    );

    // Read body to establish baseline
    let read1 = fx.call_bound(
        "sess-u",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": "pkg-mgr" }),
    );
    let rev1 = read1["revision"].as_str().unwrap().to_string();

    // Corrupt .meta.json must not bypass read/version checks
    fs::write(global_dir.join(".meta.json"), "{broken").unwrap();

    // Manual user edit adds `pnpm dlx`
    fs::write(
        &note_path,
        "---\nname: \"pkg-mgr\"\ndescription: \"使用 pnpm\"\n---\n\n使用 pnpm install 与 pnpm dlx。\n",
    )
    .unwrap();

    // Attempt to update using stale rev1 -> CONFLICT, user edit preserved
    let stale = fx.call_bound(
        "sess-u",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "pkg-mgr",
            "base": rev1,
            "note": {
                "name": "pkg-mgr",
                "description": "使用 pnpm",
                "body": "旧版本覆盖。"
            }
        }),
    );
    assert_eq!(stale["isError"], json!(true));
    assert_eq!(stale["code"], "CONFLICT");
    assert!(fs::read_to_string(&note_path).unwrap().contains("pnpm dlx"));

    // Re-read latest and merge `pnpm exec`
    let read2 = fx.call_bound(
        "sess-u",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": "pkg-mgr" }),
    );
    let base = read2["revision"].as_str().unwrap().to_string();
    let merged = fx.call_bound(
        "sess-u",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "pkg-mgr",
            "base": base,
            "note": {
                "name": "pkg-mgr",
                "description": "使用 pnpm install / dlx / exec",
                "body": "使用 pnpm install、pnpm dlx 和 pnpm exec。"
            }
        }),
    );
    assert_ne!(merged["isError"], json!(true), "{merged}");
    assert_eq!(merged["previousRevision"], json!(base));
    let new_rev = merged["revision"].as_str().unwrap().to_string();
    let raw_after = fs::read(&note_path).unwrap();
    assert_eq!(sha256_hex(&raw_after), new_rev);

    let read3 = fx.call_bound(
        "sess-u",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": "pkg-mgr" }),
    );
    let body = read3["body"].as_str().unwrap();
    assert!(body.contains("pnpm dlx") && body.contains("pnpm exec"));

    // Competing stale update using previous `base` fails with CONFLICT
    let compete = fx.call_bound(
        "sess-u",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "pkg-mgr",
            "base": base,
            "note": {
                "name": "pkg-mgr",
                "description": "竞争更新",
                "body": "不应覆盖。"
            }
        }),
    );
    assert_eq!(compete["isError"], json!(true));
    assert_eq!(compete["code"], "CONFLICT");
}

#[test]
fn windows_guarded_handle_blocks_concurrent_write_and_rename() {
    let fx = Fixture::new("win-guard");
    let dir = fx.base_dir.join("scope-guard");
    fs::create_dir_all(&dir).unwrap();
    let target = dir.join("note.md");
    fs::write(&target, b"original").unwrap();

    // Acquire FILE_SHARE_READ guarded handle
    let guarded = open_guarded_rw(&dir, &target).expect("open guarded rw");

    // External direct write must fail while handle is held
    let ext_write = OpenOptions::new().write(true).open(&target);
    assert!(
        ext_write.is_err(),
        "external write should be blocked by FILE_SHARE_READ"
    );

    // External temp-file rename replacement must fail while handle is held
    let temp = dir.join("external.tmp");
    fs::write(&temp, b"external-new").unwrap();
    let ext_rename = fs::rename(&temp, &target);
    assert!(
        ext_rename.is_err(),
        "external rename replace should be blocked by FILE_SHARE_READ"
    );

    drop(guarded);
    assert_eq!(fs::read(&target).unwrap(), b"original");
}

#[test]
fn hardlink_rejected_and_post_close_tamper_returns_verify_failed_without_rollback() {
    let mut fx = Fixture::new("win-hardlink-verify");
    let ws = fx.workspace_dir.clone();
    let _ = fx.call_bound(
        "sess-v",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );

    let global_dir = fx.root_dir().join("global");
    let orig = global_dir.join("hl-note.md");
    fs::write(
        &orig,
        "---\nname: \"hl-note\"\ndescription: \"测试\"\n---\n\n原始内容。\n",
    )
    .unwrap();
    let read_hl = fx.call_bound(
        "sess-v",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": "hl-note" }),
    );
    let hl_rev = read_hl["revision"].as_str().unwrap().to_string();

    // Create hard link -> nNumberOfLinks == 2 -> UNSAFE_REPLACE
    let link_path = fx.base_dir.join("hl-alias.md");
    fs::hard_link(&orig, &link_path).unwrap();
    let unsafe_res = fx.call_bound(
        "sess-v",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "hl-note",
            "base": hl_rev,
            "note": {
                "name": "hl-note",
                "description": "测试",
                "body": "不应写入hl-note。"
            }
        }),
    );
    assert_eq!(unsafe_res["isError"], json!(true));
    assert_eq!(unsafe_res["code"], "UNSAFE_REPLACE");
    fs::remove_file(&link_path).unwrap();

    // Post-close external modification -> VERIFY_FAILED, no rollback overwriting user content
    // Set isolated home env in-process temporarily for direct store helper test
    let old_user = std::env::var_os("USERPROFILE");
    let old_home = std::env::var_os("HOME");
    unsafe {
        std::env::set_var("USERPROFILE", &fx.home_dir);
        std::env::set_var("HOME", &fx.home_dir);
    }

    let ctx = Context {
        session: "sess-direct-verify".to_string(),
        project: None,
    };
    let rec = cuenib::catalog::read(
        &ctx,
        &MemoryRef {
            scope: Scope::Global,
            id: "hl-note".to_string(),
        },
    )
    .unwrap();
    let req = Write {
        scope: Scope::Global,
        id: "hl-note".to_string(),
        expect_absent: false,
        base: Some(rec.entry.revision),
        note: make_write_note("hl-note", "测试", "agent 新内容"),
    };
    let verify_err = write_with_post_close_hook(&ctx, req, |p: &Path| {
        fs::write(p, b"user-external-edit-after-close").unwrap();
    })
    .unwrap_err();
    assert_eq!(verify_err.code, "VERIFY_FAILED");
    assert_eq!(
        fs::read(&orig).unwrap(),
        b"user-external-edit-after-close",
        "must NOT roll back and overwrite external edit"
    );

    // Recover orphaned tx backup when target file is missing
    let orphan_target = global_dir.join("recovered.md");
    let bak = global_dir.join("recovered.md.tx-deadbeef.bak");
    fs::write(
        &bak,
        "---\nname: \"恢复\"\ndescription: \"备份\"\n---\n\n备份正文。\n",
    )
    .unwrap();
    recover_orphaned_tx(&global_dir).unwrap();
    assert!(orphan_target.is_file(), "backup should be restored");
    assert!(!bak.exists());

    unsafe {
        match old_user {
            Some(v) => std::env::set_var("USERPROFILE", v),
            None => std::env::remove_var("USERPROFILE"),
        }
        match old_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

#[test]
fn concurrent_agy_hook_checklist_and_mcp_read_write_preserve_state() {
    use std::sync::{Arc, Barrier};

    let mut fx = Fixture::new("agy-concurrent-state");
    let ws = fx.base_dir.join("ws-conc");
    fs::create_dir_all(&ws).unwrap();

    // Prime initial catalog delivery and create two memories (one for concurrent updates, one for another session)
    let _ = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "conc-main",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0,
        "initialNumSteps": 1
    }));
    let created = fx.call_bound(
        "conc-main",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "project",
            "id": "conc-note",
            "expectAbsent": true,
            "note": { "name": "conc-note", "description": "initial", "body": "v0" }
        }),
    );
    assert_eq!(created["status"], "created");
    let stale_rev = created["revision"].as_str().unwrap().to_string();

    let other_created = fx.call_bound(
        "conc-other",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "project",
            "id": "other-note",
            "expectAbsent": true,
            "note": { "name": "other-note", "description": "other", "body": "o0" }
        }),
    );
    assert_eq!(other_created["status"], "created");

    // Pre-issue binding for hook thread; MCP runs on main thread across Barrier sync points
    let hook_home = fx.home_dir.clone();
    let hook_cwd = fx.mcp_cwd.clone();
    let hook_ws = ws.clone();
    let rounds = 6usize;
    let barrier = Arc::new(Barrier::new(2));
    let hook_barrier = Arc::clone(&barrier);
    let hook_thread = std::thread::spawn(move || {
        for r in 0..rounds {
            hook_barrier.wait();
            let steps = json!([
                { "id": format!("t-{r}-a"), "title": format!("项A-{r}"), "status": "in_progress" },
                { "id": format!("t-{r}-b"), "title": format!("项B-{r}"), "status": "pending" }
            ]);
            let payload = json!({
                "hookEventName": "PostToolUse",
                "conversationId": "conc-main",
                "workspacePaths": [hook_ws.to_string_lossy()],
                "stepIdx": (10 + r * 2) as u64,
                "toolCall": {
                    "id": format!("hook-conc-{r}"),
                    "name": "update_steps",
                    "args": { "steps": steps }
                }
            });
            let mut child = std::process::Command::new(common::cuenib_exe())
                .arg("hook")
                .current_dir(&hook_cwd)
                .env("USERPROFILE", &hook_home)
                .env("HOME", &hook_home)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn hook");
            {
                use std::io::Write;
                let mut stdin = child.stdin.take().unwrap();
                stdin
                    .write_all(serde_json::to_string(&payload).unwrap().as_bytes())
                    .unwrap();
            }
            let out = child.wait_with_output().expect("wait hook");
            assert!(out.status.success(), "hook failed: {:?}", out.stderr);
            let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).expect("hook json");
            assert_eq!(parsed, json!({}));
        }
    });

    for r in 0..rounds {
        barrier.wait();
        let read = fx.call_bound(
            "conc-main",
            std::slice::from_ref(&ws),
            "memory_read",
            json!({ "scope": "project", "id": "conc-note" }),
        );
        let rev = read["revision"]
            .as_str()
            .expect("read must return revision")
            .to_string();
        let updated = fx.call_bound(
            "conc-main",
            std::slice::from_ref(&ws),
            "memory_write",
            json!({
                "scope": "project",
                "id": "conc-note",
                "base": rev,
                "note": {
                    "name": "conc-note",
                    "description": format!("round-{r}"),
                    "body": format!("v{}", r + 1)
                }
            }),
        );
        assert_ne!(
            updated["isError"],
            json!(true),
            "round {r} must not produce spurious conflict: {updated}"
        );
        assert_eq!(updated["status"], "updated");
    }
    hook_thread.join().expect("hook thread panicked");

    // True stale revision is still rejected with CONFLICT
    let stale = fx.call_bound(
        "conc-main",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "project",
            "id": "conc-note",
            "base": stale_rev,
            "note": { "name": "conc-note", "description": "stale", "body": "stale" }
        }),
    );
    assert_eq!(stale["isError"], json!(true));
    assert_eq!(stale["code"], "CONFLICT");

    // Verify session state retained deliveredDigest, lastRead, checklist fingerprint, and mutation cooldown
    let state_path = cuenib::host::session_state_path(&fx.root_dir(), "conc-main");
    let state: serde_json::Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert!(
        state["deliveredDigest"].is_string(),
        "deliveredDigest lost: {state}"
    );
    assert!(
        state["lastRead"].as_object().is_some_and(|m| !m.is_empty()),
        "lastRead lost: {state}"
    );
    assert!(
        state["task"]["checklistFingerprint"].is_string(),
        "checklist fingerprint lost: {state}"
    );
    assert_eq!(
        state["task"]["mutationCooldownPending"],
        json!(true),
        "mutation cooldown lost: {state}"
    );
}

#[test]
fn busy_scope_never_commits() {
    let mut fx = Fixture::new("busy-scope");
    let ws = fx.base_dir.join("ws");
    fs::create_dir_all(&ws).unwrap();

    let created = fx.call_bound(
        "sess-busy",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "lock-target",
            "expectAbsent": true,
            "note": { "name": "lock-target", "description": "orig", "body": "original body" }
        }),
    );
    assert_eq!(created["status"], "created", "{created}");
    let rev = created["revision"].as_str().unwrap().to_string();
    let note_path = fx.root_dir().join("global").join("lock-target.md");
    let before = fs::read(&note_path).unwrap();

    let update_args = json!({
        "scope": "global",
        "id": "lock-target",
        "base": rev,
        "note": { "name": "lock-target", "description": "new", "body": "new body" }
    });
    let hook_out = fx.pre_tool_use(
        "sess-busy",
        std::slice::from_ref(&ws),
        "memory_write",
        &update_args,
    );
    let mut bound_args = update_args.clone();
    bound_args["_cuenibBinding"] = hook_out["overwrite"]["_cuenibBinding"].clone();

    let lock_path = fx.root_dir().join("global").join(".lock");
    let lock = common::TestFileLock::acquire_exclusive(&lock_path);
    let start = std::time::Instant::now();
    let res = fx.call_raw(Some("sess-busy"), "memory_write", bound_args);
    let elapsed = start.elapsed();
    drop(lock);

    assert_eq!(res["isError"], json!(true), "{res}");
    assert_eq!(res["code"], "IO_ERROR", "{res}");
    assert!(
        elapsed >= std::time::Duration::from_secs(3),
        "expected >=3s wait, got {elapsed:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "expected <10s exit, got {elapsed:?}"
    );
    assert_eq!(fs::read(&note_path).unwrap(), before);

    // Retry on the same MCP process with a fresh credential succeeds (budget reset).
    let retried = fx.call_bound(
        "sess-busy",
        std::slice::from_ref(&ws),
        "memory_write",
        update_args,
    );
    assert_eq!(retried["status"], "updated", "{retried}");
}

#[test]
fn busy_session_times_out() {
    let mut fx = Fixture::new("busy-sess");
    let ws = fx.base_dir.join("ws");
    fs::create_dir_all(&ws).unwrap();

    let created = fx.call_bound(
        "sess-slock",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "slock-note",
            "expectAbsent": true,
            "note": { "name": "slock-note", "description": "orig", "body": "original body" }
        }),
    );
    assert_eq!(created["status"], "created", "{created}");
    let rev = created["revision"].as_str().unwrap().to_string();
    let note_path = fx.root_dir().join("global").join("slock-note.md");
    let before = fs::read(&note_path).unwrap();

    let update_args = json!({
        "scope": "global",
        "id": "slock-note",
        "base": rev,
        "note": { "name": "slock-note", "description": "new", "body": "new body" }
    });
    let hook_out = fx.pre_tool_use(
        "sess-slock",
        std::slice::from_ref(&ws),
        "memory_write",
        &update_args,
    );
    let mut bound_args = update_args.clone();
    bound_args["_cuenibBinding"] = hook_out["overwrite"]["_cuenibBinding"].clone();

    let key = sha256_hex("sess-slock".as_bytes());
    let lock_path = fx
        .root_dir()
        .join("runtime")
        .join("agy")
        .join("sessions")
        .join(format!("{}.lock", &key[..32]));
    let lock = common::TestFileLock::acquire_exclusive(&lock_path);
    let start = std::time::Instant::now();
    let res = fx.call_raw(Some("sess-slock"), "memory_write", bound_args);
    let elapsed = start.elapsed();
    drop(lock);

    assert_eq!(res["isError"], json!(true), "{res}");
    assert_eq!(res["code"], "IO_ERROR", "{res}");
    assert!(
        elapsed >= std::time::Duration::from_secs(3),
        "expected >=3s wait, got {elapsed:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "expected <10s exit, got {elapsed:?}"
    );
    assert_eq!(fs::read(&note_path).unwrap(), before);

    let retried = fx.call_bound(
        "sess-slock",
        std::slice::from_ref(&ws),
        "memory_write",
        update_args,
    );
    assert_eq!(retried["status"], "updated", "{retried}");
}

#[test]
fn project_publish_race() {
    let mut fx_init = Fixture::new("proj-race");
    let ws = fx_init.base_dir.join("ws-race");
    fs::create_dir_all(&ws).unwrap();
    // Pre-initialize root so both workers race on publishing the project dir itself.
    let _ = fx_init.call_bound(
        "init-sess",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );

    let home = fx_init.home_dir.clone();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let mut handles = Vec::new();
    for idx in 0..2 {
        let home_c = home.clone();
        let ws_c = ws.clone();
        let b = barrier.clone();
        handles.push(std::thread::spawn(move || {
            let sess = format!("race-sess-{idx}");
            let id = format!("race-entry-{idx}");
            let args = json!({
                "scope": "project",
                "id": id,
                "expectAbsent": true,
                "note": { "name": id, "description": "race desc", "body": format!("body-{idx}") }
            });
            // Pre-issue binding via hook
            let hook_req = json!({
                "hookEventName": "PreToolUse",
                "conversationId": sess,
                "workspacePaths": [ws_c.to_string_lossy()],
                "cwd": ws_c.to_string_lossy(),
                "toolCall": { "id": format!("tc-{idx}"), "name": "memory_write", "args": args }
            });
            let (out_opt, _) = common::run_exe_with_timeout(
                &["hook"],
                &home_c,
                None,
                &hook_req,
                std::time::Duration::from_secs(10),
            );
            let out = out_opt.expect("hook finished");
            let hook_json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let mut bound_args = args;
            bound_args["_cuenibBinding"] = hook_json["overwrite"]["_cuenibBinding"].clone();

            b.wait();
            let mut child = std::process::Command::new(common::cuenib_exe())
                .arg("mcp")
                .env("USERPROFILE", &home_c)
                .env("HOME", &home_c)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn mcp");
            let mut stdin = child.stdin.take().unwrap();
            let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
            use std::io::{BufRead, Write};
            for msg in [
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"race","version":"0.1.0"}}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_write","arguments":bound_args,"_meta":{"antigravity.google/conversation_id":sess}}}),
            ] {
                writeln!(stdin, "{}", serde_json::to_string(&msg).unwrap()).unwrap();
            }
            stdin.flush().unwrap();
            let mut line = String::new();
            let mut resp = json!({});
            while stdout.read_line(&mut line).unwrap() > 0 {
                let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
                if v.get("id").and_then(|x| x.as_u64()) == Some(2) {
                    resp = v;
                    break;
                }
                line.clear();
            }
            drop(stdin);
            let _ = child.wait();
            let text = resp["result"]["content"][0]["text"].as_str().unwrap_or("{}");
            serde_json::from_str::<serde_json::Value>(text).unwrap()
        }));
    }

    for h in handles {
        let r = h.join().unwrap();
        assert_eq!(r["status"], "created", "{r}");
    }

    // Verify both entries readable and only one valid .workspace.json with no leftover .new-*
    for idx in 0..2 {
        let id = format!("race-entry-{idx}");
        let rec = fx_init.call_bound(
            "reader-sess",
            std::slice::from_ref(&ws),
            "memory_read",
            json!({ "scope": "project", "id": id }),
        );
        assert_eq!(rec["body"], format!("body-{idx}"), "{rec}");
    }
    let projects_dir = fx_init.root_dir().join("projects");
    let entries: Vec<_> = fs::read_dir(&projects_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .collect();
    assert_eq!(entries.len(), 1, "expected 1 project dir, got {entries:?}");
    let ws_marker: serde_json::Value =
        serde_json::from_slice(&fs::read(entries[0].path().join(".workspace.json")).unwrap())
            .unwrap();
    assert_eq!(ws_marker["version"], 2);
}

#[test]
fn steady_scan_never_rewrites_meta() {
    let mut fx = Fixture::new("steady-meta");
    let ws = fx.base_dir.join("ws");
    fs::create_dir_all(&ws).unwrap();

    let created = fx.call_bound(
        "s-sm",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "stable-item",
            "expectAbsent": true,
            "note": { "name": "stable-item", "description": "stable desc", "body": "stable body" }
        }),
    );
    assert_eq!(created["status"], "created", "{created}");

    let global_dir = fx.root_dir().join("global");
    let meta_path = global_dir.join(".meta.json");
    let before_bytes = fs::read(&meta_path).unwrap();
    let before_mtime = fs::metadata(&meta_path).unwrap().modified().unwrap();

    // Hold a shared lock on global/.lock and run repeated scans.
    let shared = common::TestFileLock::acquire_shared(&global_dir.join(".lock"));
    for _ in 0..3 {
        let listed = fx.call_bound("s-sm", std::slice::from_ref(&ws), "memory_list", json!({}));
        assert_ne!(listed["isError"], json!(true), "{listed}");
        assert_eq!(listed["diagnostics"], json!([]), "{listed}");
    }
    drop(shared);

    assert_eq!(fs::read(&meta_path).unwrap(), before_bytes);
    assert_eq!(
        fs::metadata(&meta_path).unwrap().modified().unwrap(),
        before_mtime
    );
}

#[test]
fn committed_body_survives_meta_failure() {
    let mut fx = Fixture::new("meta-fail");
    let ws = fx.base_dir.join("ws");
    fs::create_dir_all(&ws).unwrap();

    let created = fx.call_bound(
        "s-mf",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "mf-note",
            "expectAbsent": true,
            "note": { "name": "mf-note", "description": "orig desc", "body": "orig body" }
        }),
    );
    assert_eq!(created["status"], "created", "{created}");
    let rev1 = created["revision"].as_str().unwrap().to_string();

    let global_dir = fx.root_dir().join("global");
    let meta_path = global_dir.join(".meta.json");
    let note_path = global_dir.join("mf-note.md");
    let meta_before = fs::read(&meta_path).unwrap();

    // Make .meta.json read-only so replacement fails while .md update succeeds.
    let mut perms = fs::metadata(&meta_path).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&meta_path, perms).unwrap();

    let upd = fx.call_bound(
        "s-mf",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "mf-note",
            "base": rev1,
            "note": { "name": "mf-note", "description": "orig desc", "body": "updated body" }
        }),
    );

    // Restore writable permission immediately for cleanup / subsequent checks.
    let mut writable = fs::metadata(&meta_path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    writable.set_readonly(false);
    let _ = fs::set_permissions(&meta_path, writable);

    assert_eq!(upd["status"], "updated", "{upd}");
    assert!(
        upd["warnings"].as_array().is_some_and(|w| w
            .iter()
            .any(|x| x.as_str().unwrap_or("").starts_with("META_NOT_SYNCED"))),
        "expected META_NOT_SYNCED warning: {upd}"
    );
    assert!(String::from_utf8_lossy(&fs::read(&note_path).unwrap()).contains("updated body"));
    assert_eq!(
        fs::read(&meta_path).unwrap(),
        meta_before,
        "original baseline must remain intact"
    );

    // Because baseline still points at orig body while summary is unchanged, summaryStale is true.
    let listed = fx.call_bound("s-mf", std::slice::from_ref(&ws), "memory_list", json!({}));
    assert_eq!(listed["items"][0]["summaryStale"], json!(true), "{listed}");

    // Successful plugin write updates baseline -> summaryStale becomes false.
    let rev2 = upd["revision"].as_str().unwrap().to_string();
    let upd2 = fx.call_bound(
        "s-mf",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "mf-note",
            "base": rev2,
            "note": { "name": "mf-note", "description": "orig desc", "body": "plugin body v3" }
        }),
    );
    assert_eq!(upd2["status"], "updated", "{upd2}");
    assert!(upd2.get("warnings").is_none(), "{upd2}");
    let listed2 = fx.call_bound("s-mf", std::slice::from_ref(&ws), "memory_list", json!({}));
    assert!(
        !listed2["items"][0]["summaryStale"]
            .as_bool()
            .unwrap_or(false),
        "{listed2}"
    );
}
