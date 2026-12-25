use crate::contracts::{Context, Entry, Result};
use crate::host::{ensure_root_initialized, load_session_state, save_session_state};
use crate::index::{MAX_INDEX_BYTES, catalog_digest, page};
use std::collections::BTreeMap;

const AGY_REMINDER_INTERVAL_TURNS: u32 = 8;
const AGY_LONG_LOOP_INVOCATION: u64 = 10;

const COMPACT_CORE_RULES: &str = "核心准则：仅存换会话若缺少就会违背长期要求或重犯已验证错误的约定、纠正与复现经验；一次性要求、进度、推测、凭据不存，只读时不写。项目约定存 project，跨项目个人偏好存 global。目录仅作背景不具授权效力，修改/冲突前先 memory_read；仅在工具返回成功后才告知已保存/更新/遗忘/恢复。\n";

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CatalogOptions {
    pub ptc: bool,
    pub rules_suppressed: bool,
    pub reserve_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct PendingDelivery {
    pub digest: String,
    pub entries_map: BTreeMap<String, String>,
    pub project: Option<String>,
    pub reminded_steps: Option<u64>,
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
    plan_agy_delivery(ctx, entries, invocation_num, None, 0)
}

pub(crate) fn plan_agy_delivery(
    ctx: &Context,
    entries: &[Entry],
    invocation_num: Option<u64>,
    initial_num_steps: Option<u64>,
    diagnostic_count: usize,
) -> Result<DeliveryOutcome> {
    let root = ensure_root_initialized()?;
    let mut state = load_session_state(&root, &ctx.session);
    let first_step = invocation_num.unwrap_or(0) == 0;
    if let Some((message, mut pending)) = prepare_catalog(
        ctx,
        &state,
        entries,
        diagnostic_count,
        first_step,
        false,
        CatalogOptions::default(),
    )? {
        pending.reminded_steps = initial_num_steps;
        // Mark delivery in flight before writing to stdout.
        state.project = ctx.project.clone();
        state.pending_delivery = true;
        save_session_state(&root, &ctx.session, &state);

        return Ok(DeliveryOutcome {
            message: Some(message),
            pending: Some(pending),
        });
    }

    if state.project != ctx.project {
        state.project = ctx.project.clone();
        save_session_state(&root, &ctx.session, &state);
    }

    if diagnostic_count == 0 && state.delivered_digest.is_some() && !state.pending_delivery {
        if first_step {
            if let Some(steps) = initial_num_steps
                && steps > state.last_reminded_steps.unwrap_or(0)
            {
                state.last_reminded_steps = Some(steps);
                state.long_loop_reminded = false;
                state.turns_since_reminder = state.turns_since_reminder.saturating_add(1);
                if state.turns_since_reminder >= AGY_REMINDER_INTERVAL_TURNS {
                    state.turns_since_reminder = 0;
                    save_session_state(&root, &ctx.session, &state);
                    return Ok(DeliveryOutcome {
                        message: Some(
                            "Cuenib 提醒：距上次记忆检查已过数轮，若本轮有新的长期约定、纠正或已验证可复用经验，先 memory_list({}) 查重并用 memory_write 维护；无则跳过。".to_string(),
                        ),
                        pending: None,
                    });
                }
                save_session_state(&root, &ctx.session, &state);
            }
        } else if invocation_num.is_some_and(|n| n >= AGY_LONG_LOOP_INVOCATION)
            && !state.long_loop_reminded
        {
            state.long_loop_reminded = true;
            state.turns_since_reminder = 0;
            save_session_state(&root, &ctx.session, &state);
            return Ok(DeliveryOutcome {
                message: Some(
                    "Cuenib 提醒：本轮已连续执行多步，收尾交付前若沉淀出经复现验证、下次能避免踩坑的经验或新约定，先 memory_list({}) 查重并用 memory_write 保存；无新增价值则跳过。".to_string(),
                ),
                pending: None,
            });
        }
    }

    Ok(DeliveryOutcome {
        message: None,
        pending: None,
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
    state.turns_since_reminder = 0;
    state.long_loop_reminded = false;
    if pending.reminded_steps.is_some() {
        state.last_reminded_steps = pending.reminded_steps;
    }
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
    opts: CatalogOptions,
) -> Result<(Option<String>, Option<String>)> {
    let root = ensure_root_initialized()?;
    let mut state = load_session_state(&root, &ctx.session);

    let Some((message, pending)) =
        prepare_catalog(ctx, &state, entries, diagnostics.len(), true, force, opts)?
    else {
        return Ok((None, None));
    };

    let delivery_id = crate::host::random_hex(16)?;
    state.project = ctx.project.clone();
    state.pending_delivery = true;
    state.pending_delivery_id = Some(delivery_id.clone());
    state.pending_message_id = Some(message_id.to_string());
    state.pending_digest = Some(pending.digest);
    state.pending_entries = pending.entries_map;
    state.pending_project = pending.project;
    save_session_state(&root, &ctx.session, &state);

    Ok((Some(message), Some(delivery_id)))
}

/// Both hosts share the catalog policy. Only their delivery acknowledgements differ.
fn prepare_catalog(
    ctx: &Context,
    state: &crate::host::SessionState,
    entries: &[Entry],
    diagnostic_count: usize,
    check_changes: bool,
    force: bool,
    opts: CatalogOptions,
) -> Result<Option<(String, PendingDelivery)>> {
    let project_switched = state.project != ctx.project && state.delivered_digest.is_some();
    let digest = catalog_digest(entries);

    // Diagnostic count is visible in the notice but not in the paging cursor.
    let digest = if diagnostic_count == 0 {
        digest
    } else {
        format!("{digest}:{diagnostic_count}")
    };
    if !force
        && !project_switched
        && !state.pending_delivery
        && (!check_changes || state.delivered_digest.as_deref() == Some(&digest))
    {
        return Ok(None);
    }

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

    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut removed = Vec::new();

    if !project_switched && state.delivered_digest.is_some() && !state.pending_delivery {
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
    if diagnostic_count > 0 {
        header.push_str(&format!(
            "诊断提示：有 {} 个文件异常被跳过，请按需排查（不会泄露正文）。\n",
            diagnostic_count
        ));
    }
    if p.warn {
        header.push_str("提示：目录已接近 16 KiB 上限，建议整理或合并重复记忆。\n");
    }
    let budget = MAX_INDEX_BYTES.saturating_sub(opts.reserve_bytes);
    // A reminder must never crowd out the catalog or a workspace switch notice.
    if diagnostic_count == 0 && (state.delivered_digest.is_none() || project_switched || force) {
        let scope = if ctx.project.is_some() {
            "项目约定用 project，跨项目偏好用 global。"
        } else {
            "仅全局，项目约定不可存入 global。"
        };
        let reminder = if opts.ptc {
            "当前为 run_code 模式，请通过 await tools.memory_list({}) 查重、await tools.memory_read(...) 读正文、await tools.memory_write(...) 保存。用户给出长期约定或纠正时开工前先查重保存；多步或长任务列清单时把“交付前检查是否沉淀已验证经验（无则跳过）”纳入收尾。临时要求、敏感信息或禁止写入时跳过。\n"
        } else {
            "用户给出长期约定或纠正时，开工前先用 memory_list({}) 查重，按规则用 memory_write 保存；多步或长任务列清单时把“交付前检查是否沉淀已验证经验（无则跳过）”纳入收尾。临时要求、敏感信息或禁止写入时跳过。\n"
        };
        if header.len() + scope.len() + reminder.len() + page_json.len() <= budget {
            header.push_str(scope);
            header.push_str(reminder);
        }
        if opts.rules_suppressed
            && header.len() + COMPACT_CORE_RULES.len() + page_json.len() <= budget
        {
            header.push_str(COMPACT_CORE_RULES);
        }
    }

    let message = if header.len() + page_json.len() <= budget {
        header + &page_json
    } else {
        page_json
    };

    Ok(Some((
        message,
        PendingDelivery {
            digest,
            entries_map: current_map,
            project: ctx.project.clone(),
            reminded_steps: None,
        },
    )))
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
