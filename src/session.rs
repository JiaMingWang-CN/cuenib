use crate::contracts::{Context, Entry, Result};
use crate::host::{ensure_root_initialized, load_session_state, save_session_state};
use crate::index::{MAX_INDEX_BYTES, catalog_digest, page};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct PendingDelivery {
    pub digest: String,
    pub entries_map: BTreeMap<String, String>,
    pub project: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DeliveryOutcome {
    pub message: Option<String>,
    pub pending: Option<PendingDelivery>,
}

/// Computes the PreInvocation catalog delivery message for the current session.
///
/// Marks `pending_delivery = true` before returning a message so that if the
/// process exits before stdout is flushed, the next invocation re-delivers the
/// visible catalog (even when `invocationNum > 0`). Call [`confirm_delivery`]
/// after flushing stdout.
pub fn plan_delivery(
    ctx: &Context,
    entries: &[Entry],
    invocation_num: Option<u64>,
) -> Result<DeliveryOutcome> {
    let root = ensure_root_initialized()?;
    let mut state = load_session_state(&root, &ctx.session);

    let inv = invocation_num.unwrap_or(0);
    let project_switched = state.project != ctx.project && state.delivered_digest.is_some();
    let digest = catalog_digest(entries);

    let mut current_map = BTreeMap::new();
    for e in entries {
        current_map.insert(
            format!("{}:{}", e.scope.as_str(), e.id),
            format!(
                "{}:{}:{}",
                e.revision, e.summary_stale as u8, e.needs_read as u8
            ),
        );
    }

    let content_changed = state.delivered_digest.as_deref() != Some(&digest);
    let should_deliver = project_switched
        || state.pending_delivery
        || (inv == 0 && content_changed && !entries.is_empty())
        || (inv == 0 && content_changed && state.delivered_digest.is_some());

    if !should_deliver {
        if state.project != ctx.project {
            state.project = ctx.project.clone();
            save_session_state(&root, &ctx.session, &state);
        }
        return Ok(DeliveryOutcome {
            message: None,
            pending: None,
        });
    }

    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut removed = Vec::new();

    if !project_switched && !state.delivered_entries.is_empty() && !state.pending_delivery {
        for (k, v) in &current_map {
            match state.delivered_entries.get(k) {
                None => added.push(k.clone()),
                Some(old) if old != v => modified.push(k.clone()),
                Some(_) => {}
            }
        }
        for k in state.delivered_entries.keys() {
            if !current_map.contains_key(k) {
                removed.push(k.clone());
            }
        }
    }

    let p = page(entries, None)?;
    let page_json = serde_json::to_string(&p).unwrap_or_else(|_| "{}".to_string());

    let mut header = String::from("Cuenib 记忆目录（先看目录，需要正文再调用 memory_read）：\n");
    if project_switched {
        header.push_str("工作区已切换，旧项目记忆索引已失效。\n");
    } else if !added.is_empty() || !modified.is_empty() || !removed.is_empty() {
        header.push_str(&format!(
            "增量变更：新增 {}，修改 {}，移除 {}。\n",
            added.len(),
            modified.len(),
            removed.len()
        ));
    }
    if p.warn {
        header.push_str("提示：目录已接近 16 KiB 上限，建议整理或合并重复记忆。\n");
    }

    let mut message = format!("{header}{page_json}");
    if message.len() > MAX_INDEX_BYTES {
        message = page_json;
    }

    // Mark delivery in flight before writing to stdout.
    state.project = ctx.project.clone();
    state.pending_delivery = true;
    save_session_state(&root, &ctx.session, &state);

    Ok(DeliveryOutcome {
        message: Some(message),
        pending: Some(PendingDelivery {
            digest,
            entries_map: current_map,
            project: ctx.project.clone(),
        }),
    })
}

/// Clears `pending_delivery` and records the delivered catalog digest after stdout flush.
pub fn confirm_delivery(session_id: &str, pending: &PendingDelivery) -> Result<()> {
    let root = ensure_root_initialized()?;
    let mut state = load_session_state(&root, session_id);
    state.project = pending.project.clone();
    state.delivered_digest = Some(pending.digest.clone());
    state.delivered_entries = pending.entries_map.clone();
    state.pending_delivery = false;
    save_session_state(&root, session_id, &state);
    Ok(())
}

/// Public delivery entry point matching the plan interface.
pub fn deliver(ctx: &Context, entries: &[Entry]) -> Result<()> {
    let outcome = plan_delivery(ctx, entries, Some(0))?;
    if let Some(pending) = outcome.pending {
        confirm_delivery(&ctx.session, &pending)?;
    }
    Ok(())
}

/// Plans a DSH catalog delivery with an explicit correlation `message_id` and
/// unique `delivery_id`. Preserves concurrent `last_read` stamps.
pub(crate) fn plan_dsh_delivery(
    ctx: &Context,
    entries: &[Entry],
    diagnostics: &[crate::catalog::ScanDiagnostic],
    message_id: &str,
    force: bool,
) -> Result<(Option<String>, Option<String>)> {
    let root = ensure_root_initialized()?;
    let mut state = load_session_state(&root, &ctx.session);

    let project_switched = state.project != ctx.project && state.delivered_digest.is_some();
    let digest = catalog_digest(entries);

    let mut current_map = BTreeMap::new();
    for e in entries {
        current_map.insert(
            format!("{}:{}", e.scope.as_str(), e.id),
            format!(
                "{}:{}:{}",
                e.revision, e.summary_stale as u8, e.needs_read as u8
            ),
        );
    }

    let content_changed = state.delivered_digest.as_deref() != Some(&digest);
    let has_diagnostics = !diagnostics.is_empty();
    let should_deliver = (force
        && (!entries.is_empty() || has_diagnostics || state.delivered_digest.is_some()))
        || project_switched
        || state.pending_delivery
        || (content_changed && !entries.is_empty())
        || (content_changed && state.delivered_digest.is_some())
        || (has_diagnostics && content_changed)
        || (has_diagnostics && state.delivered_digest.is_none());

    if !should_deliver {
        if state.project != ctx.project {
            state.project = ctx.project.clone();
            save_session_state(&root, &ctx.session, &state);
        }
        return Ok((None, None));
    }

    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut removed = Vec::new();

    if !project_switched && !state.delivered_entries.is_empty() && !state.pending_delivery {
        for (k, v) in &current_map {
            match state.delivered_entries.get(k) {
                None => added.push(k.clone()),
                Some(old) if old != v => modified.push(k.clone()),
                Some(_) => {}
            }
        }
        for k in state.delivered_entries.keys() {
            if !current_map.contains_key(k) {
                removed.push(k.clone());
            }
        }
    }

    let p = page(entries, None)?;
    let page_json = serde_json::to_string(&p).unwrap_or_else(|_| "{}".to_string());

    let mut header = String::from("Cuenib 记忆目录（先看目录，需要正文再调用 memory_read）：\n");
    if project_switched {
        header.push_str("工作区已切换，旧项目记忆索引已失效。\n");
    } else if !added.is_empty() || !modified.is_empty() || !removed.is_empty() {
        header.push_str(&format!(
            "增量变更：新增 {}，修改 {}，移除 {}。\n",
            added.len(),
            modified.len(),
            removed.len()
        ));
    }
    if has_diagnostics {
        header.push_str(&format!(
            "诊断提示：有 {} 个文件异常被跳过，请按需排查（不会泄露正文）。\n",
            diagnostics.len()
        ));
    }
    if p.warn {
        header.push_str("提示：目录已接近 16 KiB 上限，建议整理或合并重复记忆。\n");
    }

    let mut message = format!("{header}{page_json}");
    if message.len() > MAX_INDEX_BYTES {
        message = page_json;
    }

    let delivery_id = crate::host::random_hex(16)?;
    state.project = ctx.project.clone();
    state.pending_delivery = true;
    state.pending_delivery_id = Some(delivery_id.clone());
    state.pending_message_id = Some(message_id.to_string());
    state.pending_digest = Some(digest);
    state.pending_entries = current_map;
    state.pending_project = ctx.project.clone();
    save_session_state(&root, &ctx.session, &state);

    Ok((Some(message), Some(delivery_id)))
}

/// Confirms a DSH catalog delivery only when the committed message ID, delivery ID,
/// and active project scope match the currently pending batch. Never overwrites
/// concurrent `last_read` stamps.
pub(crate) fn confirm_dsh_delivery(
    session_id: &str,
    project: Option<&str>,
    message_id: &str,
    delivery_id: &str,
) -> Result<bool> {
    let root = ensure_root_initialized()?;
    let mut state = load_session_state(&root, session_id);
    let matches = state.pending_delivery
        && state.pending_delivery_id.as_deref() == Some(delivery_id)
        && state.pending_message_id.as_deref() == Some(message_id)
        && state.pending_project.as_deref() == project;

    if !matches {
        return Ok(false);
    }

    state.project = state.pending_project.clone();
    state.delivered_digest = state.pending_digest.take();
    state.delivered_entries = std::mem::take(&mut state.pending_entries);
    state.delivered_message_id = Some(message_id.to_string());
    state.pending_delivery = false;
    state.pending_delivery_id = None;
    state.pending_message_id = None;
    state.pending_project = None;
    save_session_state(&root, session_id, &state);
    Ok(true)
}
