mod common;

use common::cuenib_exe;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Barrier};
use std::thread;

fn dsh_call_raw(home: &Path, dsh_home: Option<&Path>, raw_input: &str) -> (i32, String, String) {
    let mut cmd = Command::new(cuenib_exe());
    cmd.arg("dsh")
        .env("USERPROFILE", home)
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dh) = dsh_home {
        cmd.env("DSH_HOME", dh);
    } else {
        cmd.env_remove("DSH_HOME");
    }
    let mut child = cmd.spawn().expect("spawn cuenib dsh");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(raw_input.as_bytes())
        .expect("write stdin");
    drop(child.stdin.take());
    let out = child.wait_with_output().expect("wait cuenib dsh");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn dsh_call(home: &Path, dsh_home: Option<&Path>, req: &Value) -> Value {
    let raw = serde_json::to_string(req).expect("serialize dsh request");
    let (code, stdout, stderr) = dsh_call_raw(home, dsh_home, &raw);
    assert_eq!(code, 0, "expected exit 0, got {code}, stderr={stderr}");
    serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!("invalid dsh stdout JSON: {e}\nraw={stdout}");
    })
}

fn issue_and_invoke(home: &Path, scope: Value, call_id: &str, tool: &str, args: Value) -> Value {
    let req = json!({
        "scope": scope,
        "call": call_id,
        "tool": tool,
        "args": args
    });
    let issued = dsh_call(
        home,
        None,
        &json!({ "v": 1, "op": "issue", "request": req }),
    );
    assert_eq!(issued["ok"], json!(true), "issue failed: {issued}");
    let ticket = issued["value"]["ticket"].as_str().expect("ticket string");
    dsh_call(
        home,
        None,
        &json!({ "v": 1, "op": "invoke", "request": req, "ticket": ticket }),
    )
}

fn init_dsh_root(root: &Path) {
    fs::create_dir_all(root.join("global")).unwrap();
    fs::create_dir_all(root.join("projects")).unwrap();
    fs::create_dir_all(root.join("runtime").join("dsh-tickets")).unwrap();
    fs::create_dir_all(root.join("runtime").join("sessions")).unwrap();
    fs::write(
        root.join("cuenib.root.json"),
        r#"{"format":"cuenib","version":2}"#,
    )
    .unwrap();
}

fn write_note(dir: &Path, name: &str, desc: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    let content = format!(
        "---\nname: {}\ndescription: {}\n---\n\n{}\n",
        serde_json::to_string(name).unwrap(),
        serde_json::to_string(desc).unwrap(),
        body
    );
    fs::write(dir.join(format!("{name}.md")), content).unwrap();
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    if !root.exists() {
        return map;
    }
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let p = entry.path();
            let rel = p
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if p.is_dir() {
                out.insert(format!("{rel}/"), Vec::new());
                walk(base, &p, out);
            } else {
                out.insert(rel, fs::read(&p).unwrap());
            }
        }
    }
    walk(root, root, &mut map);
    map
}

fn create_junction(link: &Path, target: &Path) {
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run mklink /J");
    assert!(
        status.success(),
        "failed to create junction {} -> {}",
        link.display(),
        target.display()
    );
}

#[test]
fn isolated_list() {
    let base = common::create_temp_dir("dsh-isolated");
    let home = base.join("home");
    let agy_root = home.join(".gemini").join("cuenib");
    let dsh_root = home.join(".dsh").join("cuenib");
    let custom_dsh_home = base.join("custom-dsh-home");
    fs::create_dir_all(&custom_dsh_home).unwrap();

    // schemas must NOT initialize the memory store
    let schemas_resp = dsh_call(
        &home,
        Some(&custom_dsh_home),
        &json!({ "v": 1, "op": "schemas" }),
    );
    assert_eq!(schemas_resp["ok"], json!(true), "{schemas_resp}");
    assert!(!dsh_root.exists(), "schemas must not create dsh root");
    assert!(schemas_resp["value"]["memory_list"].is_object());
    assert!(schemas_resp["value"]["memory_read"].is_object());
    assert!(
        !schemas_resp["value"]["memory_list"]["properties"]
            .as_object()
            .unwrap()
            .contains_key("_cuenibBinding")
    );

    // Seed sentinels in both AGY and DSH roots; point DSH_HOME elsewhere
    init_dsh_root(&agy_root);
    init_dsh_root(&dsh_root);
    write_note(&agy_root.join("global"), "仅AGY", "AGY哨兵", "AGY正文");
    write_note(&dsh_root.join("global"), "仅DSH", "DSH哨兵", "DSH正文");
    let agy_before = snapshot_tree(&agy_root);
    let custom_before = snapshot_tree(&custom_dsh_home);

    let req = json!({
        "scope": { "session": "s1", "cwd": null, "epoch": "header" },
        "call": "c1",
        "tool": "memory_list",
        "args": {}
    });
    let issued = dsh_call(
        &home,
        Some(&custom_dsh_home),
        &json!({ "v": 1, "op": "issue", "request": req }),
    );
    assert_eq!(issued["ok"], json!(true), "{issued}");
    let ticket = issued["value"]["ticket"].as_str().unwrap();
    let invoked = dsh_call(
        &home,
        Some(&custom_dsh_home),
        &json!({ "v": 1, "op": "invoke", "request": req, "ticket": ticket }),
    );
    assert_eq!(invoked["ok"], json!(true), "{invoked}");
    let ids: Vec<&str> = invoked["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["仅DSH"]);
    assert_eq!(snapshot_tree(&agy_root), agy_before);
    assert_eq!(snapshot_tree(&custom_dsh_home), custom_before);

    // Hardlink must NOT return body
    let hl_src = dsh_root.join("global").join("硬链哨兵.md");
    write_note(&dsh_root.join("global"), "硬链哨兵", "硬链测试", "绝不可读");
    let hl_alias = base.join("hl-alias.md");
    fs::hard_link(&hl_src, &hl_alias).unwrap();
    let hl_read = issue_and_invoke(
        &home,
        json!({ "session": "s1", "cwd": null, "epoch": "header" }),
        "c-hl",
        "memory_read",
        json!({ "scope": "global", "id": "硬链哨兵" }),
    );
    assert_eq!(hl_read["ok"], json!(false), "hardlink read must fail");
    assert!(
        !hl_read.to_string().contains("绝不可读"),
        "hardlink body leaked: {hl_read}"
    );
    let _ = fs::remove_file(&hl_alias);

    // ROOT_CONFLICT cases: unknown non-empty root, v1 marker, corrupt marker, ancestor junction to AGY
    for (label, setup) in [
        ("unknown-nonempty", 0),
        ("v1-marker", 1),
        ("corrupt-marker", 2),
        ("ancestor-junction", 3),
    ] {
        let sub_home = base.join(format!("rc-{label}"));
        let sub_dsh_parent = sub_home.join(".dsh");
        let sub_dsh_root = sub_dsh_parent.join("cuenib");
        let sub_agy = sub_home.join(".gemini").join("cuenib");
        init_dsh_root(&sub_agy);
        write_note(&sub_agy.join("global"), "AGY不动", "哨兵", "保持不变");
        match setup {
            0 => {
                fs::create_dir_all(&sub_dsh_root).unwrap();
                fs::write(sub_dsh_root.join("unknown.txt"), "keep").unwrap();
            }
            1 => {
                fs::create_dir_all(&sub_dsh_root).unwrap();
                fs::write(
                    sub_dsh_root.join("cuenib.root.json"),
                    r#"{"format":"cuenib","version":1}"#,
                )
                .unwrap();
            }
            2 => {
                fs::create_dir_all(&sub_dsh_root).unwrap();
                fs::write(sub_dsh_root.join("cuenib.root.json"), "{broken").unwrap();
            }
            3 => {
                fs::create_dir_all(&sub_home).unwrap();
                create_junction(&sub_dsh_parent, &sub_home.join(".gemini"));
            }
            _ => unreachable!(),
        }
        let agy_snap = snapshot_tree(&sub_agy);
        let resp = dsh_call(
            &sub_home,
            None,
            &json!({
                "v": 1,
                "op": "issue",
                "request": {
                    "scope": { "session": "s1", "cwd": null, "epoch": "header" },
                    "call": "c1",
                    "tool": "memory_list",
                    "args": {}
                }
            }),
        );
        assert_eq!(resp["ok"], json!(false), "{label}: {resp}");
        assert_eq!(resp["error"]["code"], "ROOT_CONFLICT", "{label}: {resp}");
        assert_eq!(
            snapshot_tree(&sub_agy),
            agy_snap,
            "{label} mutated AGY store"
        );
        if setup == 3 {
            let _ = Command::new("cmd")
                .args(["/C", "rmdir"])
                .arg(&sub_dsh_parent)
                .status();
        }
    }

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn ticket_one_winner() {
    let base = common::create_temp_dir("dsh-ticket");
    let home = base.join("home");
    let dsh_root = home.join(".dsh").join("cuenib");
    let ws1 = base.join("ws1");
    let ws2 = base.join("ws2");
    fs::create_dir_all(&ws1).unwrap();
    fs::create_dir_all(&ws2).unwrap();
    init_dsh_root(&dsh_root);
    write_note(&dsh_root.join("global"), "唯一票据", "摘要", "正文");

    let req = json!({
        "scope": { "session": "s1", "cwd": ws1.to_string_lossy(), "epoch": "header" },
        "call": "call-1",
        "tool": "memory_list",
        "args": {}
    });
    let issued = dsh_call(
        &home,
        None,
        &json!({ "v": 1, "op": "issue", "request": req }),
    );
    let ticket = issued["value"]["ticket"].as_str().unwrap().to_string();

    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let b = Arc::clone(&barrier);
        let h = home.clone();
        let r = req.clone();
        let t = ticket.clone();
        handles.push(thread::spawn(move || {
            b.wait();
            dsh_call(
                &h,
                None,
                &json!({ "v": 1, "op": "invoke", "request": r, "ticket": t }),
            )
        }));
    }
    let mut success = 0;
    let mut untrusted = 0;
    for handle in handles {
        let res = handle.join().unwrap();
        if res["ok"] == json!(true) {
            success += 1;
        } else if res["error"]["code"] == "UNTRUSTED" {
            untrusted += 1;
        } else {
            panic!("unexpected concurrent invoke response: {res}");
        }
    }
    assert_eq!((success, untrusted), (1, 1));

    // Replay must fail
    let replay = dsh_call(
        &home,
        None,
        &json!({ "v": 1, "op": "invoke", "request": req, "ticket": ticket }),
    );
    assert_eq!(replay["error"]["code"], "UNTRUSTED");

    // Independent tamper checks: session, call, tool, args, cwd, epoch
    let tampers = vec![
        json!({ "scope": { "session": "s2", "cwd": ws1.to_string_lossy(), "epoch": "header" }, "call": "call-1", "tool": "memory_list", "args": {} }),
        json!({ "scope": { "session": "s1", "cwd": ws1.to_string_lossy(), "epoch": "header" }, "call": "call-2", "tool": "memory_list", "args": {} }),
        json!({ "scope": { "session": "s1", "cwd": ws1.to_string_lossy(), "epoch": "header" }, "call": "call-1", "tool": "memory_read", "args": {} }),
        json!({ "scope": { "session": "s1", "cwd": ws1.to_string_lossy(), "epoch": "header" }, "call": "call-1", "tool": "memory_list", "args": { "trash": true } }),
        json!({ "scope": { "session": "s1", "cwd": ws2.to_string_lossy(), "epoch": "header" }, "call": "call-1", "tool": "memory_list", "args": {} }),
        json!({ "scope": { "session": "s1", "cwd": ws1.to_string_lossy(), "epoch": "seq-5" }, "call": "call-1", "tool": "memory_list", "args": {} }),
    ];
    for tampered in tampers {
        let iss = dsh_call(
            &home,
            None,
            &json!({ "v": 1, "op": "issue", "request": req }),
        );
        let tok = iss["value"]["ticket"].as_str().unwrap();
        let res = dsh_call(
            &home,
            None,
            &json!({ "v": 1, "op": "invoke", "request": tampered, "ticket": tok }),
        );
        assert_eq!(res["ok"], json!(false), "tamper accepted: {tampered}");
        assert_eq!(res["error"]["code"], "UNTRUSTED", "{res}");
    }

    // Expired ticket rejected
    let iss_exp = dsh_call(
        &home,
        None,
        &json!({ "v": 1, "op": "issue", "request": req }),
    );
    let tok_exp = iss_exp["value"]["ticket"].as_str().unwrap();
    let tpath = dsh_root
        .join("runtime")
        .join("dsh-tickets")
        .join(format!("{tok_exp}.json"));
    let mut rec: Value = serde_json::from_slice(&fs::read(&tpath).unwrap()).unwrap();
    rec["expiresAtEpochSecs"] = json!(1);
    fs::write(&tpath, serde_json::to_vec(&rec).unwrap()).unwrap();
    let exp_res = dsh_call(
        &home,
        None,
        &json!({ "v": 1, "op": "invoke", "request": req, "ticket": tok_exp }),
    );
    assert_eq!(exp_res["error"]["code"], "UNTRUSTED");

    // AGY binding credential cannot be consumed by DSH
    let agy_root = home.join(".gemini").join("cuenib");
    init_dsh_root(&agy_root);
    let agy_bind_dir = agy_root.join("runtime").join("bindings");
    fs::create_dir_all(&agy_bind_dir).unwrap();
    let agy_tok = "a".repeat(64);
    fs::write(
        agy_bind_dir.join(format!("{agy_tok}.json")),
        json!({
            "sessionId": "s1",
            "toolName": "memory_list",
            "project": null,
            "argsHash": "0",
            "expiresAtEpochSecs": 9999999999u64
        })
        .to_string(),
    )
    .unwrap();
    let agy_res = dsh_call(
        &home,
        None,
        &json!({ "v": 1, "op": "invoke", "request": req, "ticket": agy_tok }),
    );
    assert_eq!(agy_res["error"]["code"], "UNTRUSTED");

    // Invalid protocol / extra trailing JSON / auth fields rejected
    let (_, bad_ver_out, _) = dsh_call_raw(&home, None, r#"{"v":2,"op":"schemas"}"#);
    let bad_ver: Value = serde_json::from_str(bad_ver_out.trim()).unwrap();
    assert_eq!(bad_ver["ok"], json!(false));

    let (_, two_req_out, _) = dsh_call_raw(
        &home,
        None,
        r#"{"v":1,"op":"schemas"}{"v":1,"op":"schemas"}"#,
    );
    let two_req: Value = serde_json::from_str(two_req_out.trim()).unwrap();
    assert_eq!(two_req["ok"], json!(false));

    for forbidden in ["_cuenibBinding", "turbo", "approved"] {
        let mut bad_args = serde_json::Map::new();
        bad_args.insert(forbidden.to_string(), json!(true));
        let bad = dsh_call(
            &home,
            None,
            &json!({
                "v": 1,
                "op": "issue",
                "request": {
                    "scope": { "session": "s1", "cwd": null, "epoch": "header" },
                    "call": "c-bad",
                    "tool": "memory_list",
                    "args": bad_args
                }
            }),
        );
        assert_eq!(bad["ok"], json!(false), "forbidden {forbidden} accepted");
    }

    let _ = fs::remove_dir_all(&base);
}

fn encode_folder_name(path: &str) -> String {
    encode_folder_name_limited(path, 255)
}

fn encode_folder_name_limited(path: &str, limit: usize) -> String {
    let mut encoded = String::new();
    let mut units = 0;
    let mut cut = 0;
    for ch in path.chars() {
        let mut buf = [0; 4];
        let token = match ch {
            '%' => "%25",
            '：' => "%EF%BC%9A",
            '＼' => "%EF%BC%BC",
            ':' => "：",
            '\\' => "＼",
            _ => ch.encode_utf8(&mut buf),
        };
        units += token.encode_utf16().count();
        encoded.push_str(token);
        if units + 65 <= limit {
            cut = encoded.len();
        }
        if units > limit {
            encoded.truncate(cut);
            encoded.push('~');
            encoded.push_str(&cuenib::host::sha256_hex(path.as_bytes()));
            break;
        }
    }
    encoded
}

#[test]
fn project_scope() {
    let base = common::create_temp_dir("dsh-scope");
    let home = base.join("home");
    let dsh_root = home.join(".dsh").join("cuenib");
    let repo_a = base.join("repo-a");
    let sub_a = repo_a.join("src");
    let wt_a = base.join("repo-a-wt");
    let moved_a = base.join("repo-a-moved");
    fs::create_dir_all(&sub_a).unwrap();
    fs::create_dir_all(&wt_a).unwrap();
    fs::create_dir_all(&moved_a).unwrap();
    init_dsh_root(&dsh_root);
    write_note(&dsh_root.join("global"), "全局项", "全局", "全局正文");

    // Seed project A memory independently using the v2 folder encoding rule
    let canon_a = cuenib::scope::resolve_project(std::slice::from_ref(&repo_a), None)
        .unwrap()
        .unwrap();
    let proj_dir_a = dsh_root.join("projects").join(encode_folder_name(&canon_a));
    fs::create_dir_all(&proj_dir_a).unwrap();
    fs::write(
        proj_dir_a.join(".workspace.json"),
        json!({ "version": 2, "path": canon_a }).to_string(),
    )
    .unwrap();
    write_note(&proj_dir_a, "项目A约定", "使用 pnpm", "只用 pnpm");

    // Also test long workspace path metadata tampering rejection
    let long_ws = format!(r"C:\{}\project", "a".repeat(220));
    let long_dir = dsh_root
        .join("projects")
        .join(encode_folder_name_limited(&long_ws, 255));
    fs::create_dir_all(&long_dir).unwrap();
    let long_meta = long_dir.join(".workspace.json");
    let tampered_meta = json!({ "version": 2, "path": format!(r"C:\{}\other", "a".repeat(220)) });
    fs::write(&long_meta, tampered_meta.to_string()).unwrap();
    let tamper_err =
        cuenib::catalog::scope_dir(&dsh_root, Some(&long_ws), cuenib::contracts::Scope::Project)
            .unwrap_err();
    assert_eq!(tamper_err.code, "SCOPE_DENIED");

    // No explicit root -> global only; project read denied
    let no_root_list = issue_and_invoke(
        &home,
        json!({ "session": "s1", "cwd": null, "epoch": "header" }),
        "c-nr1",
        "memory_list",
        json!({}),
    );
    let nr_ids: Vec<&str> = no_root_list["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(nr_ids, vec!["全局项"]);
    let no_root_read = issue_and_invoke(
        &home,
        json!({ "session": "s1", "cwd": null, "epoch": "header" }),
        "c-nr2",
        "memory_read",
        json!({ "scope": "project", "id": "项目A约定" }),
    );
    assert_eq!(no_root_read["ok"], json!(false));
    assert_eq!(no_root_read["error"]["code"], "SCOPE_DENIED");

    // Equivalent path (trailing backslash / mixed case / dot segment) hits same project
    let eq_path = format!("{}\\.\\", repo_a.to_string_lossy());
    let eq_list = issue_and_invoke(
        &home,
        json!({ "session": "s1", "cwd": eq_path, "epoch": "header" }),
        "c-eq",
        "memory_list",
        json!({}),
    );
    let eq_ids: Vec<&str> = eq_list["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert!(eq_ids.contains(&"项目A约定"), "got {eq_ids:?}");

    // Subdir, worktree, moved path do NOT see project A
    for other in [&sub_a, &wt_a, &moved_a] {
        let other_list = issue_and_invoke(
            &home,
            json!({ "session": "s1", "cwd": other.to_string_lossy(), "epoch": "header" }),
            "c-other",
            "memory_list",
            json!({}),
        );
        let other_ids: Vec<&str> = other_list["value"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap())
            .collect();
        assert_eq!(other_ids, vec!["全局项"], "leaked to {}", other.display());
    }

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn dsh_confirm_rejects_mismatch_and_preserves_last_read() {
    let base = common::create_temp_dir("dsh-confirm");
    let home = base.join("home");
    let dsh_root = home.join(".dsh").join("cuenib");
    init_dsh_root(&dsh_root);
    write_note(&dsh_root.join("global"), "确认项", "摘要", "正文");

    let scope = json!({ "session": "s-conf", "cwd": null, "epoch": "header" });
    let plan = dsh_call(
        &home,
        None,
        &json!({
            "v": 1,
            "op": "plan",
            "scope": scope,
            "messageId": "msg-1",
            "force": false
        }),
    );
    assert_eq!(plan["ok"], json!(true), "{plan}");
    let delivery_id = plan["value"]["deliveryId"].as_str().unwrap().to_string();

    // Wrong session, wrong messageId, wrong deliveryId must all return accepted=false
    for (s, m, d) in [
        ("other-sess", "msg-1", delivery_id.as_str()),
        ("s-conf", "wrong-msg", delivery_id.as_str()),
        ("s-conf", "msg-1", "wrong-delivery"),
    ] {
        let rej = dsh_call(
            &home,
            None,
            &json!({
                "v": 1,
                "op": "confirm",
                "scope": { "session": s, "cwd": null, "epoch": "header" },
                "messageId": m,
                "deliveryId": d
            }),
        );
        assert_eq!(rej["value"]["accepted"], json!(false), "{rej}");
    }

    // Valid confirm accepted
    let ok = dsh_call(
        &home,
        None,
        &json!({
            "v": 1,
            "op": "confirm",
            "scope": scope,
            "messageId": "msg-1",
            "deliveryId": delivery_id
        }),
    );
    assert_eq!(ok["value"]["accepted"], json!(true), "{ok}");

    // Stale replay confirm rejected
    let replay = dsh_call(
        &home,
        None,
        &json!({
            "v": 1,
            "op": "confirm",
            "scope": scope,
            "messageId": "msg-1",
            "deliveryId": delivery_id
        }),
    );
    assert_eq!(replay["value"]["accepted"], json!(false), "{replay}");

    // Next plan without change returns null message
    let next = dsh_call(
        &home,
        None,
        &json!({
            "v": 1,
            "op": "plan",
            "scope": scope,
            "messageId": "msg-2",
            "force": false
        }),
    );
    assert!(next["value"]["message"].is_null(), "{next}");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn dsh_busy_scope_never_commits() {
    let base = common::create_temp_dir("dsh-busy-scope");
    let home = base.join("home");
    let dsh_root = home.join(".dsh").join("cuenib");
    init_dsh_root(&dsh_root);
    let scope = json!({ "session": "s-busy", "cwd": null, "epoch": "header" });

    let created = issue_and_invoke(
        &home,
        scope.clone(),
        "c-create",
        "memory_write",
        json!({
            "scope": "global",
            "id": "dsh-lock-note",
            "expectAbsent": true,
            "note": { "name": "dsh-lock-note", "description": "orig", "body": "orig body" }
        }),
    );
    assert_eq!(created["value"]["status"], "created", "{created}");
    let rev = created["value"]["revision"].as_str().unwrap().to_string();
    let note_path = dsh_root.join("global").join("dsh-lock-note.md");
    let before = fs::read(&note_path).unwrap();

    let update_args = json!({
        "scope": "global",
        "id": "dsh-lock-note",
        "base": rev,
        "note": { "name": "dsh-lock-note", "description": "new", "body": "new body" }
    });
    let call_req = json!({
        "scope": scope,
        "call": "c-busy",
        "tool": "memory_write",
        "args": update_args
    });
    let issued = dsh_call(
        &home,
        None,
        &json!({ "v": 1, "op": "issue", "request": call_req }),
    );
    let ticket = issued["value"]["ticket"].as_str().unwrap().to_string();

    let lock = common::TestFileLock::acquire_exclusive(&dsh_root.join("global").join(".lock"));
    let (out_opt, elapsed) = common::run_exe_with_timeout(
        &["dsh"],
        &home,
        None,
        &json!({ "v": 1, "op": "invoke", "request": call_req, "ticket": ticket }),
        std::time::Duration::from_secs(10),
    );
    drop(lock);

    let out = out_opt.expect("cuenib dsh must exit within 10s when scope lock is held");
    assert!(out.status.success(), "{:?}", out.stderr);
    let resp: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(resp["ok"], json!(false), "{resp}");
    assert_eq!(resp["error"]["code"], "IO_ERROR", "{resp}");
    assert!(
        elapsed >= std::time::Duration::from_secs(3),
        "expected >=3s wait, got {elapsed:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "expected <10s exit, got {elapsed:?}"
    );
    assert_eq!(fs::read(&note_path).unwrap(), before);

    // Unlock and retry with a fresh ticket
    let retried = issue_and_invoke(&home, scope, "c-retry", "memory_write", update_args);
    assert_eq!(retried["value"]["status"], "updated", "{retried}");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn dsh_late_confirm_cannot_replace_newer_delivery() {
    let base = common::create_temp_dir("dsh-late-confirm");
    let home = base.join("home");
    let dsh_root = home.join(".dsh").join("cuenib");
    init_dsh_root(&dsh_root);
    write_note(&dsh_root.join("global"), "项1", "摘要1", "正文1");
    let scope = json!({ "session": "s-late", "cwd": null, "epoch": "header" });

    let p1 = dsh_call(
        &home,
        None,
        &json!({ "v": 1, "op": "plan", "scope": scope, "messageId": "m-1", "force": false }),
    );
    let d1 = p1["value"]["deliveryId"].as_str().unwrap().to_string();

    write_note(&dsh_root.join("global"), "项2", "摘要2", "正文2");
    let p2 = dsh_call(
        &home,
        None,
        &json!({ "v": 1, "op": "plan", "scope": scope, "messageId": "m-2", "force": false }),
    );
    let d2 = p2["value"]["deliveryId"].as_str().unwrap().to_string();
    assert_ne!(d1, d2);

    // Late confirm for batch 1 must be rejected.
    let c1 = dsh_call(
        &home,
        None,
        &json!({ "v": 1, "op": "confirm", "scope": scope, "messageId": "m-1", "deliveryId": d1 }),
    );
    assert_eq!(c1["value"]["accepted"], json!(false), "{c1}");

    // Confirming batch 2 succeeds.
    let c2 = dsh_call(
        &home,
        None,
        &json!({ "v": 1, "op": "confirm", "scope": scope, "messageId": "m-2", "deliveryId": d2 }),
    );
    assert_eq!(c2["value"]["accepted"], json!(true), "{c2}");

    let _ = fs::remove_dir_all(&base);
}
