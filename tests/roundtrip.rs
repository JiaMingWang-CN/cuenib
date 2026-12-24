mod common;

use common::Fixture;
use serde_json::json;
use std::fs;
use std::path::Path;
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
    fs::write(dir.join("README.md"), "roundtrip sample\n").unwrap();
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-m", "init"]);
}

#[test]
fn desktop_to_cli_roundtrip_worktree_isolation_merge_trash_and_restore() {
    let mut fx = Fixture::new("roundtrip");
    let repo_a = fx.base_dir.join("repo-a");
    let wt_a = fx.base_dir.join("repo-a-wt");
    let repo_b = fx.base_dir.join("repo-b");
    init_git_repo(&repo_a);
    git(
        &repo_a,
        &["worktree", "add", "-b", "cli-wt", wt_a.to_str().unwrap()],
    );
    init_git_repo(&repo_b);

    // 1. Desktop session saves a global preference and a project correction in Repo A
    let global_write = fx.call_bound(
        "desktop-sess-1",
        std::slice::from_ref(&repo_a),
        "memory_write",
        json!({
            "scope": "global",
            "id": "lang-zh",
            "expectAbsent": true,
            "note": {
                "name": "回复语言",
                "description": "默认使用简体中文",
                "body": "所有回复默认使用简体中文。"
            }
        }),
    );
    assert_ne!(global_write["isError"], json!(true), "{global_write}");

    let proj_write = fx.call_bound(
        "desktop-sess-1",
        std::slice::from_ref(&repo_a),
        "memory_write",
        json!({
            "scope": "project",
            "id": "pkg-manager",
            "expectAbsent": true,
            "note": {
                "name": "包管理器",
                "description": "项目 A 使用 pnpm",
                "body": "安装依赖请运行 pnpm install，禁止使用 npm。"
            }
        }),
    );
    assert_ne!(proj_write["isError"], json!(true), "{proj_write}");

    // 2. New CLI session in linked worktree subdirectory receives catalog and reads body
    let wt_sub = wt_a.join("packages").join("web");
    fs::create_dir_all(&wt_sub).unwrap();
    let pre_inv = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "cli-sess-2",
        "workspacePaths": [wt_sub.to_string_lossy()],
        "invocationNum": 0
    }));
    let injected = pre_inv["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("CLI session should receive catalog");
    assert!(injected.contains("pkg-manager") && injected.contains("lang-zh"));

    let cli_read = fx.call_bound(
        "cli-sess-2",
        std::slice::from_ref(&wt_sub),
        "memory_read",
        json!({ "scope": "project", "id": "pkg-manager" }),
    );
    assert_ne!(cli_read["isError"], json!(true), "{cli_read}");
    assert!(cli_read["body"].as_str().unwrap().contains("pnpm install"));

    // 3. Switch to independent Repo B: Repo A memory invisible, global still visible, old project denied
    let list_b = fx.call_bound(
        "cli-sess-2",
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
    assert!(ids_b.contains(&"lang-zh"));
    assert!(!ids_b.contains(&"pkg-manager"));

    let denied_old = fx.call_bound(
        "cli-sess-2",
        std::slice::from_ref(&repo_b),
        "memory_read",
        json!({ "scope": "project", "id": "pkg-manager" }),
    );
    assert_eq!(denied_old["isError"], json!(true));
    assert_eq!(denied_old["code"], "SCOPE_DENIED");

    // 4. Manual edit -> stale detected -> re-read & merge -> soft forget -> restore
    let proj_id = cuenib::scope::resolve_project(std::slice::from_ref(&repo_a), None)
        .unwrap()
        .unwrap();
    let file_path = fx
        .root_dir()
        .join("projects")
        .join(&proj_id)
        .join("pkg-manager.md");
    fs::write(
        &file_path,
        "---\nname: \"包管理器\"\ndescription: \"项目 A 使用 pnpm\"\n---\n\n安装依赖请运行 pnpm install，脚本使用 pnpm dlx。\n",
    )
    .unwrap();
    let list_stale = fx.call_bound(
        "cli-sess-3",
        std::slice::from_ref(&repo_a),
        "memory_list",
        json!({}),
    );
    let item = list_stale["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "pkg-manager")
        .unwrap();
    assert_eq!(item["summaryStale"], json!(true));

    let latest = fx.call_bound(
        "cli-sess-3",
        std::slice::from_ref(&repo_a),
        "memory_read",
        json!({ "scope": "project", "id": "pkg-manager" }),
    );
    let base = latest["revision"].as_str().unwrap().to_string();
    let merged = fx.call_bound(
        "cli-sess-3",
        std::slice::from_ref(&repo_a),
        "memory_write",
        json!({
            "scope": "project",
            "id": "pkg-manager",
            "base": base,
            "note": {
                "name": "包管理器",
                "description": "项目 A 使用 pnpm install / dlx / exec",
                "body": "安装依赖请运行 pnpm install，临时工具用 pnpm dlx，本地命令用 pnpm exec。"
            }
        }),
    );
    assert_ne!(merged["isError"], json!(true), "{merged}");
    let merged_rev = merged["revision"].as_str().unwrap().to_string();

    let forgotten = fx.call_bound(
        "cli-sess-3",
        std::slice::from_ref(&repo_a),
        "memory_forget",
        json!({
            "scope": "project",
            "id": "pkg-manager",
            "base": merged_rev,
            "reason": "验收软遗忘"
        }),
    );
    assert_ne!(forgotten["isError"], json!(true), "{forgotten}");
    let trash_id = forgotten["trashId"].as_str().unwrap().to_string();

    let read_trash = fx.call_bound(
        "cli-sess-3",
        std::slice::from_ref(&repo_a),
        "memory_read",
        json!({ "scope": "project", "id": trash_id, "trash": true }),
    );
    let trash_rev = read_trash["revision"].as_str().unwrap().to_string();

    let restored = fx.call_bound(
        "cli-sess-3",
        std::slice::from_ref(&repo_a),
        "memory_restore",
        json!({
            "scope": "project",
            "id": trash_id,
            "base": trash_rev,
            "reason": "验收恢复"
        }),
    );
    assert_ne!(restored["isError"], json!(true), "{restored}");
    assert_eq!(restored["id"], "pkg-manager");

    // 5. Simulate plugin install -> upgrade -> uninstall: user memory store stays intact
    let plugin_install = fx.base_dir.join("plugins").join("cuenib");
    fs::create_dir_all(plugin_install.join("bin")).unwrap();
    fs::write(plugin_install.join("plugin.json"), "{}").unwrap();
    // Upgrade overwrite
    fs::write(
        plugin_install.join("plugin.json"),
        "{\"version\":\"0.2.0\"}",
    )
    .unwrap();
    // Uninstall removes plugin dir only
    fs::remove_dir_all(&plugin_install).unwrap();
    assert!(
        file_path.is_file(),
        "uninstalling plugin directory must preserve user memories"
    );
    assert!(
        fs::read_to_string(&file_path)
            .unwrap()
            .contains("pnpm exec")
    );
}

#[test]
fn package_checker_fails_when_exe_or_rules_missing() {
    let fx = Fixture::new("pkg-negative");
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let script = repo_root.join("scripts").join("check-package.ps1");

    for missing in ["bin\\cuenib.exe", "rules\\AGENTS.md"] {
        let stage = fx
            .base_dir
            .join(format!("bad-pkg-{}", missing.replace('\\', "_")));
        fs::create_dir_all(stage.join("bin")).unwrap();
        fs::create_dir_all(stage.join("rules")).unwrap();
        fs::copy(
            repo_root.join("plugin/plugin.json"),
            stage.join("plugin.json"),
        )
        .unwrap();
        fs::copy(
            repo_root.join("plugin/hooks.json"),
            stage.join("hooks.json"),
        )
        .unwrap();
        fs::copy(
            repo_root.join("plugin/mcp_config.json"),
            stage.join("mcp_config.json"),
        )
        .unwrap();
        fs::copy(
            repo_root.join("plugin/rules/AGENTS.md"),
            stage.join("rules/AGENTS.md"),
        )
        .unwrap();
        fs::copy(common::cuenib_exe(), stage.join("bin/cuenib.exe")).unwrap();

        fs::remove_file(stage.join(missing)).unwrap();

        let status = Command::new("pwsh")
            .args([
                "-NoProfile",
                "-File",
                script.to_str().unwrap(),
                "-PluginOut",
                stage.to_str().unwrap(),
                "-SkipCopy",
            ])
            .status()
            .expect("run check-package.ps1");
        assert!(
            !status.success(),
            "check-package.ps1 must fail when {missing} is missing"
        );
    }
}
