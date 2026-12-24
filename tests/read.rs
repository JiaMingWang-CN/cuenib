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

    assert_eq!(id_a, id_sub, "subdir must share repo project id");
    assert_eq!(id_a, id_wt, "linked worktree must share repo project id");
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

    let id_a = resolve_project(std::slice::from_ref(&repo_a), None)
        .unwrap()
        .unwrap();
    let id_b = resolve_project(std::slice::from_ref(&repo_b), None)
        .unwrap()
        .unwrap();

    let proj_a_dir = fx.root_dir().join("projects").join(&id_a);
    let proj_b_dir = fx.root_dir().join("projects").join(&id_b);
    let global_dir = fx.root_dir().join("global");

    write_memory(
        &global_dir,
        "中文偏好",
        "回复语言",
        "使用简体中文回复",
        "所有项目默认使用简体中文。",
    );
    write_memory(
        &proj_a_dir,
        "pkg-mgr",
        "包管理器",
        "项目 A 使用 pnpm",
        "安装依赖请运行 pnpm install。",
    );
    write_memory(
        &proj_b_dir,
        "pkg-mgr-b",
        "包管理器 B",
        "项目 B 使用 npm",
        "安装依赖请运行 npm ci。",
    );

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
    let mut fx2 = Fixture::new("root-version");
    fs::create_dir_all(fx2.root_dir()).unwrap();
    let marker = json!({ "format": "cuenib", "version": 99 }).to_string();
    fs::write(fx2.root_dir().join("cuenib.root.json"), &marker).unwrap();

    let res2 = fx2.call("memory_list", json!({}));
    assert_eq!(res2["isError"], json!(true));
    assert_eq!(res2["code"], "ROOT_CONFLICT");
    assert_eq!(
        fs::read_to_string(fx2.root_dir().join("cuenib.root.json")).unwrap(),
        marker
    );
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
        "有效条目",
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

    // Reading valid entry succeeds even with corrupt .meta.json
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
