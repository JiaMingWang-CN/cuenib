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

fn post_steps(
    fx: &Fixture,
    session: &str,
    ws: &Path,
    call_id: &str,
    step_idx: u64,
    steps: serde_json::Value,
    error: Option<&str>,
) -> serde_json::Value {
    let mut payload = json!({
        "hookEventName": "PostToolUse",
        "conversationId": session,
        "workspacePaths": [ws.to_string_lossy()],
        "stepIdx": step_idx,
        "toolCall": {
            "id": call_id,
            "name": "update_steps",
            "args": { "steps": steps }
        }
    });
    if let Some(err) = error {
        payload["error"] = json!(err);
    }
    fx.hook(payload)
}

fn pre_inv(
    fx: &Fixture,
    session: &str,
    ws: &Path,
    inv: u64,
    initial_num_steps: u64,
    last_user_input: Option<&str>,
) -> serde_json::Value {
    let mut payload = json!({
        "hookEventName": "PreInvocation",
        "conversationId": session,
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": inv,
        "initialNumSteps": initial_num_steps
    });
    if let Some(text) = last_user_input {
        payload["lastUserInput"] = json!(text);
    }
    fx.hook(payload)
}

fn injected_text(resp: &serde_json::Value) -> Option<&str> {
    resp["injectSteps"][0]["systemMessage"]["systemMessage"].as_str()
}

#[test]
fn agy_task_memory_stage_wrapup_boundaries_and_cooldown() {
    let mut fx = Fixture::new("agy-task-boundaries");
    let ws = fx.base_dir.join("ws-tb");
    fs::create_dir_all(&ws).unwrap();

    // Turn 1: initial catalog delivery (first-turn conflict with correction signal does not stack)
    let first = pre_inv(&fx, "s-b", &ws, 0, 1, Some("以后默认统一用 pnpm"));
    let first_msg = injected_text(&first).expect("initial catalog");
    assert!(first_msg.contains("Cuenib 记忆目录"));
    assert!(!first_msg.contains("偏好变更"));

    // Fast two-item completion before invocation 8 -> silent
    let steps_init = json!([
        { "title": "实现功能", "status": "in_progress" },
        { "title": "补充测试", "status": "pending" }
    ]);
    let steps_mid = json!([
        { "title": "实现功能", "status": "done" },
        { "title": "补充测试", "status": "in_progress" }
    ]);
    let steps_done = json!([
        { "title": "实现功能", "status": "done" },
        { "title": "补充测试", "status": "done" }
    ]);
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "c1", 2, steps_init.clone(), None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "c2", 3, steps_mid.clone(), None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "c3", 4, steps_done.clone(), None),
        json!({})
    );
    // Wrapup candidate arrives before inv=7 (< 8) -> discarded; inv=8 must NOT replay it
    assert_eq!(pre_inv(&fx, "s-b", &ws, 7, 5, None), json!({}));
    assert_eq!(pre_inv(&fx, "s-b", &ws, 8, 6, None), json!({}));

    // Turn 2: stage at inv=8, wrapup blocked at distance 9 (inv=17), allowed at distance 10 (inv=18)
    assert_eq!(
        pre_inv(&fx, "s-b", &ws, 0, 10, Some("排查并修复")),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "t2-1", 11, steps_init.clone(), None),
        json!({})
    );
    // Error update must be ignored
    assert_eq!(
        post_steps(
            &fx,
            "s-b",
            &ws,
            "t2-err",
            12,
            steps_mid.clone(),
            Some("failed")
        ),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "t2-2", 13, steps_mid.clone(), None),
        json!({})
    );
    let stage = pre_inv(&fx, "s-b", &ws, 8, 14, None);
    assert!(
        injected_text(&stage).unwrap_or("").contains("下次易重犯"),
        "expected stage reminder at inv=8, got: {stage}"
    );
    // Subsequent step without new progress is silent
    assert_eq!(pre_inv(&fx, "s-b", &ws, 9, 15, None), json!({}));
    // Wrapup at inv=17 (distance 9 < 10) is skipped and discarded
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "t2-3", 16, steps_done.clone(), None),
        json!({})
    );
    assert_eq!(pre_inv(&fx, "s-b", &ws, 17, 17, None), json!({}));
    // Reset checklist and finish again at inv=18 (distance 10 >= 10)
    let steps_b_init = json!([
        { "title": "核对配置", "status": "in_progress" },
        { "title": "执行验证", "status": "pending" }
    ]);
    let steps_b_done = json!([
        { "title": "核对配置", "status": "done" },
        { "title": "执行验证", "status": "done" }
    ]);
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "t2-4", 18, steps_b_init, None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "t2-5", 19, steps_b_done, None),
        json!({})
    );
    let wrapup = pre_inv(&fx, "s-b", &ws, 18, 20, None);
    assert!(
        injected_text(&wrapup).unwrap_or("").contains("全部完成"),
        "expected wrapup reminder at inv=18, got: {wrapup}"
    );
    // After wrapup, rebuilding checklist never re-opens autonomous reminders in the same turn
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "t2-6", 21, steps_init, None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "t2-7", 22, steps_mid, None),
        json!({})
    );
    assert_eq!(pre_inv(&fx, "s-b", &ws, 35, 23, None), json!({}));

    // Turn 3: mutation cooldown skips 5 calls after write, allows new change on 6th call
    assert_eq!(pre_inv(&fx, "s-b", &ws, 0, 40, Some("继续优化")), json!({}));
    let steps_c_init = json!([
        { "id": "a", "title": "步骤一", "status": "in_progress" },
        { "id": "b", "title": "步骤二", "status": "pending" }
    ]);
    let steps_c_mid = json!([
        { "id": "a", "title": "步骤一", "status": "done" },
        { "id": "b", "title": "步骤二", "status": "in_progress" }
    ]);
    let steps_c_done = json!([
        { "id": "a", "title": "步骤一", "status": "done" },
        { "id": "b", "title": "步骤二", "status": "done" }
    ]);
    let wr = fx.call_bound(
        "s-b",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "project",
            "id": "cooldown-note",
            "expectAbsent": true,
            "note": { "name": "cooldown-note", "description": "desc", "body": "body" }
        }),
    );
    assert_eq!(wr["status"], "created");
    // Anchor cooldown on call 8 (skips 8, 9, 10, 11, 12; call 13 is the 6th call)
    let _ = pre_inv(&fx, "s-b", &ws, 8, 41, None);
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "t3-1", 42, steps_c_init, None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "t3-2", 43, steps_c_mid, None),
        json!({})
    );
    assert_eq!(pre_inv(&fx, "s-b", &ws, 12, 44, None), json!({}));
    assert_eq!(
        post_steps(&fx, "s-b", &ws, "t3-3", 45, steps_c_done, None),
        json!({})
    );
    let after_cd = pre_inv(&fx, "s-b", &ws, 13, 46, None);
    assert!(
        injected_text(&after_cd).unwrap_or("").contains("全部完成"),
        "expected wrapup on 6th call after mutation cooldown, got: {after_cd}"
    );
}

#[test]
fn agy_task_memory_signals_suppression_checklist_edge_cases_and_legacy_state() {
    let fx = Fixture::new("agy-task-edges");
    let ws = fx.base_dir.join("ws-te");
    let ws2 = fx.base_dir.join("ws-te2");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&ws2).unwrap();

    // Deliver initial catalog
    let _ = pre_inv(&fx, "s-e", &ws, 0, 1, Some("普通问答"));

    // Non-trigger words ("不", "必须", "这次", "规范", "交付") stay silent
    for (idx, text) in [
        (3, "这次不要破坏测试"),
        (5, "必须通过编译"),
        (7, "检查规范和交付内容"),
    ] {
        assert_eq!(
            pre_inv(&fx, "s-e", &ws, 0, idx, Some(text)),
            json!({}),
            "text={text}"
        );
    }

    // Explicit correction triggers once per new input; duplicate inv=0 does not repeat
    let sig = pre_inv(&fx, "s-e", &ws, 0, 9, Some("以后默认统一用 pnpm"));
    assert!(injected_text(&sig).unwrap_or("").contains("偏好变更"));
    assert_eq!(
        pre_inv(&fx, "s-e", &ws, 0, 9, Some("以后默认统一用 pnpm")),
        json!({})
    );
    assert_eq!(
        pre_inv(&fx, "s-e", &ws, 1, 10, Some("以后默认统一用 pnpm")),
        json!({})
    );

    // Suppression ("禁止记忆" / "只读" / "仅本次") mutes entire turn even for checklist & long loop
    for (base_step, text) in [
        (20, "禁止记忆，帮我检查一下"),
        (40, "只读模式排查这个问题"),
        (60, "仅本次临时用一下，记住这个参数也别存"),
    ] {
        assert_eq!(
            pre_inv(&fx, "s-e", &ws, 0, base_step, Some(text)),
            json!({})
        );
        let s_init = json!([
            { "title": "A", "status": "in_progress" },
            { "title": "B", "status": "pending" }
        ]);
        let s_done = json!([
            { "title": "A", "status": "done" },
            { "title": "B", "status": "done" }
        ]);
        assert_eq!(
            post_steps(
                &fx,
                "s-e",
                &ws,
                &format!("sup-{base_step}-1"),
                base_step + 1,
                s_init,
                None
            ),
            json!({})
        );
        assert_eq!(
            post_steps(
                &fx,
                "s-e",
                &ws,
                &format!("sup-{base_step}-2"),
                base_step + 2,
                s_done,
                None
            ),
            json!({})
        );
        assert_eq!(
            pre_inv(&fx, "s-e", &ws, 10, base_step + 3, Some(text)),
            json!({})
        );
    }

    // Same-ID rename + complete simultaneously only rebuilds baseline (no trigger)
    assert_eq!(pre_inv(&fx, "s-e", &ws, 0, 80, Some("继续")), json!({}));
    let id_base = json!([
        { "id": "1", "title": "旧标题", "status": "in_progress" },
        { "id": "2", "title": "第二项", "status": "pending" }
    ]);
    let id_renamed_done = json!([
        { "id": "1", "title": "新标题", "status": "done" },
        { "id": "2", "title": "第二项", "status": "done" }
    ]);
    assert_eq!(
        post_steps(&fx, "s-e", &ws, "rn-1", 81, id_base, None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-e", &ws, "rn-2", 82, id_renamed_done, None),
        json!({})
    );
    assert_eq!(pre_inv(&fx, "s-e", &ws, 8, 83, None), json!({}));

    // All-completed checklist suppresses stall fallback even after 12 more steps
    assert_eq!(pre_inv(&fx, "s-e", &ws, 20, 84, None), json!({}));

    // Revert + re-complete does NOT trigger again
    let r_init = json!([
        { "title": "X", "status": "in_progress" },
        { "title": "Y", "status": "pending" }
    ]);
    let r_mid = json!([
        { "title": "X", "status": "done" },
        { "title": "Y", "status": "in_progress" }
    ]);
    assert_eq!(pre_inv(&fx, "s-e", &ws, 0, 90, Some("回退测试")), json!({}));
    assert_eq!(
        post_steps(&fx, "s-e", &ws, "rv-1", 91, r_init.clone(), None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-e", &ws, "rv-2", 92, r_mid.clone(), None),
        json!({})
    );
    let first_stage = pre_inv(&fx, "s-e", &ws, 8, 93, None);
    assert!(
        injected_text(&first_stage)
            .unwrap_or("")
            .contains("下次易重犯")
    );
    assert_eq!(
        post_steps(&fx, "s-e", &ws, "rv-3", 94, r_init, None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-e", &ws, "rv-4", 95, r_mid.clone(), None),
        json!({})
    );
    assert_eq!(pre_inv(&fx, "s-e", &ws, 18, 96, None), json!({}));

    // Duplicate call_id and out-of-order stepIdx are ignored
    assert_eq!(
        post_steps(&fx, "s-e", &ws, "rv-4", 97, r_mid.clone(), None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-e", &ws, "rv-old", 90, r_mid, None),
        json!({})
    );

    // Subagent events are ignored
    let sub_resp = fx.hook(json!({
        "hookEventName": "PreInvocation",
        "conversationId": "s-e",
        "parentConversationId": "parent-1",
        "workspacePaths": [ws.to_string_lossy()],
        "invocationNum": 0,
        "initialNumSteps": 100,
        "lastUserInput": "以后默认统一用 pnpm"
    }));
    assert_eq!(sub_resp, json!({}));

    // Legacy SessionState JSON without `task` field loads cleanly and preserves lastRead
    let state_path = cuenib::host::session_state_path(&fx.root_dir(), "s-legacy");
    fs::create_dir_all(state_path.parent().unwrap()).unwrap();
    fs::write(
        &state_path,
        serde_json::to_vec(&json!({
            "project": cuenib::scope::resolve_project(std::slice::from_ref(&ws), None).unwrap(),
            "lastRead": { "global:keep": { "revision": "r1", "instance": "i1" } },
            "deliveredDigest": "abc",
            "deliveredEntries": {},
            "pendingDelivery": false,
            "turnsSinceReminder": 0,
            "lastRemindedSteps": 1,
            "longLoopReminded": false
        }))
        .unwrap(),
    )
    .unwrap();
    let _ = post_steps(
        &fx,
        "s-legacy",
        &ws,
        "leg-1",
        2,
        json!([
            { "title": "旧状态A", "status": "in_progress" },
            { "title": "旧状态B", "status": "pending" }
        ]),
        None,
    );
    let after_legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(after_legacy["lastRead"]["global:keep"]["revision"], "r1");
    assert_eq!(after_legacy["deliveredDigest"], "abc");

    // Switching workspace invalidates pending candidate
    assert_eq!(pre_inv(&fx, "s-e", &ws, 0, 110, Some("切区前")), json!({}));
    assert_eq!(
        post_steps(
            &fx,
            "s-e",
            &ws,
            "sw-1",
            111,
            json!([
                { "title": "S1", "status": "in_progress" },
                { "title": "S2", "status": "pending" }
            ]),
            None
        ),
        json!({})
    );
    assert_eq!(
        post_steps(
            &fx,
            "s-e",
            &ws,
            "sw-2",
            112,
            json!([
                { "title": "S1", "status": "done" },
                { "title": "S2", "status": "in_progress" }
            ]),
            None
        ),
        json!({})
    );
    let switch = pre_inv(&fx, "s-e", &ws2, 8, 113, None);
    assert!(injected_text(&switch).unwrap_or("").contains("切换"));
}

struct ReadonlyGuard {
    path: std::path::PathBuf,
}

impl ReadonlyGuard {
    fn lock(path: &Path) -> Self {
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(path, perms).unwrap();
        Self {
            path: path.to_path_buf(),
        }
    }

    fn unlock(self) {
        drop(self);
    }
}

impl Drop for ReadonlyGuard {
    #[allow(clippy::permissions_set_readonly_false)]
    fn drop(&mut self) {
        if let Ok(meta) = fs::metadata(&self.path) {
            let mut perms = meta.permissions();
            perms.set_readonly(false);
            let _ = fs::set_permissions(&self.path, perms);
        }
    }
}

fn has_session_tmp_files(sessions_dir: &Path) -> bool {
    fs::read_dir(sessions_dir)
        .ok()
        .map(|rd| {
            rd.flatten()
                .any(|e| e.file_name().to_string_lossy().contains(".tmp."))
        })
        .unwrap_or(false)
}

#[test]
fn agy_readonly_session_state_stops_optional_reminders_and_cleans_temp_files() {
    let mut fx = Fixture::new("agy-readonly-state");
    let ws = fx.base_dir.join("ws-ro");
    fs::create_dir_all(&ws).unwrap();
    let sessions_dir = fx.root_dir().join("runtime").join("agy").join("sessions");

    let steps_init = json!([
        { "title": "步骤甲", "status": "in_progress" },
        { "title": "步骤乙", "status": "pending" }
    ]);
    let steps_mid = json!([
        { "title": "步骤甲", "status": "done" },
        { "title": "步骤乙", "status": "in_progress" }
    ]);
    let steps_done = json!([
        { "title": "步骤甲", "status": "done" },
        { "title": "步骤乙", "status": "done" }
    ]);

    // 1. Stage candidate while session state is read-only
    let _ = pre_inv(&fx, "s-ro-stage", &ws, 0, 1, Some("开始"));
    assert_eq!(
        post_steps(&fx, "s-ro-stage", &ws, "st-1", 2, steps_init.clone(), None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-ro-stage", &ws, "st-2", 3, steps_mid.clone(), None),
        json!({})
    );
    let stage_path = cuenib::host::session_state_path(&fx.root_dir(), "s-ro-stage");
    let stage_guard = ReadonlyGuard::lock(&stage_path);
    for inv in [8u64, 9, 10] {
        let resp = pre_inv(&fx, "s-ro-stage", &ws, inv, 4 + inv, None);
        assert_eq!(
            resp,
            json!({}),
            "readonly session state must not emit stage reminder at inv={inv}: {resp}"
        );
        assert!(
            !has_session_tmp_files(&sessions_dir),
            "temp file leaked after failed rename at inv={inv}"
        );
    }
    stage_guard.unlock();
    // AGY PostToolUse lacks invocationNum, so we cannot distinguish whether the
    // old candidate expired during the unwriteable window without sidecar state.
    // Verify it is at most consumed once and never loops on inv=12.
    let _ = pre_inv(&fx, "s-ro-stage", &ws, 11, 20, None);
    assert_eq!(pre_inv(&fx, "s-ro-stage", &ws, 12, 21, None), json!({}));

    // 2. Wrapup candidate while read-only
    let _ = pre_inv(&fx, "s-ro-wrap", &ws, 0, 1, Some("开始"));
    assert_eq!(
        post_steps(&fx, "s-ro-wrap", &ws, "wr-1", 2, steps_init, None),
        json!({})
    );
    assert_eq!(
        post_steps(&fx, "s-ro-wrap", &ws, "wr-2", 3, steps_done, None),
        json!({})
    );
    let wrap_path = cuenib::host::session_state_path(&fx.root_dir(), "s-ro-wrap");
    let wrap_guard = ReadonlyGuard::lock(&wrap_path);
    assert_eq!(pre_inv(&fx, "s-ro-wrap", &ws, 8, 10, None), json!({}));
    assert!(!has_session_tmp_files(&sessions_dir));
    wrap_guard.unlock();

    // 3. Correction reminder while read-only, plus MCP memory_write still succeeds
    let _ = pre_inv(&fx, "s-ro-cor", &ws, 0, 1, Some("初始化"));
    let cor_path = cuenib::host::session_state_path(&fx.root_dir(), "s-ro-cor");
    let cor_guard = ReadonlyGuard::lock(&cor_path);
    assert_eq!(
        pre_inv(&fx, "s-ro-cor", &ws, 0, 3, Some("以后默认统一用 pnpm")),
        json!({})
    );
    assert!(!has_session_tmp_files(&sessions_dir));
    // No-checklist long-loop fallback while read-only
    assert_eq!(pre_inv(&fx, "s-ro-cor", &ws, 10, 4, None), json!({}));
    assert!(!has_session_tmp_files(&sessions_dir));
    // MCP memory_write still writes the note on disk even when session JSON is read-only
    let wr = fx.call_bound(
        "s-ro-cor",
        std::slice::from_ref(&ws),
        "memory_write",
        json!({
            "scope": "project",
            "id": "ro-ok",
            "expectAbsent": true,
            "note": { "name": "ro-ok", "description": "desc", "body": "body" }
        }),
    );
    assert_eq!(wr["status"], "created");
    cor_guard.unlock();
    // Same turn inv=1 does not replay skipped correction; incremental catalog delivers first, then next turn works normally
    assert_eq!(pre_inv(&fx, "s-ro-cor", &ws, 1, 5, None), json!({}));
    let inc = pre_inv(&fx, "s-ro-cor", &ws, 0, 8, Some("继续"));
    assert!(
        injected_text(&inc).unwrap_or("").contains("增量变更"),
        "expected incremental catalog for ro-ok: {inc}"
    );
    let next_cor = pre_inv(&fx, "s-ro-cor", &ws, 0, 10, Some("以后默认统一用 bun"));
    assert!(
        injected_text(&next_cor).unwrap_or("").contains("偏好变更"),
        "expected correction reminder after session state becomes writable: {next_cor}"
    );
}

#[test]
fn agy_recovers_no_save_after_readonly_turn_start() {
    let fx = Fixture::new("agy-recover-no-save");
    let ws = fx.workspace_dir.clone();
    let session = "s-recover";
    let _ = pre_inv(&fx, session, &ws, 0, 1, Some("初始化"));
    let path = cuenib::host::session_state_path(&fx.root_dir(), session);
    let guard = ReadonlyGuard::lock(&path);
    let request = Some("只读，禁止保存记忆");
    assert_eq!(pre_inv(&fx, session, &ws, 0, 20, request), json!({}));
    guard.unlock();
    assert_eq!(pre_inv(&fx, session, &ws, 1, 21, request), json!({}));
    // Later calls need not repeat the input once the state is writable again.
    assert_eq!(pre_inv(&fx, session, &ws, 10, 32, None), json!({}));
    let next = pre_inv(&fx, session, &ws, 0, 40, Some("以后统一用 pnpm"));
    assert!(injected_text(&next).unwrap_or("").contains("偏好变更"));
}

#[test]
fn agy_clause_scoped_suppression_blocks_negated_saves_without_blocking_corrections() {
    let fx = Fixture::new("agy-clause-suppression");
    let ws = fx.base_dir.join("ws-cs");
    fs::create_dir_all(&ws).unwrap();
    let _ = pre_inv(&fx, "s-cs", &ws, 0, 1, Some("初始化"));

    let s_init = json!([
        { "title": "步骤1", "status": "in_progress" },
        { "title": "步骤2", "status": "pending" }
    ]);
    let s_mid = json!([
        { "title": "步骤1", "status": "done" },
        { "title": "步骤2", "status": "in_progress" }
    ]);
    let s_done = json!([
        { "title": "步骤1", "status": "done" },
        { "title": "步骤2", "status": "done" }
    ]);

    let negatives = [
        "不要把这次的结果写入记忆",
        "这次不需要记住",
        "Do not save this result to memory",
        "这次不存",
        "以后不要保存这条记忆",
    ];
    for (i, text) in negatives.iter().enumerate() {
        let base = 10 + (i as u64) * 20;
        assert_eq!(
            pre_inv(&fx, "s-cs", &ws, 0, base, Some(text)),
            json!({}),
            "negative turn start must be suppressed: {text}"
        );
        assert_eq!(
            post_steps(
                &fx,
                "s-cs",
                &ws,
                &format!("neg-{i}-1"),
                base + 1,
                s_init.clone(),
                None
            ),
            json!({})
        );
        assert_eq!(
            post_steps(
                &fx,
                "s-cs",
                &ws,
                &format!("neg-{i}-2"),
                base + 2,
                s_mid.clone(),
                None
            ),
            json!({})
        );
        assert_eq!(
            pre_inv(&fx, "s-cs", &ws, 8, base + 3, Some(text)),
            json!({}),
            "stage must be suppressed: {text}"
        );
        assert_eq!(
            post_steps(
                &fx,
                "s-cs",
                &ws,
                &format!("neg-{i}-3"),
                base + 4,
                s_done.clone(),
                None
            ),
            json!({})
        );
        assert_eq!(
            pre_inv(&fx, "s-cs", &ws, 18, base + 5, Some(text)),
            json!({}),
            "wrapup must be suppressed: {text}"
        );
        assert_eq!(
            pre_inv(&fx, "s-cs", &ws, 20, base + 6, Some(text)),
            json!({}),
            "stall must be suppressed: {text}"
        );
    }

    for (i, text) in [
        "请记住，以后用户不存在时要返回404",
        "请记住，以后不要保存明文密码",
        "请记住，以后不要记录访问令牌",
    ]
    .iter()
    .enumerate()
    {
        let resp = pre_inv(&fx, "s-cs", &ws, 0, 97 + i as u64, Some(text));
        assert!(
            injected_text(&resp).unwrap_or("").contains("偏好变更"),
            "{text}"
        );
    }

    // Positive correction recovers on next turn and triggers once
    let pos = pre_inv(
        &fx,
        "s-cs",
        &ws,
        0,
        100,
        Some("记住以后不要用 npm，统一用 pnpm"),
    );
    assert!(
        injected_text(&pos).unwrap_or("").contains("偏好变更"),
        "positive correction must trigger: {pos}"
    );
    assert_eq!(
        pre_inv(
            &fx,
            "s-cs",
            &ws,
            1,
            101,
            Some("记住以后不要用 npm，统一用 pnpm")
        ),
        json!({})
    );

    // Ordinary requirement does not trigger
    assert_eq!(
        pre_inv(&fx, "s-cs", &ws, 0, 110, Some("这次必须通过测试")),
        json!({})
    );
}

#[test]
fn busy_plan_preserves_delivery() {
    let mut fx = Fixture::new("busy-plan");
    let ws = fx.base_dir.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let _ = fx.call_bound("s-bp", std::slice::from_ref(&ws), "memory_list", json!({}));
    let global_dir = fx.root_dir().join("global");
    write_memory(&global_dir, "keep-me", "keep-me", "原始摘要", "原始正文");

    // 1. Confirm a non-empty catalog first.
    let first = pre_inv(&fx, "s-bp", &ws, 0, 1, Some("hi"));
    let first_msg = injected_text(&first).expect("initial catalog");
    assert!(first_msg.contains("keep-me"), "{first_msg}");

    let state_path = cuenib::host::session_state_path(&fx.root_dir(), "s-bp");
    let before: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert!(before["deliveredDigest"].is_string());

    // 2. Add a new note so the next PreInvocation must acquire SessionLock to plan.
    write_memory(
        &global_dir,
        "added-later",
        "added-later",
        "新摘要",
        "新正文",
    );

    let key = cuenib::host::sha256_hex("s-bp".as_bytes());
    let lock_path = fx
        .root_dir()
        .join("runtime")
        .join("agy")
        .join("sessions")
        .join(format!("{}.lock", &key[..32]));
    let lock = common::TestFileLock::acquire_exclusive(&lock_path);

    let (out_opt, elapsed) = common::run_exe_with_timeout(
        &["hook"],
        &fx.home_dir,
        None,
        &json!({
            "hookEventName": "PreInvocation",
            "conversationId": "s-bp",
            "workspacePaths": [ws.to_string_lossy()],
            "invocationNum": 0,
            "initialNumSteps": 2,
            "lastUserInput": "next"
        }),
        std::time::Duration::from_secs(10),
    );
    let post_out = common::run_exe_with_timeout(
        &["hook"],
        &fx.home_dir,
        None,
        &json!({
            "hookEventName": "PostToolUse",
            "conversationId": "s-bp",
            "workspacePaths": [ws.to_string_lossy()],
            "toolCall": {
                "id": "tc-steps",
                "name": "update_steps",
                "args": { "steps": [{ "title": "A", "status": "in_progress" }, { "title": "B", "status": "pending" }] }
            },
            "stepIdx": 3
        }),
        std::time::Duration::from_secs(10),
    );
    drop(lock);

    let out = out_opt.expect("PreInvocation must exit cleanly on busy session lock");
    assert!(out.status.success(), "{:?}", out.stderr);
    assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        stdout.trim().lines().count(),
        1,
        "expected single JSON line: {stdout}"
    );
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let msg = injected_text(&parsed).expect("expected IO_ERROR notice");
    assert!(
        msg.starts_with("Cuenib 记忆目录暂不可用（IO_ERROR）"),
        "unexpected notice: {msg}"
    );
    assert!(
        !msg.contains("\"items\":"),
        "must not emit catalog JSON: {msg}"
    );

    let post = post_out.0.expect("PostToolUse must exit cleanly");
    assert!(post.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&post.stdout).unwrap(),
        json!({})
    );

    // Confirmed digest and entries map must remain untouched.
    let after: serde_json::Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(after["deliveredDigest"], before["deliveredDigest"]);
    assert_eq!(after["deliveredEntries"], before["deliveredEntries"]);

    // After unlocking, next check sees the new entry cleanly.
    let recovered = pre_inv(&fx, "s-bp", &ws, 0, 3, Some("after"));
    let rec_msg = injected_text(&recovered).expect("expected recovered catalog");
    assert!(rec_msg.contains("added-later"), "{rec_msg}");
    assert!(
        rec_msg.contains("移除 0"),
        "must not report fake removed: {rec_msg}"
    );
}

#[test]
fn late_confirm_cannot_replace_newer_delivery() {
    let mut fx = Fixture::new("late-confirm");
    let ws = fx.base_dir.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let _ = fx.call_bound(
        "s-late",
        std::slice::from_ref(&ws),
        "memory_list",
        json!({}),
    );
    let proj = cuenib::scope::resolve_project(std::slice::from_ref(&ws), None).unwrap();
    let global_dir = fx.root_dir().join("global");
    write_memory(&global_dir, "entry-1", "entry-1", "摘要1", "正文1");

    let old_home = std::env::var_os("USERPROFILE");
    let old_h = std::env::var_os("HOME");
    // SAFETY: single test exercising in-process session state against isolated temp dir.
    unsafe {
        std::env::set_var("USERPROFILE", &fx.home_dir);
        std::env::set_var("HOME", &fx.home_dir);
    }

    let ctx = cuenib::contracts::Context {
        session: "s-late".to_string(),
        project: proj.clone(),
    };
    let scan1 = cuenib::catalog::scan_with_diagnostics(&ctx, false).unwrap();
    let batch1 = cuenib::session::plan_delivery(&ctx, &scan1.entries, Some(0)).unwrap();
    let pending1 = batch1.pending.expect("batch 1 pending");

    // Read entry-1 before batch 2 and late confirm.
    let _ = fx.call_bound(
        "s-late",
        std::slice::from_ref(&ws),
        "memory_read",
        json!({ "scope": "global", "id": "entry-1" }),
    );
    let state_path = cuenib::host::session_state_path(&fx.root_dir(), "s-late");
    let read_before: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert!(!read_before["lastRead"].as_object().unwrap().is_empty());

    // Plan batch 2 with an additional note.
    write_memory(&global_dir, "entry-2", "entry-2", "摘要2", "正文2");
    let scan2 = cuenib::catalog::scan_with_diagnostics(&ctx, false).unwrap();
    let batch2 = cuenib::session::plan_delivery(&ctx, &scan2.entries, Some(0)).unwrap();
    let pending2 = batch2.pending.expect("batch 2 pending");
    assert_ne!(pending1.delivery_id, pending2.delivery_id);

    // Late confirm of batch 1 must NOT overwrite pending batch 2 or last_read.
    cuenib::session::confirm_delivery("s-late", &pending1).unwrap();
    let mid: serde_json::Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(mid["pendingDelivery"], json!(true));
    assert_eq!(mid["pendingDeliveryId"], json!(pending2.delivery_id));
    assert_eq!(mid["lastRead"], read_before["lastRead"]);

    // Confirming batch 2 succeeds and still preserves last_read.
    cuenib::session::confirm_delivery("s-late", &pending2).unwrap();
    let after: serde_json::Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(after["pendingDelivery"], json!(false));
    assert_eq!(after["deliveredDigest"], json!(pending2.digest));
    assert_eq!(after["lastRead"], read_before["lastRead"]);

    // Restore env vars.
    unsafe {
        match old_home {
            Some(v) => std::env::set_var("USERPROFILE", v),
            None => std::env::remove_var("USERPROFILE"),
        }
        match old_h {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}
