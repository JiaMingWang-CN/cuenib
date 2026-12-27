mod common;

use common::Fixture;
use cuenib::scope::resolve_project;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_git_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init"]);
    git(dir, &["config", "user.email", "test@example.invalid"]);
    git(dir, &["config", "user.name", "Test"]);
    fs::write(dir.join("README.md"), "sample\n").unwrap();
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-m", "init"]);
}

fn write_memory(dir: &Path, id: &str, name: &str, desc: &str, body: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let p = dir.join(format!("{id}.md"));
    let content = format!("---\nname: \"{name}\"\ndescription: \"{desc}\"\n---\n\n{body}\n");
    fs::write(&p, content).unwrap();
    p
}

#[test]
fn git_worktree_subdir_clone_nested_and_ambiguity_scopes() {
    let fx = Fixture::new("scopes");
    let repo_a = fx.base_dir.join("repo-a");
    let repo_b = fx.base_dir.join("repo-b");
    let plain = fx.base_dir.join("plain-dir");
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);
    fs::create_dir_all(&plain).unwrap();

    // Subdirectory of repo A
    let subdir_a = repo_a.join("packages").join("app");
    fs::create_dir_all(&subdir_a).unwrap();

    // Linked worktree of repo A
    let wt_a = fx.base_dir.join("repo-a-wt");
    git(
        &repo_a,
        &["worktree", "add", "-b", "feat-wt", wt_a.to_str().unwrap()],
    );

    // Nested independent git repo inside repo A
    let nested = repo_a.join("vendor").join("nested-repo");
    init_git_repo(&nested);

    let id_a = resolve_project(std::slice::from_ref(&repo_a), None)
        .unwrap()
        .unwrap();
    let id_sub = resolve_project(&[subdir_a], None).unwrap().unwrap();
    let id_wt = resolve_project(&[wt_a], None).unwrap().unwrap();
    let id_b = resolve_project(&[repo_b], None).unwrap().unwrap();
    let id_nested = resolve_project(&[nested], None).unwrap().unwrap();
    let id_plain = resolve_project(&[plain], None).unwrap().unwrap();

    assert_ne!(id_a, id_sub);
    assert_ne!(id_a, id_wt);
    assert_ne!(id_a, id_b, "independent repos must isolate");
    assert_ne!(id_a, id_nested, "nested repo must isolate");
    assert_ne!(id_a, id_plain, "plain dir must isolate");

    // Empty roots => global only (None)
    assert_eq!(resolve_project(&[], None).unwrap(), None);

    // Multi-root ambiguity => global only (None)
    let ambiguous = resolve_project(
        &[fx.base_dir.join("repo-a"), fx.base_dir.join("repo-b")],
        None,
    )
    .unwrap();
    assert_eq!(ambiguous, None);

    // Resolving ambiguity requires host providing a single active root
    let resolved = resolve_project(
        &[fx.base_dir.join("repo-a"), fx.base_dir.join("repo-b")],
        Some(&fx.base_dir.join("repo-a")),
    )
    .unwrap();
    assert_eq!(resolved, Some(id_a));
}

#[test]
fn scope_isolation_switch_denies_old_project_and_root_conflict() {
    let mut fx = Fixture::new("scope-switch");
    let repo_a = fx.base_dir.join("repo-a");
    let repo_b = fx.base_dir.join("repo-b");
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);

    // Initialize store via repo A
    let init_list = fx.call_bound(
        "sess-s",
        std::slice::from_ref(&repo_a),
        "memory_list",
        json!({}),
    );
    assert_ne!(init_list["isError"], json!(true), "{init_list}");

    write_memory(
        &fx.root_dir().join("global"),
        "中文偏好",
        "中文偏好",
        "使用简体中文回复",
        "所有项目默认使用简体中文。",
    );
    for (root, name, body) in [
        (&repo_a, "pkg-mgr", "安装依赖请运行 pnpm install。"),
        (&repo_b, "pkg-mgr-b", "安装依赖请运行 npm ci。"),
    ] {
        let result=fx.call_bound("setup",std::slice::from_ref(root),"memory_write",json!({
            "scope":"project","id":name,"expectAbsent":true,"note":{"name":name,"description":"安装依赖","body":body}
        }));
        assert_eq!(result["status"], "created", "{result}");
    }
    // Repo A sees global + A, not B
    let list_a = fx.call_bound(
        "sess-s",
        std::slice::from_ref(&repo_a),
        "memory_list",
        json!({}),
    );
    let ids_a: Vec<&str> = list_a["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert!(ids_a.contains(&"中文偏好"), "missing global: {ids_a:?}");
    assert!(ids_a.contains(&"pkg-mgr"), "missing proj A: {ids_a:?}");
    assert!(!ids_a.contains(&"pkg-mgr-b"), "leaked proj B: {ids_a:?}");

    // Read returns body + revision
    let read_a = fx.call_bound(
        "sess-s",
        std::slice::from_ref(&repo_a),
        "memory_read",
        json!({ "scope": "project", "id": "pkg-mgr" }),
    );
    assert_ne!(read_a["isError"], json!(true), "{read_a}");
    assert!(read_a["body"].as_str().unwrap().contains("pnpm install"));
    assert_eq!(read_a["revision"].as_str().unwrap().len(), 64);

    // memory_list must never include body
    for item in list_a["items"].as_array().unwrap() {
        assert!(item.get("body").is_none(), "list leaked body: {item}");
    }

    // Switch session to Repo B => Repo B must not see A's memory
    let list_b = fx.call_bound(
        "sess-s",
        std::slice::from_ref(&repo_b),
        "memory_list",
        json!({}),
    );
    let ids_b: Vec<&str> = list_b["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert!(ids_b.contains(&"pkg-mgr-b"));
    assert!(!ids_b.contains(&"pkg-mgr"));

    // Ambiguous multi-root session: project scope must return SCOPE_DENIED
    let old_read = fx.call_bound(
        "sess-s",
        &[repo_a, repo_b],
        "memory_read",
        json!({ "scope": "project", "id": "pkg-mgr" }),
    );
    assert_eq!(old_read["isError"], json!(true));
    assert_eq!(old_read["code"], "SCOPE_DENIED");
}

#[test]
fn root_conflict_rejects_unknown_dir_and_unknown_version() {
    // 1. Unknown non-empty directory without marker
    let mut fx1 = Fixture::new("root-unknown");
    fs::create_dir_all(fx1.root_dir()).unwrap();
    fs::write(fx1.root_dir().join("legacy.txt"), "do not touch").unwrap();

    let res1 = fx1.call("memory_list", json!({}));
    assert_eq!(res1["isError"], json!(true));
    assert_eq!(res1["code"], "ROOT_CONFLICT");
    assert_eq!(
        fs::read_to_string(fx1.root_dir().join("legacy.txt")).unwrap(),
        "do not touch"
    );

    // 2. Unknown marker version must not be overwritten
    for version in [1, 99] {
        let mut fx2 = Fixture::new("root-version");
        fs::create_dir_all(fx2.root_dir()).unwrap();
        let marker = json!({ "format": "cuenib", "version": version }).to_string();
        fs::write(fx2.root_dir().join("cuenib.root.json"), &marker).unwrap();

        let res2 = fx2.call("memory_list", json!({}));
        assert_eq!(res2["isError"], json!(true));
        assert_eq!(res2["code"], "ROOT_CONFLICT");
        assert_eq!(
            fs::read_to_string(fx2.root_dir().join("cuenib.root.json")).unwrap(),
            marker
        );
    }
}

#[test]
fn rejects_special_paths_junctions_corrupt_and_sensitive_files() {
    let mut fx = Fixture::new("read-safety");
    let ws = fx.workspace_dir.clone();
    let init = fx.call_bound(
        "sess-r",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );
    assert_ne!(init["isError"], json!(true));

    let global_dir = fx.root_dir().join("global");
    // Valid entry
    write_memory(
        &global_dir,
        "valid-note",
        "valid-note",
        "简单描述",
        "正常正文。",
    );
    // Corrupt YAML (missing description)
    let corrupt_path = global_dir.join("bad-yaml.md");
    fs::write(&corrupt_path, "---\nname: \"缺摘要\"\n---\n\nbody\n").unwrap();
    // Extra unknown YAML field
    let extra_path = global_dir.join("extra-field.md");
    fs::write(
        &extra_path,
        "---\nname: \"多字段\"\ndescription: \"测试\"\nauthor: \"alice\"\n---\n\nbody\n",
    )
    .unwrap();
    // Sensitive content (private key marker)
    let secret_path = global_dir.join("secret-note.md");
    write_memory(
        &global_dir,
        "secret-note",
        "密钥",
        "含密钥",
        "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
    );
    // Dangerous bidi control character
    write_memory(
        &global_dir,
        "bidi-note",
        "控制符",
        "测试\u{202E}反转",
        "正常正文",
    );

    // NTFS directory junction inside global pointing to outside secret folder
    let outside = fx.base_dir.join("outside-secret");
    fs::create_dir_all(&outside).unwrap();
    write_memory(&outside, "escaped", "越界", "不应读到", "TOP_SECRET_DATA");
    let junc = global_dir.join("escape-junc");
    let mklink = Command::new("cmd")
        .args([
            "/c",
            "mklink",
            "/J",
            junc.to_str().unwrap(),
            outside.to_str().unwrap(),
        ])
        .output()
        .expect("create junction");
    assert!(mklink.status.success(), "mklink /J failed");

    // Corrupt meta cache must not block reads
    fs::write(global_dir.join(".meta.json"), "{not-valid-json").unwrap();

    let list = fx.call_bound(
        "sess-r",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );
    assert_ne!(list["isError"], json!(true), "{list}");
    let ids: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["valid-note"], "unexpected listed ids: {ids:?}");
    // Corrupt files remain preserved on disk
    assert!(corrupt_path.is_file());
    assert!(extra_path.is_file());
    assert!(secret_path.is_file());
    // Diagnostics present without leaking secret body
    let list_text = list.to_string();
    assert!(!list_text.contains("TOP_SECRET_DATA"));
    assert!(!list_text.contains("BEGIN PRIVATE KEY"));

    // Path traversal, reserved device name, ADS, junction escape
    for bad_id in ["../secret", "CON", "NUL", "COM1", "foo:ads", "a\\b", "a/b"] {
        let r = fx.call_bound(
            "sess-r",
            std::slice::from_ref(&ws),
            "memory_read",
            json!({ "scope": "global", "id": bad_id }),
        );
        assert_eq!(r["isError"], json!(true), "id {bad_id} should fail: {r}");
        assert_eq!(r["code"], "INVALID_INPUT", "id {bad_id}: {r}");
    }

    assert!(
        list["diagnostics"]
            .as_array()
            .is_some_and(|d| d.iter().any(|x| x["code"] == "META_UNAVAILABLE")),
        "expected META_UNAVAILABLE diagnostic on corrupt cache: {list}"
    );
    // Reading valid entry succeeds even with corrupt .meta.json (rebuilt by scan)
    let ok_read = fx.call_bound(
        "sess-r",
        &[ws],
        "memory_read",
        json!({ "scope": "global", "id": "valid-note" }),
    );
    assert_ne!(ok_read["isError"], json!(true), "{ok_read}");
    assert_eq!(ok_read["body"], "正常正文。");

    let _ = fs::remove_dir(&junc);
}

#[test]
fn reader_does_not_publish_partial_catalog() {
    let mut fx = Fixture::new("partial-cat");
    let ws = fx.base_dir.join("ws");
    fs::create_dir_all(&ws).unwrap();

    // Seed both global and project entries and confirm initial catalog.
    let g_create = fx.call_bound(
        "s-pc",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "g-note",
            "expectAbsent": true,
            "note": { "name": "g-note", "description": "g desc", "body": "g body" }
        }),
    );
    assert_eq!(g_create["status"], "created", "{g_create}");
    let p_create = fx.call_bound(
        "s-pc",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "project",
            "id": "p-note",
            "expectAbsent": true,
            "note": { "name": "p-note", "description": "p desc", "body": "p body" }
        }),
    );
    assert_eq!(p_create["status"], "created", "{p_create}");

    let init_hook = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "s-pc",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0,
        "initialNumSteps": 1
    }));
    let init_msg = init_hook["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(
        init_msg.contains("g-note") && init_msg.contains("p-note"),
        "{init_msg}"
    );

    let proj_id = resolve_project(std::slice::from_ref(&ws), None)
        .unwrap()
        .unwrap();
    let proj_dir = cuenib::catalog::scope_dir(
        &fx.root_dir(),
        Some(&proj_id),
        cuenib::contracts::Scope::Project,
    )
    .unwrap();
    let global_dir = fx.root_dir().join("global");
    let proj_lock_path = proj_dir.join(".lock");
    let global_lock_path = global_dir.join(".lock");

    // 1. Holding a shared lock allows another reader, while blocking writer.
    let shared_lock = common::TestFileLock::acquire_shared(&proj_lock_path);
    let r_ok = fx.call_bound(
        "s-pc",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "project", "id": "p-note" }),
    );
    assert_eq!(r_ok["body"], "p body", "{r_ok}");
    drop(shared_lock);

    // 2. Holding exclusive lock on project causes explicit list/read IO_ERROR and auto-delivery notice.
    let ex_lock = common::TestFileLock::acquire_exclusive(&proj_lock_path);
    let list_err = fx.call_bound("s-pc", std::slice::from_ref(&ws), "memory_list", json!({}));
    assert_eq!(list_err["isError"], json!(true), "{list_err}");
    assert_eq!(list_err["code"], "IO_ERROR", "{list_err}");

    let read_err = fx.call_bound(
        "s-pc",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "project", "id": "p-note" }),
    );
    assert_eq!(read_err["isError"], json!(true), "{read_err}");
    assert_eq!(read_err["code"], "IO_ERROR", "{read_err}");

    let state_path = cuenib::host::session_state_path(&fx.root_dir(), "s-pc");
    let state_before: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();

    let (hook_opt, _elapsed) = common::run_exe_with_timeout(
        &["hook"],
        &fx.home_dir,
        None,
        &json!({
            "hookEventName": "PreInvocation",
            "conversationId": "s-pc",
            "workspacePaths": [ws.to_string_lossy()],
            "invocationNum": 0,
            "initialNumSteps": 2
        }),
        std::time::Duration::from_secs(10),
    );
    let hook_out = hook_opt.expect("hook must exit within 10s");
    assert!(hook_out.status.success());
    let hook_json: serde_json::Value = serde_json::from_slice(&hook_out.stdout).unwrap();
    let msg = hook_json["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(
        msg.starts_with("Cuenib 记忆目录暂不可用（IO_ERROR）"),
        "{msg}"
    );
    let state_after: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(
        state_after["deliveredEntries"],
        state_before["deliveredEntries"]
    );
    drop(ex_lock);

    // 3. Staged contention across global (~2.8s), project (~2.8s), and session (held)
    // must still finish under 10s total due to the shared 8s request budget.
    let key = cuenib::host::sha256_hex("s-pc-staged".as_bytes());
    let sess_lock_path = fx
        .root_dir()
        .join("runtime")
        .join("agy")
        .join("sessions")
        .join(format!("{}.lock", &key[..32]));
    let g_lock = common::TestFileLock::acquire_exclusive(&global_lock_path);
    let p_lock = common::TestFileLock::acquire_exclusive(&proj_lock_path);
    let s_lock = common::TestFileLock::acquire_exclusive(&sess_lock_path);

    let g_rel = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(2600));
        drop(g_lock);
    });
    let p_rel = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(5200));
        drop(p_lock);
    });
    let (staged_opt, staged_elapsed) = common::run_exe_with_timeout(
        &["hook"],
        &fx.home_dir,
        None,
        &json!({
            "hookEventName": "PreInvocation",
            "conversationId": "s-pc-staged",
            "workspacePaths": [ws.to_string_lossy()],
            "invocationNum": 0,
            "initialNumSteps": 1
        }),
        std::time::Duration::from_secs(10),
    );
    let _ = g_rel.join();
    let _ = p_rel.join();
    drop(s_lock);

    let staged_out = staged_opt.expect("staged contention must exit within 10s");
    assert!(staged_out.status.success());
    assert!(
        staged_elapsed < std::time::Duration::from_secs(10),
        "staged elapsed too high: {staged_elapsed:?}"
    );
    let staged_json: serde_json::Value = serde_json::from_slice(&staged_out.stdout).unwrap();
    let staged_msg = staged_json["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(
        staged_msg.starts_with("Cuenib 记忆目录暂不可用（IO_ERROR）"),
        "{staged_msg}"
    );
}

struct AclGuard {
    target: std::path::PathBuf,
    rule_user: String,
}

impl Drop for AclGuard {
    fn drop(&mut self) {
        let _ = Command::new("icacls")
            .args([self.target.to_str().unwrap(), "/remove:d", &self.rule_user])
            .output();
    }
}

#[test]
fn readonly_never_bypasses_busy_lock() {
    let mut fx = Fixture::new("ro-lock");
    let ws = fx.base_dir.join("ws-uncreated");
    fs::create_dir_all(&ws).unwrap();

    // Nonexistent project scope lists empty and reads NOT_FOUND without creating dirs.
    let list_empty = fx.call_bound("s-ro", std::slice::from_ref(&ws), "memory_list", json!({}));
    assert_eq!(list_empty["items"], json!([]), "{list_empty}");
    let read_missing = fx.call_bound(
        "s-ro",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "project", "id": "nope" }),
    );
    assert_eq!(read_missing["code"], "NOT_FOUND", "{read_missing}");
    let projects_dir = fx.root_dir().join("projects");
    let proj_count = fs::read_dir(&projects_dir)
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    assert_eq!(proj_count, 0, "read must not create project directory");

    let global_dir = fx.root_dir().join("global");
    let created = fx.call_bound(
        "s-ro",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "ro-item",
            "expectAbsent": true,
            "note": { "name": "ro-item", "description": "desc", "body": "body" }
        }),
    );
    assert_eq!(created["status"], "created", "{created}");

    let whoami = Command::new("whoami").output().expect("whoami");
    let user = String::from_utf8_lossy(&whoami.stdout).trim().to_string();
    let lock_path = global_dir.join(".lock");

    // 1. Existing readable .lock in a dir denying file creation still supports shared read.
    let acl_dir = AclGuard {
        target: global_dir.clone(),
        rule_user: user.clone(),
    };
    let deny_dir = Command::new("icacls")
        .args([
            global_dir.to_str().unwrap(),
            "/deny",
            &format!("{user}:(WD,AD)"),
        ])
        .output()
        .expect("icacls deny dir");
    assert!(deny_dir.status.success(), "{deny_dir:?}");

    let r_with_lock = fx.call_bound(
        "s-ro",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": "ro-item" }),
    );
    assert_eq!(r_with_lock["body"], "body", "{r_with_lock}");
    assert!(
        r_with_lock.get("warnings").is_none(),
        "readable .lock should not emit UNLOCKED_READ: {r_with_lock}"
    );
    drop(acl_dir);

    // 2. Absent .lock in a dir denying creation -> explicit emits UNLOCKED_READ, auto-delivery degrades.
    let _ = fs::remove_file(&lock_path);
    let acl_dir2 = AclGuard {
        target: global_dir.clone(),
        rule_user: user.clone(),
    };
    let deny_dir2 = Command::new("icacls")
        .args([
            global_dir.to_str().unwrap(),
            "/deny",
            &format!("{user}:(WD,AD)"),
        ])
        .output()
        .expect("icacls deny dir2");
    assert!(deny_dir2.status.success(), "{deny_dir2:?}");

    let list_ro = fx.call_bound("s-ro", std::slice::from_ref(&ws), "memory_list", json!({}));
    assert!(
        list_ro["diagnostics"]
            .as_array()
            .is_some_and(|d| d.iter().any(|x| x["code"] == "UNLOCKED_READ")),
        "expected UNLOCKED_READ diagnostic: {list_ro}"
    );
    let read_ro = fx.call_bound(
        "s-ro",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": "ro-item" }),
    );
    assert_eq!(read_ro["body"], "body", "{read_ro}");
    assert!(
        read_ro["warnings"].as_array().is_some_and(|w| w
            .iter()
            .any(|x| x.as_str().unwrap_or("").starts_with("UNLOCKED_READ"))),
        "expected UNLOCKED_READ warning: {read_ro}"
    );

    let hook_ro = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "s-ro-auto",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0
    }));
    let hook_msg = hook_ro["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(
        hook_msg.starts_with("Cuenib 记忆目录暂不可用（IO_ERROR）"),
        "{hook_msg}"
    );
    drop(acl_dir2);

    // 3. Existing unreadable .lock must NEVER be bypassed!
    let _ = fs::write(&lock_path, b"");
    let acl_lock = AclGuard {
        target: lock_path.clone(),
        rule_user: user.clone(),
    };
    let deny_lock = Command::new("icacls")
        .args([
            lock_path.to_str().unwrap(),
            "/deny",
            &format!("{user}:(R,W)"),
        ])
        .output()
        .expect("icacls deny lock");
    assert!(deny_lock.status.success(), "{deny_lock:?}");

    let list_denied = fx.call_bound("s-ro", std::slice::from_ref(&ws), "memory_list", json!({}));
    assert_eq!(list_denied["isError"], json!(true), "{list_denied}");
    assert_eq!(list_denied["code"], "IO_ERROR", "{list_denied}");
    drop(acl_lock);
}

#[test]
fn scan_io_error_degrades_delivery_without_false_deletion() {
    let mut fx = Fixture::new("scan-io-err");
    let ws = fx.workspace_dir.clone();
    let created = fx.call_bound(
        "s-scan-init",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "keep-me",
            "expectAbsent": true,
            "note": {
                "name": "keep-me",
                "description": "must survive scan errors",
                "body": "preserved body"
            }
        }),
    );
    assert_eq!(created["status"], "created", "{created}");

    // First PreInvocation confirms catalog containing `keep-me`.
    let initial = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "s-scan-err",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0
    }));
    let init_msg = initial["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(init_msg.contains("keep-me"), "{init_msg}");

    let whoami = Command::new("whoami").output().expect("whoami");
    let user = String::from_utf8_lossy(&whoami.stdout).trim().to_string();
    let global_dir = fx.root_dir().join("global");
    let note_path = global_dir.join("keep-me.md");

    // 1. Unreadable memory file: auto-delivery degrades to IO_ERROR; explicit list reports IO_ERROR.
    let acl_file = AclGuard {
        target: note_path.clone(),
        rule_user: user.clone(),
    };
    let deny_file = Command::new("icacls")
        .args([
            note_path.to_str().unwrap(),
            "/deny",
            &format!("{user}:(R,RA)"),
        ])
        .output()
        .expect("icacls deny file");
    assert!(deny_file.status.success(), "{deny_file:?}");

    let hook_file_err = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "s-scan-err",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0
    }));
    let file_err_msg = hook_file_err["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(
        file_err_msg.starts_with("Cuenib 记忆目录暂不可用（IO_ERROR）"),
        "expected IO_ERROR degradation for unreadable file: {file_err_msg}"
    );

    let list_file_err = fx.call_bound(
        "s-scan-list",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );
    assert!(
        list_file_err["diagnostics"]
            .as_array()
            .is_some_and(|d| d.iter().any(|x| x["code"] == "IO_ERROR")),
        "expected IO_ERROR diagnostic for unreadable file: {list_file_err}"
    );
    drop(acl_file);

    // After permissions return, baseline is still intact and keep-me is listed cleanly.
    let list_after_file = fx.call_bound(
        "s-scan-list",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );
    assert!(
        list_after_file["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|x| x["id"] == "keep-me")),
        "expected keep-me restored in list: {list_after_file}"
    );
    let hook_after_file = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "s-scan-err",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0
    }));
    assert_eq!(
        hook_after_file,
        json!({}),
        "expected confirmed baseline preserved after transient file IO_ERROR: {hook_after_file}"
    );

    // 2. Unreadable scope directory: auto-delivery degrades to IO_ERROR; explicit list reports IO_ERROR.
    let acl_dir = AclGuard {
        target: global_dir.clone(),
        rule_user: user.clone(),
    };
    let deny_dir = Command::new("icacls")
        .args([
            global_dir.to_str().unwrap(),
            "/deny",
            &format!("{user}:(RD)"),
        ])
        .output()
        .expect("icacls deny dir");
    assert!(deny_dir.status.success(), "{deny_dir:?}");

    let hook_dir_err = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "s-scan-err",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0
    }));
    let dir_err_msg = hook_dir_err["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(
        dir_err_msg.starts_with("Cuenib 记忆目录暂不可用（IO_ERROR）"),
        "expected IO_ERROR degradation for unreadable dir: {dir_err_msg}"
    );

    let list_dir_err = fx.call_bound(
        "s-scan-list",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );
    assert!(
        list_dir_err["diagnostics"]
            .as_array()
            .is_some_and(|d| d.iter().any(|x| x["code"] == "IO_ERROR")),
        "expected IO_ERROR diagnostic for unreadable dir: {list_dir_err}"
    );
    drop(acl_dir);

    let hook_after_dir = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "s-scan-err",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0
    }));
    assert_eq!(
        hook_after_dir,
        json!({}),
        "expected confirmed baseline preserved after transient dir IO_ERROR: {hook_after_dir}"
    );
}
