mod common;

use common::Fixture;
use serde_json::json;
use std::fs;

#[test]
fn soft_forget_two_versions_distinct_trash_ids_restore_and_exists_conflict() {
    let mut fx = Fixture::new("trash-flow");
    let ws = fx.workspace_dir.clone();

    // Create v1
    let c1 = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "约定",
            "expectAbsent": true,
            "note": {
                "name": "约定",
                "description": "版本 1",
                "body": "内容版本一。"
            }
        }),
    );
    let rev1 = c1["revision"].as_str().unwrap().to_string();

    // Soft forget v1
    let f1 = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_forget",
        json!({
            "scope": "global",
            "id": "约定",
            "base": rev1,
            "reason": "替换为新版本"
        }),
    );
    assert_ne!(f1["isError"], json!(true), "{f1}");
    assert_eq!(f1["permanent"], json!(false));
    let trash_id_1 = f1["trashId"].as_str().unwrap().to_string();

    // Immediately disappears from active catalog
    let active_after_f1 = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );
    assert!(
        active_after_f1["items"].as_array().unwrap().is_empty(),
        "soft-deleted item still visible: {active_after_f1}"
    );

    // Create v2 with same ID
    let c2 = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "约定",
            "expectAbsent": true,
            "note": {
                "name": "约定",
                "description": "版本 2",
                "body": "内容版本二。"
            }
        }),
    );
    let rev2 = c2["revision"].as_str().unwrap().to_string();

    // Soft forget v2
    let f2 = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_forget",
        json!({
            "scope": "global",
            "id": "约定",
            "base": rev2,
            "reason": "二次归档"
        }),
    );
    assert_ne!(f2["isError"], json!(true), "{f2}");
    let trash_id_2 = f2["trashId"].as_str().unwrap().to_string();
    assert_ne!(trash_id_1, trash_id_2);

    // Trash lists both versions with distinct trashIds
    let trash_list = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({ "trash": true }),
    );
    assert_ne!(trash_list["isError"], json!(true), "{trash_list}");
    let t_ids: Vec<&str> = trash_list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["trashId"].as_str().unwrap())
        .collect();
    assert_eq!(t_ids.len(), 2, "expected 2 trash versions: {trash_list}");
    assert!(t_ids.contains(&trash_id_1.as_str()));
    assert!(t_ids.contains(&trash_id_2.as_str()));

    // Read both trash versions independently
    let r_t1 = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": trash_id_1, "trash": true }),
    );
    let r_t2 = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": trash_id_2, "trash": true }),
    );
    assert_eq!(r_t1["body"], "内容版本一。");
    assert_eq!(r_t2["body"], "内容版本二。");
    let t1_rev = r_t1["revision"].as_str().unwrap().to_string();
    let t2_rev = r_t2["revision"].as_str().unwrap().to_string();

    // Restore must target specific trashId (not original id)
    let guess = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_restore",
        json!({
            "scope": "global",
            "id": "约定",
            "base": t1_rev,
            "reason": "错误猜测"
        }),
    );
    assert_eq!(guess["isError"], json!(true));
    assert_eq!(guess["code"], "PRECONDITION_REQUIRED");

    // Restore v1 succeeds and becomes visible again
    let restored1 = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_restore",
        json!({
            "scope": "global",
            "id": trash_id_1,
            "base": t1_rev,
            "reason": "恢复版本 1"
        }),
    );
    assert_ne!(restored1["isError"], json!(true), "{restored1}");
    assert_eq!(restored1["id"], "约定");
    let meta_path = fx.root_dir().join("global/.trash/.trash-meta.json");
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(meta_path).unwrap()).unwrap();
    assert!(metadata.get(&trash_id_1).is_none(), "{metadata}");
    assert!(metadata.get(&trash_id_2).is_some(), "{metadata}");

    // Restoring v2 when active 'conv' exists returns EXISTS and preserves trash v2
    let exists_err = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_restore",
        json!({
            "scope": "global",
            "id": trash_id_2,
            "base": t2_rev,
            "reason": "尝试覆盖恢复"
        }),
    );
    assert_eq!(exists_err["isError"], json!(true));
    assert_eq!(exists_err["code"], "EXISTS");
    let still_t2 = fx.call_bound(
        "sess-t",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": trash_id_2, "trash": true }),
    );
    assert_eq!(still_t2["body"], "内容版本二。");
}

#[test]
fn permanent_delete_wildcards_empty_reason_merge_partial_and_host_policy() {
    let mut fx = Fixture::new("trash-policy");
    let ws = fx.workspace_dir.clone();

    // Wildcard and empty reason rejected
    let wild = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_forget",
        json!({
            "scope": "global",
            "id": "*",
            "base": "deadbeef",
            "reason": "批量删除",
            "permanent": true
        }),
    );
    assert_eq!(wild["isError"], json!(true));
    assert_eq!(wild["code"], "INVALID_INPUT");

    // PreToolUse must never emit allow or force_ask for permanent delete
    let hook_perm = fx.pre_tool_use(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_forget",
        &json!({
            "scope": "global",
            "id": "来源",
            "base": "abc",
            "reason": "永久删除测试",
            "permanent": true
        }),
    );
    assert!(hook_perm.get("decision").is_none());
    assert!(hook_perm.get("force_ask").is_none());

    // Create two entries for merge scenario
    let src = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "来源",
            "expectAbsent": true,
            "note": {
                "name": "来源",
                "description": "待合并来源",
                "body": "来源细节。"
            }
        }),
    );
    let src_rev = src["revision"].as_str().unwrap().to_string();

    let empty_reason = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_forget",
        json!({
            "scope": "global",
            "id": "来源",
            "base": src_rev,
            "reason": "   "
        }),
    );
    assert_eq!(empty_reason["isError"], json!(true));
    assert_eq!(empty_reason["code"], "INVALID_INPUT");

    // Simulate merge: save target first, then external edit mutates source -> soft delete returns CONFLICT
    let _target = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "global",
            "id": "目标",
            "expectAbsent": true,
            "note": {
                "name": "目标",
                "description": "合并后目标",
                "body": "目标 + 来源细节。"
            }
        }),
    );
    let src_path = fx.root_dir().join("global").join("来源.md");
    fs::write(
        &src_path,
        "---\nname: \"来源\"\ndescription: \"外部更新\"\n---\n\n来源新补充。\n",
    )
    .unwrap();
    let conflict = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_forget",
        json!({
            "scope": "global",
            "id": "来源",
            "base": src_rev,
            "reason": "合并后软移除"
        }),
    );
    assert_eq!(conflict["isError"], json!(true));
    assert_eq!(conflict["code"], "CONFLICT");
    // Both target and updated source remain intact
    assert!(fx.root_dir().join("global").join("目标.md").is_file());
    assert!(src_path.is_file());

    // Permanent delete of temp test file after reading latest
    let latest_src = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": "来源" }),
    );
    let latest_rev = latest_src["revision"].as_str().unwrap().to_string();
    let perm = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_forget",
        json!({
            "scope": "global",
            "id": "来源",
            "base": latest_rev,
            "reason": "用户明确要求永久删除此测试条目",
            "permanent": true
        }),
    );
    assert_ne!(perm["isError"], json!(true), "{perm}");
    assert_eq!(perm["permanent"], json!(true));
    assert!(!src_path.exists());

    // Permanent purge of a specific trash entry only deletes that entry
    let dst_read = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": "目标" }),
    );
    let dst_rev = dst_read["revision"].as_str().unwrap().to_string();
    let dst_soft = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_forget",
        json!({
            "scope": "global",
            "id": "目标",
            "base": dst_rev,
            "reason": "移入回收站后测试精确清除"
        }),
    );
    let dst_trash_id = dst_soft["trashId"].as_str().unwrap().to_string();
    let read_trash = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": dst_trash_id, "trash": true }),
    );
    let trash_rev = read_trash["revision"].as_str().unwrap().to_string();
    let purge_trash = fx.call_bound(
        "sess-p",
        std::slice::from_ref(&ws),
        "memory_forget",
        json!({
            "scope": "global",
            "id": dst_trash_id,
            "base": trash_rev,
            "reason": "精确永久清除该回收条目",
            "trash": true,
            "permanent": true
        }),
    );
    assert_ne!(purge_trash["isError"], json!(true), "{purge_trash}");
    assert_eq!(purge_trash["permanent"], json!(true));
    let meta_path = fx.root_dir().join("global/.trash/.trash-meta.json");
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(meta_path).unwrap()).unwrap();
    assert!(metadata.get(&dst_trash_id).is_none(), "{metadata}");

    // No-project / ambiguous multi-root session denies project forget/restore with SCOPE_DENIED
    let ws2 = fx.base_dir.join("ws-other");
    fs::create_dir_all(&ws2).unwrap();
    let denied_forget = fx.call_bound(
        "sess-p",
        &[ws.clone(), ws2.clone()],
        "memory_forget",
        json!({
            "scope": "project",
            "id": "any-id",
            "base": "deadbeef",
            "reason": "歧义域拒绝测试"
        }),
    );
    assert_eq!(denied_forget["isError"], json!(true));
    assert_eq!(denied_forget["code"], "SCOPE_DENIED");
    let denied_restore = fx.call_bound(
        "sess-p",
        &[ws, ws2],
        "memory_restore",
        json!({
            "scope": "project",
            "id": "any-id__1-abcd",
            "base": "deadbeef",
            "reason": "歧义域拒绝测试"
        }),
    );
    assert_eq!(denied_restore["isError"], json!(true));
    assert_eq!(denied_restore["code"], "SCOPE_DENIED");
}

#[test]
fn soft_forget_preserves_original_when_trash_metadata_cannot_be_loaded() {
    use std::os::windows::fs::OpenOptionsExt;

    let mut fx = Fixture::new("trash-meta-preflight");
    let ws = fx.workspace_dir.clone();
    let scope = std::slice::from_ref(&ws);
    let created = fx.call_bound(
        "sess-meta",
        scope,
        "memory_write",
        json!({
            "scope": "global", "id": "example", "expectAbsent": true,
            "note": { "name": "example", "description": "Example", "body": "Keep this." }
        }),
    );
    let active = fx.root_dir().join("global/example.md");
    let original = fs::read(&active).unwrap();
    let trash = fx.root_dir().join("global/.trash");
    fs::create_dir(&trash).unwrap();
    let path = trash.join(".trash-meta.json");
    for (metadata, locked, expected_code) in [
        (b"{broken".as_slice(), false, "CORRUPT_FILE"),
        (b"{}".as_slice(), true, "IO_ERROR"),
    ] {
        fs::write(&path, metadata).unwrap();
        let lock = locked.then(|| {
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&path)
                .unwrap()
        });
        let result = fx.call_bound(
            "sess-meta",
            scope,
            "memory_forget",
            json!({
                "scope": "global", "id": "example", "base": created["revision"],
                "reason": "Move to trash."
            }),
        );
        drop(lock);
        assert_eq!(result["code"], expected_code, "{result}");
        assert_eq!(fs::read(&active).unwrap(), original);
        assert_eq!(fs::read(&path).unwrap(), metadata);
        assert_eq!(fs::read_dir(&trash).unwrap().count(), 1);
    }
}

#[test]
fn trash_metadata_failure_after_restore_keeps_committed_entry_and_warns() {
    let mut fx = Fixture::new("trash-restore-warning");
    let ws = fx.workspace_dir.clone();
    let scope = std::slice::from_ref(&ws);
    let created = fx.call_bound(
        "sess-meta",
        scope,
        "memory_write",
        json!({
            "scope": "global", "id": "restore-me", "expectAbsent": true,
            "note": { "name": "restore-me", "description": "Example", "body": "Keep this." }
        }),
    );
    let trashed = fx.call_bound(
        "sess-meta",
        scope,
        "memory_forget",
        json!({
            "scope": "global", "id": "restore-me", "base": created["revision"], "reason": "Move."
        }),
    );
    let trash_id = trashed["trashId"].as_str().unwrap();
    let read = fx.call_bound(
        "sess-meta",
        scope,
        "memory_read",
        json!({
            "scope": "global", "id": trash_id, "trash": true
        }),
    );
    let dir = fx.root_dir().join("global");
    let path = dir.join(".trash/.trash-meta.json");
    fs::write(&path, b"{broken").unwrap();
    let outcome = fx.call_bound(
        "sess-meta",
        scope,
        "memory_restore",
        json!({
            "scope": "global", "id": trash_id, "base": read["revision"], "reason": "Restore."
        }),
    );
    assert_eq!(outcome["id"], "restore-me", "{outcome}");
    assert!(
        outcome["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| { warning.as_str().unwrap().starts_with("META_NOT_SYNCED") }),
        "{outcome}"
    );
    assert!(dir.join("restore-me.md").is_file());
    assert!(!dir.join(".trash").join(format!("{trash_id}.md")).exists());
    assert_eq!(fs::read(path).unwrap(), b"{broken");
}
