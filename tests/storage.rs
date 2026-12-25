mod common;
use common::Fixture;
use serde_json::json;
use std::fs;

#[test]
fn readable_paths_and_rename() {
    let mut fx = Fixture::new("readable");
    let ws = fx.base_dir.join("中文％%：＼").join("agy-memory");
    fs::create_dir_all(&ws).unwrap();
    let roots = std::slice::from_ref(&ws);
    let root = fx.root_dir();
    let mut call = |args| fx.call_bound("session", roots, "memory_write", args);
    let mut data = json!({"scope":"project","id":"bad","expectAbsent":true,"note":{"name":"pnpm偏好","description":"摘要","body":"内容"}});
    assert_eq!(call(data.clone())["code"], "INVALID_INPUT");
    data["id"] = json!("pnpm偏好");
    let first = call(data.clone());
    assert_eq!(first["status"], "created", "{first}");
    data["expectAbsent"] = json!(false);
    data["base"] = first["revision"].clone();
    data["note"]["name"] = json!("包管理器");
    let renamed = call(data.clone());
    assert_eq!(renamed["id"], "包管理器", "{renamed}");
    let folder = cuenib::scope::canonicalize_path(&ws)
        .unwrap()
        .to_str()
        .unwrap()
        .replace('%', "%25")
        .replace('：', "%EF%BC%9A")
        .replace('＼', "%EF%BC%BC")
        .replace(':', "：")
        .replace('\\', "＼");
    let dir = root.join("projects").join(folder);
    assert!(!dir.join("pnpm偏好.md").exists());
    let path = dir.join("包管理器.md");
    assert!(fs::read_to_string(&path).unwrap().contains("包管理器"));
    data["id"] = json!("包管理器");
    data["base"] = renamed["revision"].clone();
    data["note"]["name"] = json!("Foo");
    let next = call(data.clone());
    assert_eq!(next["id"], "Foo", "{next}");
    data["id"] = json!("Foo");
    data["note"]["name"] = json!("foo");
    data["base"] = next["revision"].clone();
    assert_eq!(call(data.clone())["id"], "foo");
    assert!(
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .any(|f| f.file_name() == "foo.md")
    );
}

#[test]
fn long_workspace_survives_trash_and_metadata_tampering_is_rejected() {
    let mut fx = Fixture::new("long-storage");
    let ws = fx.base_dir.join("a".repeat(150)).join("b".repeat(100));
    fs::create_dir_all(&ws).unwrap();
    let roots = std::slice::from_ref(&ws);
    let id = "中".repeat(40);
    let created=fx.call_bound("long",roots,"memory_write",json!({"scope":"project","expectAbsent":true,"id":id,"note":{"name":id,"description":"摘要","body":"内容"}}));
    assert_eq!(created["status"], "created", "{created}");
    let dir = fs::read_dir(fx.root_dir().join("projects"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .unwrap();
    let folder = dir.file_name().unwrap().to_str().unwrap();
    assert!(
        folder.encode_utf16().count() <= 255
            && folder.ends_with(&cuenib::host::sha256_hex(
                cuenib::scope::canonicalize_path(&ws)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .as_bytes()
            ))
    );
    let f = fx.call_bound(
        "long",
        roots,
        "memory_forget",
        json!({"scope":"project","id":id,"base":created["revision"],"reason":"回收"}),
    );
    let tid = &f["trashId"];
    assert!(tid.is_string(), "{f}");
    let r = fx.call_bound(
        "long",
        roots,
        "memory_read",
        json!({"scope":"project","trash":true,"id":tid}),
    );
    let restored = fx.call_bound(
        "long",
        roots,
        "memory_restore",
        json!({"scope":"project","id":tid,"base":r["revision"],"reason":"恢复"}),
    );
    assert_eq!(restored["id"], id, "{restored}");
    let changed=fx.call_bound("long",roots,"memory_write",json!({"scope":"project","id":id,"base":restored["revision"],"note":{"name":"长路径改名","description":"摘要","body":"新正文"}}));
    assert_eq!(changed["id"], "长路径改名", "{changed}");
    assert!(dir.join("长路径改名.md").is_file());
    let marker = dir.join(".workspace.json");
    fs::write(&marker, "{}").unwrap();
    let denied = fx.call_bound("long", roots, "memory_list", json!({}));
    assert_eq!(denied["code"], "SCOPE_DENIED", "{denied}");
}

#[test]
fn rename_conflict_and_recreated_entry_do_not_overwrite() {
    let mut fx = Fixture::new("rename-conflict");
    let roots = [fx.workspace_dir.clone()];
    let create = json!({"scope":"global","id":"First","expectAbsent":true,"note":{"name":"First","description":"desc","body":"text"}});
    let initial = fx.call_bound("a", &roots, "memory_write", create.clone());
    let global = fx.root_dir().join("global");
    fs::write(global.join("Taken.md"), "untouched").unwrap();
    let mut update = json!({"scope":"global","id":"First","base":initial["revision"],"note":{"name":"Taken","description":"desc","body":"new"}});
    let conflict = fx.call_bound("a", &roots, "memory_write", update.clone());
    assert_eq!(conflict["code"], "EXISTS", "{conflict}");
    assert_eq!(
        fs::read_to_string(global.join("Taken.md")).unwrap(),
        "untouched"
    );
    let first = global.join("First.md");
    fs::rename(&first, global.join("backup")).unwrap();
    let recreated = fx.call_bound("b", &roots, "memory_write", create);
    assert_eq!(initial["revision"], recreated["revision"]);
    update["note"]["name"] = json!("First");
    let stale = fx.call_bound("a", &roots, "memory_write", update);
    assert_eq!(stale["code"], "CONFLICT", "{stale}");
    assert_eq!(
        fs::read(&first).unwrap(),
        fs::read(global.join("backup")).unwrap()
    );
}

#[test]
fn mismatched_manual_name_is_never_recalled_or_overwritten() {
    let mut fx = Fixture::new("manual-mismatch");
    let _ = fx.call("memory_list", json!({}));
    let file = fx.root_dir().join("global").join("old.md");
    let text = "---\nname: new\ndescription: info\n---\n\nbody\n";
    fs::write(&file, text).unwrap();
    let list = fx.call("memory_list", json!({}));
    assert_eq!(list["items"], json!([]));
    let read = fx.call("memory_read", json!({"scope":"global","id":"old"}));
    assert_eq!(read["code"], "INVALID_INPUT");
    assert_eq!(fs::read_to_string(file).unwrap(), text);
}
