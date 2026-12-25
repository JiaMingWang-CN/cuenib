mod common;

use common::Fixture;
use cuenib::contracts::{Entry, Scope};
use cuenib::index::{MAX_INDEX_BYTES, WARN_THRESHOLD_BYTES, page, render_injection_bytes};
use serde_json::json;
use std::fs;
use std::path::Path;

fn make_entry(id: &str, name: &str, description: &str) -> Entry {
    Entry {
        scope: Scope::Project,
        id: id.to_string(),
        revision: format!("rev-{id}"),
        name: name.to_string(),
        description: description.to_string(),
        summary_stale: false,
        needs_read: false,
        trash_id: None,
    }
}

fn write_memory(dir: &Path, id: &str, name: &str, desc: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    let content = format!("---\nname: \"{name}\"\ndescription: \"{desc}\"\n---\n\n{body}\n");
    fs::write(dir.join(format!("{id}.md")), content).unwrap();
}

#[test]
fn page_respects_16kib_cap_warn_threshold_and_stale_cursor() {
    assert_eq!(MAX_INDEX_BYTES, 16384);
    assert_eq!(WARN_THRESHOLD_BYTES, 13107);

    // 1. Exact threshold boundary 13107 vs 13108 (adjust for renderedBytes digit width)
    let mut base_entries = vec![make_entry("item-0", "名称零", "描述")];
    let current = page(&base_entries, None).unwrap();
    let mut desc_len = 13107usize - current.rendered_bytes + "描述".len();
    let at13107 = loop {
        base_entries[0].description = "a".repeat(desc_len);
        let p = page(&base_entries, None).unwrap();
        if p.rendered_bytes == 13107 {
            break p;
        }
        if p.rendered_bytes > 13107 {
            desc_len -= p.rendered_bytes - 13107;
        } else {
            desc_len += 13107 - p.rendered_bytes;
        }
    };
    assert_eq!(at13107.rendered_bytes, 13107);

    base_entries[0].description.push('b');
    let at13108 = page(&base_entries, None).unwrap();
    assert_eq!(at13108.rendered_bytes, 13108);
    assert!(!at13107.warn && at13108.warn);

    // 1b. Exact 16 KiB boundary: 16383, 16384 fit on one page; 16385 paginates
    let mut cap_entries = vec![
        make_entry("cap-0", "名称零", "描述零"),
        make_entry("cap-1", "名称一", "a"),
    ];
    let p_init = page(&cap_entries, None).unwrap();
    let mut cap_len = 16383usize - p_init.rendered_bytes + 1;
    let at16383 = loop {
        cap_entries[1].description = "a".repeat(cap_len);
        let p = page(&cap_entries, None).unwrap();
        if p.rendered_bytes == 16383 && p.next.is_none() {
            break p;
        }
        if p.next.is_some() || p.rendered_bytes > 16383 {
            cap_len = cap_len.saturating_sub(1);
        } else {
            cap_len += 16383 - p.rendered_bytes;
        }
    };
    assert_eq!(at16383.rendered_bytes, 16383);
    assert!(at16383.next.is_none());

    cap_entries[1].description.push('b');
    let at16384 = page(&cap_entries, None).unwrap();
    assert_eq!(at16384.rendered_bytes, 16384);
    assert!(at16384.next.is_none());

    cap_entries[1].description.push('c');
    let over16384 = page(&cap_entries, None).unwrap();
    assert!(over16384.next.is_some());
    assert!(over16384.rendered_bytes <= MAX_INDEX_BYTES);

    // 2. Heavy escaping (quotes, backslashes, newlines, CJK) stays <= 16384 and paginates completely
    let mut escaped_entries = Vec::new();
    for i in 0..120 {
        escaped_entries.push(make_entry(
            &format!("esc-{i:03}"),
            &format!("引号\"反斜杠\\中文{i}"),
            &format!("描述{i} 含换行\n和\"引号\"以及\\路径\\文件"),
        ));
    }
    let mut seen_names = Vec::new();
    let mut seen_descs = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    let mut in_phase2 = false;
    loop {
        let p = page(&escaped_entries, cursor.as_deref()).unwrap();
        let injection = render_injection_bytes(&p);
        assert!(
            injection <= MAX_INDEX_BYTES,
            "page {pages} exceeded 16 KiB: {injection}"
        );
        for item in &p.items {
            if !in_phase2 {
                seen_names.push(item.id.clone());
            }
            if item.description.is_some() {
                seen_descs.push(item.id.clone());
            }
        }
        in_phase2 = p.remaining_names == 0;
        pages += 1;
        assert!(pages < 50, "pagination did not converge");
        if let Some(next) = p.next {
            cursor = Some(next);
        } else {
            break;
        }
    }
    assert_eq!(
        seen_names.len(),
        escaped_entries.len(),
        "pagination missed or duplicated names"
    );
    let mut unique_names = seen_names;
    unique_names.sort();
    unique_names.dedup();
    assert_eq!(unique_names.len(), escaped_entries.len());

    assert_eq!(
        seen_descs.len(),
        escaped_entries.len(),
        "pagination missed or duplicated descriptions"
    );
    let mut unique_descs = seen_descs;
    unique_descs.sort();
    unique_descs.dedup();
    assert_eq!(unique_descs.len(), escaped_entries.len());

    // 2b. Single oversized description (> 16 KiB) stays readable and terminates
    let huge = vec![make_entry("huge-1", "超长条目", &"长".repeat(7000))];
    let p_huge = page(&huge, None).unwrap();
    assert_eq!(p_huge.items.len(), 1);
    assert_eq!(p_huge.items[0].id, "huge-1");
    assert!(p_huge.items[0].description.is_none());
    assert!(p_huge.rendered_bytes <= MAX_INDEX_BYTES);
    let p_huge_2 = page(&huge, p_huge.next.as_deref()).unwrap();
    assert_eq!(p_huge_2.items.len(), 1);
    assert_eq!(p_huge_2.items[0].id, "huge-1");
    assert!(p_huge_2.items[0].description.is_none());
    assert!(p_huge_2.next.is_none());

    // 3. Stale cursor after directory mutation
    let first = page(&escaped_entries, None).unwrap();
    let stale_tok = first.next.expect("expected next cursor");
    escaped_entries.push(make_entry("new-entry", "新增", "新增摘要"));
    let old_page = page(&escaped_entries, Some(&stale_tok)).unwrap_err();
    assert_eq!(old_page.code, "STALE_CURSOR");
}

#[test]
fn benchmark_sizes_10_50_100_500_1000_fit_budget_and_dedup_same_name() {
    let same = vec![make_entry("pkg-mgr", "pkg-mgr", "使用 pnpm")];
    let p_same = page(&same, None).unwrap();
    let encoded = serde_json::to_string(&p_same.items[0]).unwrap();
    assert_eq!(
        encoded.matches("pkg-mgr").count(),
        1,
        "expected id==name to avoid duplicate text: {encoded}"
    );

    for count in [10usize, 50, 100, 500, 1000] {
        let entries: Vec<Entry> = (0..count)
            .map(|i| {
                make_entry(
                    &format!("note-{i:04}"),
                    &format!("note-{i:04}"),
                    &format!("约定 {i}：用于验证有界目录渲染与分页预算控制，保持简洁摘要。"),
                )
            })
            .collect();
        let mut cursor = None;
        let mut seen_descs = 0usize;
        let mut pages = 0usize;
        loop {
            let p = page(&entries, cursor.as_deref()).unwrap();
            assert!(
                p.rendered_bytes <= MAX_INDEX_BYTES,
                "count={count} page={pages} exceeded 16 KiB: {}",
                p.rendered_bytes
            );
            for item in &p.items {
                if item.description.is_some() {
                    seen_descs += 1;
                }
            }
            pages += 1;
            assert!(pages < 200, "count={count} pagination did not converge");
            if let Some(next) = p.next {
                cursor = Some(next);
            } else {
                break;
            }
        }
        assert_eq!(
            seen_descs, count,
            "count={count} did not cover all descriptions across pages"
        );
    }
}

#[test]
fn first_empty_catalog_guides_once_without_persisting_a_note() {
    let mut fx = Fixture::new("first-empty");
    let ws = fx.base_dir.join("project");
    fs::create_dir_all(&ws).unwrap();
    let request = json!({
        "hookEventName":"PreInvocation", "conversationId":"first",
        "workspacePaths":[ws], "invocationNum":0
    });
    let first = fx.hook(request.clone());
    let msg = first["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("empty workspace needs initial guidance");
    assert!(msg.contains("memory_list({})") && msg.contains("memory_write"));
    assert!(msg.contains("project") && msg.len() < 768);
    assert_eq!(fx.hook(request.clone()), json!({}));
    assert_eq!(fx.hook(json!({"hookEventName":"PreInvocation"})), json!({}));
    let list = fx.call_bound("first", std::slice::from_ref(&ws), "memory_list", json!({}));
    assert_eq!(list["items"], json!([]));
    let global = fx.hook(json!({"hookEventName":"PreInvocation","conversationId":"global"}));
    assert!(global.to_string().contains("仅全局"));
    let dir = fx.root_dir().join("global");
    fs::write(dir.join("bad.md"), "BROKEN_PRIVATE").unwrap();
    let warning = fx.hook(request.clone()).to_string();
    assert!(warning.contains("诊断提示") && !warning.contains("BROKEN_PRIVATE"));
    assert_eq!(fx.hook(request.clone()), json!({}));
    fs::remove_file(dir.join("bad.md")).unwrap();
    write_memory(&dir, "note", "note", "摘要", "PRIVATE_BODY");
    let update = fx.hook(request).to_string();
    assert!(update.contains("摘要") && !update.contains("PRIVATE_BODY"));
    assert!(!update.contains("memory_write"));
}

#[test]
fn pre_invocation_lifecycle_dedup_switch_recovery_and_summary_stale() {
    let mut fx = Fixture::new("lifecycle");
    let ws1 = fx.base_dir.join("ws-1");
    let ws2 = fx.base_dir.join("ws-2");
    fs::create_dir_all(&ws1).unwrap();
    fs::create_dir_all(&ws2).unwrap();

    let _ = fx.call_bound(
        "sess-l",
        std::slice::from_ref(&ws1),
        "memory_list",
        json!({}),
    );
    let global_dir = fx.root_dir().join("global");
    write_memory(&global_dir, "note-a", "note-a", "摘要 A", "正文 A 初始");
    write_memory(&global_dir, "note-b", "note-b", "摘要 B", "正文 B 初始");

    // 0 -> injects initial catalog
    let h0 = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-l",
        "workspacePaths": [ws1.to_string_lossy()],
        "invocationNum": 0
    }));
    let msg0 = h0["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("expected initial injection");
    assert!(msg0.len() <= MAX_INDEX_BYTES);
    assert!(msg0.contains("note-a") && msg0.contains("note-b"));

    // 1, 2 -> skip
    for inv in [1, 2] {
        let h = fx.hook(json!({
            "hookEventName": "PreInvocation",
            "conversationId": "sess-l",
            "workspacePaths": [ws1.to_string_lossy()],
            "invocationNum": inv
        }));
        assert_eq!(h, json!({}), "inv={inv} should skip");
    }

    // Consecutive 0 with unchanged content -> deduplicated
    let h0_again = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-l",
        "workspacePaths": [ws1.to_string_lossy()],
        "invocationNum": 0
    }));
    assert_eq!(h0_again, json!({}));

    // Missing invocationNum -> treated as 0 (still deduplicated)
    let h_missing = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-l",
        "workspacePaths": [ws1.to_string_lossy()]
    }));
    assert_eq!(h_missing, json!({}));

    // Read A and B, edit both bodies without changing summaries, re-read only A
    let _ = fx.call_bound(
        "sess-l",
        std::slice::from_ref(&ws1),
        "memory_read",
        json!({ "scope": "global", "id": "note-a" }),
    );
    let _ = fx.call_bound(
        "sess-l",
        std::slice::from_ref(&ws1),
        "memory_read",
        json!({ "scope": "global", "id": "note-b" }),
    );

    write_memory(&global_dir, "note-a", "note-a", "摘要 A", "正文 A 已修改");
    write_memory(&global_dir, "note-b", "note-b", "摘要 B", "正文 B 已修改");

    let _ = fx.call_bound(
        "sess-l",
        std::slice::from_ref(&ws1),
        "memory_read",
        json!({ "scope": "global", "id": "note-a" }),
    );

    let list_after = fx.call_bound(
        "sess-l",
        std::slice::from_ref(&ws1),
        "memory_list",
        json!({}),
    );
    let items = list_after["items"].as_array().unwrap();
    let a = items.iter().find(|i| i["id"] == "note-a").unwrap();
    let b = items.iter().find(|i| i["id"] == "note-b").unwrap();
    assert_eq!(
        (
            a["summaryStale"].as_bool().unwrap_or(false),
            a["needsRead"].as_bool().unwrap_or(false),
            b["needsRead"].as_bool().unwrap_or(false),
        ),
        (true, false, true),
        "unexpected stale/needsRead flags: a={a}, b={b}"
    );

    // Next invocationNum=0 sends incremental update
    let h_delta = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-l",
        "workspacePaths": [ws1.to_string_lossy()],
        "invocationNum": 0
    }));
    let delta_msg = h_delta["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("expected delta injection");
    assert!(delta_msg.contains("note-a") || delta_msg.contains("note-b"));

    // Switching workspace immediately invalidates old index even if invocationNum=1
    let h_switch = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-l",
        "workspacePaths": [ws2.to_string_lossy()],
        "invocationNum": 1
    }));
    let switch_msg = h_switch["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("expected invalidation injection on workspace switch");
    assert!(
        switch_msg.contains("invalidat")
            || switch_msg.contains("失效")
            || switch_msg.contains("切换")
    );

    // Interrupted delivery recovery: pendingDelivery=true forces re-delivery even at inv=2
    let state_path = cuenib::host::session_state_path(&fx.root_dir(), "sess-l");
    let mut state: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    state["pendingDelivery"] = json!(true);
    fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();

    let h_recover = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-l",
        "workspacePaths": [ws2.to_string_lossy()],
        "invocationNum": 2
    }));
    let recover_msg = h_recover["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("expected recovery re-delivery when pendingDelivery is true");
    assert!(recover_msg.contains("note-a"));

    // 2 -> 0 invalidation notice when both entries are removed
    fs::remove_file(global_dir.join("note-a.md")).unwrap();
    fs::remove_file(global_dir.join("note-b.md")).unwrap();
    let h_empty = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-l",
        "workspacePaths": [ws2.to_string_lossy()],
        "invocationNum": 0
    }));
    let empty_msg = h_empty["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("expected 2->0 invalidation notice");
    assert!(empty_msg.contains("移除 2"), "got: {empty_msg}");
}

#[test]
fn agy_interval_and_long_loop_reminders_reset_on_tool_activity() {
    let mut fx = Fixture::new("agy-reminders");
    let ws = fx.base_dir.join("ws-rem");
    fs::create_dir_all(&ws).unwrap();

    // First turn delivers empty catalog with checklist hint
    let h0 = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-r",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0,
        "initialNumSteps": 1
    }));
    let msg0 = h0["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("expected initial catalog");
    assert!(msg0.contains("清单"), "expected checklist hint: {msg0}");

    // Turns 2..8 stay silent (initialNumSteps strictly increases)
    for step in 2..=8u64 {
        let h = fx.hook(json!({
            "hookEventName": "PreInvocation",
            "conversationId": "sess-r",
            "workspacePaths": [ws.to_string_lossy()],
            "invocationNum": 0,
            "initialNumSteps": step
        }));
        assert_eq!(h, json!({}), "step={step} should stay silent");
    }

    // Repeating same initialNumSteps does not advance counter
    let h_dup = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-r",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0,
        "initialNumSteps": 8
    }));
    assert_eq!(h_dup, json!({}));

    // 8th new turn triggers short interval reminder
    let h9 = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-r",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0,
        "initialNumSteps": 9
    }));
    let msg9 = h9["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("expected interval reminder");
    assert!(msg9.contains("memory_list({})"), "got: {msg9}");

    // Long loop triggers once at invocationNum >= 10
    let hl1 = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-r",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 10,
        "initialNumSteps": 20
    }));
    assert!(
        hl1["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .unwrap()
            .contains("连续执行多步")
    );
    let hl2 = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-r",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 11,
        "initialNumSteps": 21
    }));
    assert_eq!(hl2, json!({}));

    // Calling read-only memory_list returns a just-in-time hint and resets the interval counter,
    // without muting the long-loop wrap-up reminder.
    let list_res = fx.call_bound(
        "sess-r",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );
    let hint = list_res["hint"]
        .as_str()
        .expect("expected hint in memory_list result");
    assert!(hint.contains("expectAbsent") && hint.contains("memory_write"));
    let h_after = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-r",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0,
        "initialNumSteps": 30
    }));
    assert_eq!(h_after, json!({}));

    let h_loop_after_read = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-r",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 10,
        "initialNumSteps": 31
    }));
    assert!(
        h_loop_after_read["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .unwrap()
            .contains("连续执行多步"),
        "read-only memory_list must not mute long-loop reminder: {h_loop_after_read}"
    );

    // Next turn after mutating memory_write silences the long-loop reminder for that turn.
    let _ = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-r",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0,
        "initialNumSteps": 35
    }));
    let wr = fx.call_bound(
        "sess-r",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "project",
            "id": "conv-1",
            "expectAbsent": true,
            "note": { "name": "conv-1", "description": "desc", "body": "body" }
        }),
    );
    assert_eq!(wr["status"], "created");
    let h_loop_after_write = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "sess-r",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 10,
        "initialNumSteps": 36
    }));
    assert_eq!(h_loop_after_write, json!({}));
}
