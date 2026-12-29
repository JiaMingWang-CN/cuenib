mod common;

use common::Fixture;
use serde_json::json;

fn eager_call(
    fx: &mut Fixture,
    tool: &str,
    mut args: serde_json::Value,
    hook_summary: Option<&str>,
    mcp_summary: Option<&str>,
) -> serde_json::Value {
    let mut before = args.clone();
    if let Some(summary) = hook_summary {
        before["toolSummary"] = json!(summary);
    }
    let hook = fx.pre_tool_use(
        "eager",
        std::slice::from_ref(&fx.workspace_dir),
        &format!("mcp_cuenib_cuenib_{tool}"),
        &before,
    );
    args["_cuenibBinding"] = hook["overwrite"]["_cuenibBinding"].clone();
    if let Some(summary) = mcp_summary {
        args["toolSummary"] = json!(summary);
    }
    fx.call_raw(Some("eager"), tool, args)
}

#[test]
fn eager_tool_summary_is_transport_metadata() {
    let mut fx = Fixture::new("eager-summary");
    for (i, (pre, post)) in [
        (Some("List Cuenib memories"), None),
        (Some("Summary"), Some("Summary")),
        (None, Some("Added")),
        (Some("Before"), Some("After")),
        (None, None),
    ]
    .into_iter()
    .enumerate()
    {
        let list = eager_call(&mut fx, "memory_list", json!({}), pre, post);
        assert_eq!(list["items"].as_array().map(Vec::len), Some(i), "{list}");
        let id = format!("note-{i}");
        let mut write = json!({
            "scope":"project", "id":id, "expectAbsent":true,
            "note":{"name":id, "description":"test", "body":"original"}
        });
        let created = eager_call(&mut fx, "memory_write", write.clone(), pre, post);
        assert_eq!(created["status"], "created", "{created}");
        let read = json!({"scope":"project", "id":id});
        let note = eager_call(&mut fx, "memory_read", read.clone(), pre, post);
        assert_eq!(note["body"], "original", "{note}");
        write.as_object_mut().unwrap().remove("expectAbsent");
        write["base"] = note["revision"].clone();
        write["note"]["body"] = json!("updated");
        let updated = eager_call(&mut fx, "memory_write", write, pre, post);
        assert_eq!(updated["status"], "updated", "{updated}");
        assert_eq!(updated["previousRevision"], note["revision"]);
        assert_eq!(
            eager_call(&mut fx, "memory_read", read, pre, post)["body"],
            "updated"
        );
    }
}

#[test]
fn eager_summary_does_not_exempt_other_arguments() {
    let mut fx = Fixture::new("eager-strict");
    for args in [json!({"toolSummary":42}), json!({"extra":true})] {
        let err = eager_call(&mut fx, "memory_list", args, None, None);
        assert_eq!(err["code"], "INVALID_INPUT", "{err}");
    }
    let mut args = json!({
        "scope":"project", "id":"sample", "expectAbsent":true, "toolSummary":"Save",
        "note":{"name":"sample", "description":"test", "body":"original"}
    });
    let hook = fx.pre_tool_use(
        "eager",
        std::slice::from_ref(&fx.workspace_dir),
        "mcp_cuenib_cuenib_memory_write",
        &args,
    );
    args["_cuenibBinding"] = hook["overwrite"]["_cuenibBinding"].clone();
    args.as_object_mut().unwrap().remove("toolSummary");
    args["note"]["body"] = json!("changed");
    let err = fx.call_raw(Some("eager"), "memory_write", args.clone());
    assert_eq!(err["code"], "UNTRUSTED", "{err}");
    args["note"]["toolSummary"] = json!("nested");
    args.as_object_mut().unwrap().remove("_cuenibBinding");
    let err = eager_call(&mut fx, "memory_write", args, Some("Save"), None);
    assert_eq!(err["code"], "INVALID_INPUT", "{err}");
    assert_eq!(fx.call("memory_list", json!({}))["items"], json!([]));
}

#[test]
fn lazy_memory_tools_round_trip_through_call_mcp_tool() {
    let mut fx = Fixture::new("lazy-tools");
    let mut call = |tool: &str, args: serde_json::Value| {
        let hook = fx.pre_tool_use(
            "lazy",
            std::slice::from_ref(&fx.workspace_dir),
            "call_mcp_tool",
            &json!({"ServerName":"cuenib_cuenib","ToolName":tool,"Arguments":args}),
        );
        let bound = hook["overwrite"]["Arguments"].clone();
        assert!(bound["_cuenibBinding"].is_string(), "{tool}: {hook}");
        let result = fx.call_raw(Some("lazy"), tool, bound);
        assert_ne!(result["isError"], json!(true), "{tool}: {result}");
        result
    };
    assert_eq!(call("memory_list", json!({}))["items"], json!([]));
    call(
        "memory_write",
        json!({"scope":"global","id":"lazy","expectAbsent":true,
            "note":{"name":"lazy","description":"test","body":"original"}}),
    );
    let item = json!({"scope":"global","id":"lazy"});
    let read = call("memory_read", item.clone());
    let removed = call(
        "memory_forget",
        json!({"scope":"global","id":"lazy","base":read["revision"],"reason":"test"}),
    );
    let trash = call(
        "memory_read",
        json!({"scope":"global","id":removed["trashId"],"trash":true}),
    );
    call(
        "memory_restore",
        json!({"scope":"global","id":removed["trashId"],"base":trash["revision"],"reason":"test"}),
    );
    assert_eq!(call("memory_read", item)["body"], "original");
}

#[test]
fn wrapped_tool_summary_is_only_metadata_outside_arguments() {
    let mut fx = Fixture::new("wrapped-summary");
    for inner in [json!({}), json!({"toolSummary":"inside"})] {
        let hook = fx.pre_tool_use(
            "wrapped",
            std::slice::from_ref(&fx.workspace_dir),
            "call_mcp_tool",
            &json!({
                "ServerName":"cuenib_cuenib", "ToolName":"memory_list",
                "toolSummary":"outside", "Arguments":inner
            }),
        );
        let args = hook["overwrite"]["Arguments"].clone();
        let result = fx.call_raw(Some("wrapped"), "memory_list", args);
        if inner.get("toolSummary").is_some() {
            assert_eq!(result["code"], "INVALID_INPUT", "{result}");
        } else {
            assert_eq!(result["items"], json!([]), "{result}");
        }
    }
}

#[test]
fn empty_store_succeeds_from_different_cwd() {
    let mut fx = Fixture::new("empty-cwd");
    let other_cwd = fx.base_dir.join("other cwd 中文");
    std::fs::create_dir_all(&other_cwd).unwrap();
    fx.mcp_cwd = other_cwd;

    let res = fx.call("memory_list", json!({}));
    assert_ne!(res["isError"], json!(true), "unexpected error: {res}");
    assert_eq!(res["items"], json!([]));
    assert!(fx.root_dir().join("cuenib.root.json").is_file());
    assert!(fx.root_dir().join("global").is_dir());
}

#[test]
fn missing_forged_replayed_and_tampered_bindings_are_untrusted() {
    let mut fx = Fixture::new("untrusted");
    let ws = vec![fx.workspace_dir.clone()];

    // Missing session _meta
    let no_meta = fx.call_raw(None, "memory_list", json!({}));
    assert_eq!(no_meta["isError"], json!(true));
    assert_eq!(no_meta["code"], "UNTRUSTED");

    // Missing binding (simulates PreToolUse hook failure / exit 7)
    let no_bind = fx.call_raw(Some("sess-a"), "memory_list", json!({}));
    assert_eq!(no_bind["isError"], json!(true));
    assert_eq!(no_bind["code"], "UNTRUSTED");

    // Forged binding
    let forged = fx.call_raw(
        Some("sess-a"),
        "memory_list",
        json!({ "_cuenibBinding": "deadbeef" }),
    );
    assert_eq!(forged["isError"], json!(true));
    assert_eq!(forged["code"], "UNTRUSTED");

    // Issue legitimate binding for sess-a
    let hook_out = fx.pre_tool_use("sess-a", &ws, "memory_list", &json!({}));
    let token = hook_out["overwrite"]["_cuenibBinding"]
        .as_str()
        .expect("binding token")
        .to_string();

    // Cross-session use of sess-a's token by sess-b fails (and consumes or rejects)
    let wrong_session = fx.call_raw(
        Some("sess-b"),
        "memory_list",
        json!({ "_cuenibBinding": token }),
    );
    assert_eq!(wrong_session["isError"], json!(true));
    assert_eq!(wrong_session["code"], "UNTRUSTED");

    // Valid call succeeds, replay fails
    let hook2 = fx.pre_tool_use("sess-a", &ws, "memory_list", &json!({}));
    let token2 = hook2["overwrite"]["_cuenibBinding"]
        .as_str()
        .unwrap()
        .to_string();
    let ok = fx.call_raw(
        Some("sess-a"),
        "memory_list",
        json!({ "_cuenibBinding": token2 }),
    );
    assert_ne!(ok["isError"], json!(true), "expected ok: {ok}");
    let replay = fx.call_raw(
        Some("sess-a"),
        "memory_list",
        json!({ "_cuenibBinding": token2 }),
    );
    assert_eq!(replay["isError"], json!(true));
    assert_eq!(replay["code"], "UNTRUSTED");

    // Tampered business args rejected
    let hook3 = fx.pre_tool_use("sess-a", &ws, "memory_list", &json!({}));
    let token3 = hook3["overwrite"]["_cuenibBinding"]
        .as_str()
        .unwrap()
        .to_string();
    let tampered = fx.call_raw(
        Some("sess-a"),
        "memory_list",
        json!({ "_cuenibBinding": token3, "cursor": "injected" }),
    );
    assert_eq!(tampered["isError"], json!(true));
    assert_eq!(tampered["code"], "UNTRUSTED");

    // Expired binding rejected
    let hook4 = fx.pre_tool_use("sess-a", &ws, "memory_list", &json!({}));
    let token4 = hook4["overwrite"]["_cuenibBinding"]
        .as_str()
        .unwrap()
        .to_string();
    let bind_path = fx
        .root_dir()
        .join("runtime")
        .join("agy")
        .join("bindings")
        .join(format!("{token4}.json"));
    let mut rec: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&bind_path).unwrap()).unwrap();
    rec["expiresAtEpochSecs"] = json!(1);
    std::fs::write(&bind_path, serde_json::to_vec(&rec).unwrap()).unwrap();
    let expired = fx.call_raw(
        Some("sess-a"),
        "memory_list",
        json!({ "_cuenibBinding": token4 }),
    );
    assert_eq!(expired["isError"], json!(true));
    assert_eq!(expired["code"], "UNTRUSTED");
}

#[test]
fn same_mcp_process_handles_two_sessions_independently() {
    let mut fx = Fixture::new("two-sessions");
    let ws1 = fx.base_dir.join("repo-1");
    let ws2 = fx.base_dir.join("repo-2");
    std::fs::create_dir_all(&ws1).unwrap();
    std::fs::create_dir_all(&ws2).unwrap();

    let r1 = fx.call_bound("sess-1", &[ws1], "memory_list", json!({}));
    let pid1 = fx.mcp_pid();
    let r2 = fx.call_bound("sess-2", &[ws2], "memory_list", json!({}));
    let pid2 = fx.mcp_pid();

    assert_eq!(pid1, pid2, "expected single shared MCP process");
    assert_ne!(r1["isError"], json!(true), "r1 failed: {r1}");
    assert_ne!(r2["isError"], json!(true), "r2 failed: {r2}");
}

#[test]
fn wrapped_call_mcp_tool_binding_and_no_decision_override() {
    let mut fx = Fixture::new("wrapped");
    let ws = vec![fx.workspace_dir.clone()];

    // Other server's call_mcp_tool is untouched
    let other = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-w",
        "workspacePaths": [fx.workspace_dir.to_string_lossy()],
        "toolCall": {
            "id": "tc-other",
            "name": "call_mcp_tool",
            "args": {
                "ServerName": "other-server",
                "ToolName": "memory_list",
                "Arguments": {}
            }
        }
    }));
    assert_eq!(other, json!({}));

    // Wrapped cuenib call_mcp_tool overwrites Arguments object with _cuenibBinding
    let wrapped = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-w",
        "workspacePaths": [fx.workspace_dir.to_string_lossy()],
        "toolCall": {
            "id": "tc-wrap",
            "name": "call_mcp_tool",
            "args": {
                "ServerName": "cuenib",
                "ToolName": "memory_list",
                "Arguments": {}
            }
        }
    }));
    assert!(wrapped.get("decision").is_none(), "must not emit decision");
    assert!(wrapped.get("force_ask").is_none());
    let bound_args = wrapped["overwrite"]["Arguments"].clone();
    assert!(bound_args["_cuenibBinding"].is_string());

    // Calling MCP with the bound args succeeds
    let res = fx.call_raw(Some("sess-w"), "memory_list", bound_args);
    assert_ne!(res["isError"], json!(true), "wrapped call failed: {res}");

    // Model-supplied turbo / approved flags must not bypass binding checks
    let fake_turbo = fx.call_raw(
        Some("sess-w"),
        "memory_list",
        json!({ "turbo": true, "approved": true }),
    );
    assert_eq!(fake_turbo["isError"], json!(true));
    assert_eq!(fake_turbo["code"], "UNTRUSTED");

    // PreToolUse must also work for direct prefixed tool name
    let prefixed = fx.pre_tool_use("sess-w", &ws, "mcp_cuenib_memory_list", &json!({}));
    assert!(prefixed["overwrite"]["_cuenibBinding"].is_string());
    assert!(prefixed.get("decision").is_none());

    // Real AGY host namespaces plugin MCP servers as `<plugin>_<server>` ("cuenib_cuenib")
    let wrapped_ns = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-w",
        "workspacePaths": [fx.workspace_dir.to_string_lossy()],
        "toolCall": {
            "id": "tc-wrap-ns",
            "name": "call_mcp_tool",
            "args": {
                "ServerName": "cuenib_cuenib",
                "ToolName": "memory_list",
                "Arguments": {}
            }
        }
    }));
    assert!(
        wrapped_ns.get("decision").is_none(),
        "must not emit decision"
    );
    let bound_ns_args = wrapped_ns["overwrite"]["Arguments"].clone();
    assert!(
        bound_ns_args["_cuenibBinding"].is_string(),
        "expected binding for ServerName=cuenib_cuenib, got: {wrapped_ns}"
    );
    let res_ns = fx.call_raw(Some("sess-w"), "memory_list", bound_ns_args);
    assert_ne!(
        res_ns["isError"],
        json!(true),
        "namespaced wrapped call failed: {res_ns}"
    );

    let prefixed_ns = fx.pre_tool_use("sess-w", &ws, "mcp_cuenib_cuenib_memory_list", &json!({}));
    assert!(
        prefixed_ns["overwrite"]["_cuenibBinding"].is_string(),
        "expected binding for mcp_cuenib_cuenib_memory_list, got: {prefixed_ns}"
    );
    assert!(prefixed_ns.get("decision").is_none());
}

#[test]
fn agy_still_requires_binding() {
    let mut fx = Fixture::new("agy-binding-gate");
    let ws = vec![fx.workspace_dir.clone()];

    let err = fx.call_raw(Some("sess-gate"), "memory_list", json!({}));
    assert_eq!(err["isError"], json!(true));
    assert_eq!(err["code"], "UNTRUSTED");

    let hook_out = fx.pre_tool_use("sess-gate", &ws, "memory_list", &json!({}));
    let token = hook_out["overwrite"]["_cuenibBinding"]
        .as_str()
        .expect("binding token")
        .to_string();

    let first = fx.call_raw(
        Some("sess-gate"),
        "memory_list",
        json!({ "_cuenibBinding": token }),
    );
    assert_ne!(first["isError"], json!(true), "first call failed: {first}");
    assert_eq!(first["items"], json!([]));

    let replay = fx.call_raw(
        Some("sess-gate"),
        "memory_list",
        json!({ "_cuenibBinding": token }),
    );
    assert_eq!(replay["isError"], json!(true));
    assert_eq!(replay["code"], "UNTRUSTED");
}

#[test]
fn agy_pre_tool_use_blocks_direct_writes_to_cuenib_root() {
    let fx = Fixture::new("agy-write-guard");
    let ws = fx.workspace_dir.clone();
    let inside = fx.root_dir().join("global").join("direct.md");

    let d1 = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-guard",
        "workspacePaths": [ws.to_string_lossy()],
        "toolCall": {
            "name": "write_file",
            "args": { "Path": inside.to_string_lossy(), "Content": "x" }
        }
    }));
    assert_eq!(d1["decision"], "deny", "expected deny for write_file: {d1}");
    assert!(d1["reason"].as_str().unwrap().contains("禁止直接修改"));

    let d2 = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-guard",
        "workspacePaths": [ws.to_string_lossy()],
        "toolCall": {
            "name": "edit_file",
            "args": { "Path": "~/.cuenib/global/direct.md" }
        }
    }));
    assert_eq!(d2["decision"], "deny", "expected deny for tilde path: {d2}");

    // Both host runtimes under ~/.cuenib/runtime/ are blocked.
    for rt in ["agy", "dsh"] {
        let rt_target = fx
            .root_dir()
            .join("runtime")
            .join(rt)
            .join("sessions")
            .join("s.json");
        let dr = fx.hook(json!({
            "hookEventName": "PreToolUse",
            "conversationId": "sess-guard",
            "workspacePaths": [ws.to_string_lossy()],
            "toolCall": {
                "name": "write_file",
                "args": { "Path": rt_target.to_string_lossy(), "Content": "x" }
            }
        }));
        assert_eq!(
            dr["decision"], "deny",
            "expected deny for runtime/{rt}: {dr}"
        );
    }

    // Relative ../.cuenib/new.md path (non-existent target) is normalized and denied.
    let rel_parent = fx.home_dir.join("work");
    std::fs::create_dir_all(&rel_parent).unwrap();
    let d_rel = fx.hook_in(
        &rel_parent,
        json!({
            "hookEventName": "PreToolUse",
            "conversationId": "sess-guard",
            "cwd": rel_parent.to_string_lossy(),
            "toolCall": {
                "name": "write_file",
                "args": { "Path": "../.cuenib/global/nonexistent.md", "Content": "x" }
            }
        }),
    );
    assert_eq!(
        d_rel["decision"], "deny",
        "expected deny for relative path: {d_rel}"
    );

    // Move target in apply_patch is denied.
    let d_move = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-guard",
        "workspacePaths": [ws.to_string_lossy()],
        "toolCall": {
            "name": "apply_patch",
            "args": { "input": format!("*** Begin Patch\n*** Update File: normal.md\n*** Move to: {}\n*** End Patch", inside.to_string_lossy()) }
        }
    }));
    assert_eq!(
        d_move["decision"], "deny",
        "expected deny for Move to target: {d_move}"
    );

    // Adjacent prefix dir and deprecated legacy dirs are no longer blocked by this guard.
    for allowed_path in [
        "~/.cuenib-other/global/ok.md",
        "~/.gemini/cuenib/global/legacy.md",
        "~/.dsh/cuenib/global/legacy.md",
    ] {
        let ok = fx.hook(json!({
            "hookEventName": "PreToolUse",
            "conversationId": "sess-guard",
            "workspacePaths": [ws.to_string_lossy()],
            "toolCall": {
                "name": "edit_file",
                "args": { "Path": allowed_path }
            }
        }));
        assert!(
            ok.get("decision").is_none(),
            "should not block {allowed_path}: {ok}"
        );
    }

    let d3 = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-guard",
        "workspacePaths": [ws.to_string_lossy()],
        "toolCall": {
            "name": "apply_patch",
            "args": { "input": format!("*** Begin Patch\n*** Update File: {}\n@@\n-a\n+b\n*** End Patch", inside.to_string_lossy()) }
        }
    }));
    assert_eq!(
        d3["decision"], "deny",
        "expected deny for apply_patch: {d3}"
    );

    let d4 = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-guard",
        "workspacePaths": [ws.to_string_lossy()],
        "toolCall": {
            "name": "mcp_agy-fast_fast_apply_edits",
            "args": { "edits": [{ "path": inside.to_string_lossy(), "hunks": [] }] }
        }
    }));
    assert_eq!(
        d4["decision"], "deny",
        "expected deny for apply_edits: {d4}"
    );

    // Normal workspace write, read_file, and run_command are untouched
    let ok_ws = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-guard",
        "workspacePaths": [ws.to_string_lossy()],
        "toolCall": {
            "name": "write_file",
            "args": { "Path": ws.join("notes.md").to_string_lossy(), "Content": "ok" }
        }
    }));
    assert_eq!(ok_ws, json!({}));

    let ok_read = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-guard",
        "workspacePaths": [ws.to_string_lossy()],
        "toolCall": {
            "name": "read_file",
            "args": { "Path": inside.to_string_lossy() }
        }
    }));
    assert_eq!(ok_read, json!({}));

    let ok_sh = fx.hook(json!({
        "hookEventName": "PreToolUse",
        "conversationId": "sess-guard",
        "workspacePaths": [ws.to_string_lossy()],
        "toolCall": {
            "name": "run_command",
            "args": { "CommandLine": format!("dir \"{}\"", fx.root_dir().to_string_lossy()) }
        }
    }));
    assert_eq!(ok_sh, json!({}));
}

#[test]
fn concurrent_first_time_init_never_reports_root_conflict() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Barrier};

    let exe = common::cuenib_exe();
    for round in 0..8 {
        let home = common::create_temp_dir(&format!("concurrent-init-{round}"));
        let ws = home.join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let workers = 10;
        let barrier = Arc::new(Barrier::new(workers));
        let mut handles = Vec::with_capacity(workers);

        for i in 0..workers {
            let exe = exe.clone();
            let home = home.clone();
            let ws = ws.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let payload = json!({
                    "hookEventName": "PreInvocation",
                    "conversationId": format!("sess-init-{round}-{i}"),
                    "workspacePaths": [ws.to_string_lossy()],
                    "invocationNum": 0
                })
                .to_string();
                barrier.wait();
                let mut child = Command::new(&exe)
                    .arg("hook")
                    .env("USERPROFILE", &home)
                    .env("HOME", &home)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("spawn cuenib hook");
                child
                    .stdin
                    .as_mut()
                    .unwrap()
                    .write_all(payload.as_bytes())
                    .expect("write hook stdin");
                drop(child.stdin.take());
                let out = child.wait_with_output().expect("wait cuenib hook");
                (i, out)
            }));
        }

        for h in handles {
            let (i, out) = h.join().expect("thread panicked");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success(),
                "round {round} worker {i} failed: status={} stdout={stdout} stderr={stderr}",
                out.status
            );
            assert!(
                !stdout.contains("ROOT_CONFLICT") && !stdout.contains("暂不可用"),
                "round {round} worker {i} unexpected error output: {stdout}"
            );
            let parsed: serde_json::Value = serde_json::from_str(stdout.trim())
                .unwrap_or_else(|e| panic!("round {round} worker {i} invalid JSON: {e}: {stdout}"));
            assert!(parsed.is_object(), "round {round} worker {i}: {parsed}");
        }

        let marker_bytes =
            std::fs::read(home.join(".cuenib").join("cuenib.root.json")).expect("root marker");
        let marker: serde_json::Value = serde_json::from_slice(&marker_bytes).unwrap();
        assert_eq!(marker["format"], "cuenib");
        assert_eq!(marker["version"], 2);

        for entry in std::fs::read_dir(&home).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().to_string();
            assert!(
                !name.starts_with(".cuenib.root.tmp-"),
                "round {round} stray temp marker remained: {name}"
            );
        }

        let _ = std::fs::remove_dir_all(&home);
    }
}
