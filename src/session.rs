use crate::contracts::{Context, Entry, Result};
use crate::host::{
    PendingTaskCandidate, SessionState, ensure_root_initialized, load_session_state,
    save_session_state, sha256_hex, try_save_session_state,
};
use crate::index::{MAX_INDEX_BYTES, catalog_digest, page};
use crate::windows::SessionLock;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const AGY_REMINDER_INTERVAL_TURNS: u32 = 8;
const AGY_LONG_LOOP_INVOCATION: u64 = 10;
const AGY_TASK_MIN_INVOCATION: u64 = 8;
const AGY_AUTO_REMINDER_MIN_GAP: u64 = 10;
const AGY_AUTO_REMINDER_MAX_PER_TURN: u8 = 2;
const AGY_MUTATION_COOLDOWN_CALLS: u64 = 5;
const AGY_SEEN_TOOL_CALL_CAP: usize = 16;

const REMINDER_CORRECTION: &str = "Cuenib 提醒：若本轮包含新的长期约定、偏好变更或纠正，请先 memory_list({}) 查重并用 memory_write 维护；若仅本次生效或无新增价值则跳过。";
const REMINDER_STAGE: &str = "Cuenib 提醒：若刚验证了下次易重犯且仓库难以说明的经验，请先 memory_list({}) 查重后维护；无则继续。";
const REMINDER_WRAPUP: &str = "Cuenib 提醒：任务清单已全部完成，若有已验证的新经验或发现旧记忆失效，请先 memory_list({}) 查重并核对适用范围、保留仍有效的约定，无则跳过。";
const REMINDER_LONG_LOOP: &str = "Cuenib 提醒：本轮已连续执行多步，收尾交付前若沉淀出经复现验证、下次能避免踩坑的经验或新约定，先 memory_list({}) 查重并用 memory_write 保存；无新增价值则跳过。";
const REMINDER_INTERVAL: &str = "Cuenib 提醒：距上次记忆检查已过数轮，若本轮有新的长期约定、纠正或已验证可复用经验，先 memory_list({}) 查重并用 memory_write 维护；无则跳过。";

const COMPACT_CORE_RULES: &str = "核心准则：仅存长期约定、纠正与复现经验，摘要标适用范围；临时要求/一次失败/凭据不存，只读不写。长期纠正先 memory_read 再局部更新并保留有效约定；冲突以仓库现行规则为准，不自动改写。\n";

fn contains_any(lower: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|p| lower.contains(p))
}

fn is_clause_separator(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '。' | '！' | '？' | '；' | '，' | ',' | '.' | '!' | '?' | ';' | '：' | ':'
    )
}

fn find_word_boundary(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let mut start = from;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let end = pos + needle.len();
        let before_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return Some(pos);
        }
        start = pos + needle.len().max(1);
    }
    None
}

fn matches_zh_negated_save(clause: &str, explicit_rule: bool) -> bool {
    // A rule about storing application data can itself be worth remembering.
    let targets_memory = |after: &str| {
        if contains_any(
            after,
            &["记忆", "记住", "记下来", "记一下", "记入", "存下来"],
        ) {
            return true;
        }
        if let Some(object) = ["保存", "记录", "写入", "存"]
            .iter()
            .find_map(|verb| after.strip_prefix(verb))
        {
            let object = object.trim();
            return !explicit_rule
                || object.is_empty()
                || object.starts_with(['这', '此', '它', '到', '入']);
        }
        contains_any(after, &["保存", "记录", "落盘"])
    };
    for (pos, _) in clause.match_indices('不') {
        let after = &clause[pos + '不'.len_utf8()..];
        if !after.starts_with("存在")
            && ["写入", "保存", "记录", "记住", "存"]
                .iter()
                .any(|v| after.starts_with(v))
            && targets_memory(after)
        {
            return true;
        }
    }
    const NEG_WORDS: &[&str] = &[
        "不要",
        "别",
        "不用",
        "不需要",
        "无需",
        "不必",
        "不准",
        "不允许",
        "不可",
        "禁止",
        "勿",
        "无须",
        "切勿",
    ];
    for neg in NEG_WORDS {
        let mut from = 0;
        while let Some(rel) = clause[from..].find(neg) {
            let pos = from + rel;
            let after_pos = pos + neg.len();
            let after = &clause[after_pos..];
            // "不要忘" / "别忘" express "remember", not suppression.
            if (*neg == "不要" || *neg == "别") && after.starts_with('忘') {
                from = after_pos;
                continue;
            }
            if (*neg == "不要" || *neg == "别" || *neg == "不用")
                && (after == "记" || after == "存")
            {
                return true;
            }
            if !after.starts_with("存在") && targets_memory(after) {
                return true;
            }
            from = after_pos;
        }
    }
    false
}

fn matches_en_negated_save(clause: &str) -> bool {
    const EN_NEG_WORDS: &[&str] = &[
        "don't",
        "do not",
        "dont",
        "never",
        "no need to",
        "avoid",
        "skip",
        "stop",
        "not to",
        "refrain from",
    ];
    const EN_TARGETS: &[&str] = &["remember", "memory"];
    for neg in EN_NEG_WORDS {
        let mut from = 0;
        while let Some(pos) = find_word_boundary(clause, neg, from) {
            let after_pos = pos + neg.len();
            let after = &clause[after_pos..];
            // "don't forget" / "do not forget" / "never forget" mean remember.
            if after.trim_start().starts_with("forget") {
                from = after_pos;
                continue;
            }
            if EN_TARGETS
                .iter()
                .any(|t| find_word_boundary(after, t, 0).is_some())
            {
                return true;
            }
            if !clause.contains("file")
                && (find_word_boundary(clause, "save", after_pos).is_some()
                    || find_word_boundary(clause, "store", after_pos).is_some())
            {
                return true;
            }
            from = after_pos;
        }
    }
    false
}

fn matches_suppression(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    const DIRECT_PATTERNS: &[&str] = &[
        "禁止记忆",
        "关闭记忆",
        "no memory",
        "disable memory",
        "skip memory",
        "只读",
        "仅阅读",
        "只看别改",
        "只看不改",
        "不要修改",
        "别改任何文件",
        "read-only",
        "read only",
        "do not modify",
        "don't modify",
        "仅本次",
        "仅这一次",
        "只这一次",
        "就这一次",
        "仅限本次",
        "一次性要求",
        "一次性任务",
        "一次性处理",
        "临时改一下",
        "临时用一次",
        "本次临时",
        "不用长期",
        "不是长期",
        "this time only",
        "only this time",
        "just this once",
        "one-off",
        "one off",
        "for now only",
        "temporarily only",
    ];
    let remember = trimmed.starts_with("请记住") || trimmed.starts_with("记住");
    for raw_clause in trimmed.split(is_clause_separator) {
        let clause = raw_clause.trim();
        if clause.is_empty() {
            continue;
        }
        let lower = clause.to_ascii_lowercase();
        let explicit_rule =
            remember && contains_any(clause, &["以后", "今后", "一律", "始终", "默认"]);
        if contains_any(&lower, DIRECT_PATTERNS)
            || matches_zh_negated_save(&lower, explicit_rule)
            || matches_en_negated_save(&lower)
        {
            return true;
        }
    }
    false
}

fn matches_correction(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "记住",
        "记下来",
        "记一下",
        "存到记忆",
        "写入记忆",
        "保存记忆",
        "保存约定",
        "保存偏好",
        "不要忘",
        "别忘",
        "remember",
        "keep in mind",
        "save to memory",
        "save this memory",
        "以后",
        "今后",
        "下次都",
        "下次统一",
        "下次默认",
        "下次别",
        "下次不要",
        "下次记得",
        "下次改用",
        "从现在起",
        "默认统一",
        "默认都",
        "默认一律",
        "默认改用",
        "默认使用",
        "默认用",
        "统一改用",
        "统一使用",
        "统一用",
        "长期约定",
        "长期规范",
        "长期偏好",
        "长期规则",
        "偏好",
        "from now on",
        "by default",
        "i prefer",
        "my preference",
        "always use",
        "never use",
        "别再用",
        "不要再用",
        "别再",
        "不要再",
        "改成统一用",
        "全部改用",
        "don't use",
        "do not use",
        "stop using",
        "switch to",
    ];
    if contains_any(&lower, PATTERNS) {
        return true;
    }
    let has_neg = lower.contains("别用") || lower.contains("不要用");
    let has_rep = lower.contains("改用") || lower.contains("换成");
    has_neg && has_rep
}

fn user_input_digest(text: Option<&str>) -> Option<String> {
    let trimmed = text?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(sha256_hex(trimmed.as_bytes())[..32].to_string())
}

enum ParsedChecklist {
    Malformed,
    Unusable,
    Valid {
        fingerprint: String,
        total: u32,
        done: u32,
    },
}

fn parse_agy_steps(args: &Value) -> ParsedChecklist {
    let Some(arr) = args.get("steps").and_then(Value::as_array) else {
        return ParsedChecklist::Malformed;
    };
    let mut identities = BTreeSet::new();
    let mut fp_input = String::new();
    let mut done: u32 = 0;

    for item in arr {
        let Some(obj) = item.as_object() else {
            return ParsedChecklist::Malformed;
        };
        let Some(title) = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ParsedChecklist::Malformed;
        };
        let Some(status) = obj.get("status").and_then(Value::as_str) else {
            return ParsedChecklist::Malformed;
        };
        let id_opt: Option<String> = match obj.get("id") {
            Some(Value::String(s)) => {
                let t = s.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_string())
                }
            }
            Some(Value::Number(n)) => n
                .as_i64()
                .map(|v| v.to_string())
                .or_else(|| n.as_u64().map(|v| v.to_string())),
            _ => None,
        };
        let identity = match &id_opt {
            Some(id) => format!("id:{}:{id}", id.len()),
            None => format!("t:{}:{title}", title.len()),
        };
        if !identities.insert(identity) {
            return ParsedChecklist::Unusable;
        }
        match &id_opt {
            Some(id) => {
                fp_input.push_str(&format!("1:{}:{id}|{}:{title}\n", id.len(), title.len()))
            }
            None => fp_input.push_str(&format!("0:0:|{}:{title}\n", title.len())),
        }
        if status == "done" {
            done = done.saturating_add(1);
        }
    }

    if arr.len() < 2 {
        return ParsedChecklist::Unusable;
    }

    let total = u32::try_from(arr.len()).unwrap_or(u32::MAX);
    let fingerprint = sha256_hex(fp_input.as_bytes())[..32].to_string();
    ParsedChecklist::Valid {
        fingerprint,
        total,
        done,
    }
}

pub(crate) fn observe_agy_steps(
    ctx: &Context,
    args: &Value,
    tool_call_id: Option<&str>,
    step_idx: Option<u64>,
) {
    let parsed = parse_agy_steps(args);
    if matches!(parsed, ParsedChecklist::Malformed) {
        return;
    }
    let Ok(root) = ensure_root_initialized() else {
        return;
    };
    let Ok(_lock) = SessionLock::acquire(&root, &ctx.session) else {
        return;
    };
    let mut state = load_session_state(&root, &ctx.session);
    if state.delivered_digest.is_none() || state.project != ctx.project {
        return;
    }
    let call_id = tool_call_id.map(str::trim).filter(|s| !s.is_empty());
    if let Some(id) = call_id
        && state.task.seen_tool_call_ids.iter().any(|seen| seen == id)
    {
        return;
    }
    if let Some(idx) = step_idx {
        if state.last_reminded_steps.is_some_and(|s| idx < s) {
            return;
        }
        if state.task.last_step_idx.is_some_and(|last| idx <= last) {
            return;
        }
    }

    let mut changed = false;
    match parsed {
        ParsedChecklist::Malformed => return,
        ParsedChecklist::Unusable => {
            if state.task.clear_checklist() {
                changed = true;
            }
        }
        ParsedChecklist::Valid {
            fingerprint,
            total,
            done,
        } => {
            let is_new_or_replaced =
                state.task.checklist_fingerprint.as_deref() != Some(fingerprint.as_str());
            if is_new_or_replaced {
                state.task.checklist_fingerprint = Some(fingerprint);
                state.task.checklist_total = total;
                state.task.checklist_max_done = done;
                state.task.checklist_last_done = done;
                state.task.checklist_all_completed = done == total;
                state.task.pending_candidate = None;
                state.task.progress_anchor_pending = true;
                changed = true;
            } else {
                let prev_max = state.task.checklist_max_done;
                let prev_last = state.task.checklist_last_done;
                let all_done = done == total;
                if done > prev_max {
                    state.task.checklist_max_done = done;
                    state.task.checklist_last_done = done;
                    state.task.checklist_all_completed = all_done;
                    state.task.progress_anchor_pending = true;
                    state.task.pending_candidate = Some(if all_done {
                        PendingTaskCandidate::Wrapup
                    } else {
                        PendingTaskCandidate::Stage
                    });
                    changed = true;
                } else if done < prev_last {
                    state.task.checklist_last_done = done;
                    state.task.checklist_all_completed = false;
                    state.task.pending_candidate = None;
                    changed = true;
                } else if state.task.checklist_last_done != done
                    || state.task.checklist_all_completed != all_done
                {
                    state.task.checklist_last_done = done;
                    state.task.checklist_all_completed = all_done;
                    changed = true;
                }
            }
        }
    }

    if let Some(idx) = step_idx {
        state.task.last_step_idx = Some(idx);
        changed = true;
    }
    if let Some(id) = call_id {
        state.task.seen_tool_call_ids.push(id.to_string());
        if state.task.seen_tool_call_ids.len() > AGY_SEEN_TOOL_CALL_CAP {
            let extra = state.task.seen_tool_call_ids.len() - AGY_SEEN_TOOL_CALL_CAP;
            state.task.seen_tool_call_ids.drain(0..extra);
        }
        changed = true;
    }

    if changed {
        save_session_state(&root, &ctx.session, &state);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CatalogOptions {
    pub ptc: bool,
    pub rules_suppressed: bool,
    pub reserve_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct PendingDelivery {
    pub delivery_id: String,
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

/// Holds `SessionLock` and the in-memory `SessionState` across hook stdout flush
/// so confirmation writes immediately without re-opening or re-reading the just-written
/// session file. Dropping without calling [`Self::confirm`] releases the lock cleanly
/// while leaving `pending_delivery = true` on disk for crash recovery.
pub(crate) struct LockedDelivery {
    root: PathBuf,
    session_id: String,
    _lock: SessionLock,
    state: SessionState,
    pending: PendingDelivery,
}

impl LockedDelivery {
    pub(crate) fn confirm(mut self) -> Result<()> {
        apply_confirmed_delivery(&mut self.state, &self.pending);
        if !try_save_session_state(&self.root, &self.session_id, &self.state) {
            return Err(crate::contracts::CuenibError::io(
                "failed to persist confirmed delivery state",
            ));
        }
        Ok(())
    }
}

fn apply_confirmed_delivery(state: &mut SessionState, pending: &PendingDelivery) {
    state.project = pending.project.clone();
    state.delivered_digest = Some(pending.digest.clone());
    state.delivered_entries = pending.entries_map.clone();
    state.pending_delivery = false;
    state.pending_delivery_id = None;
    state.pending_project = None;
    state.turns_since_reminder = 0;
    state.long_loop_reminded = false;
    if pending.reminded_steps.is_some() {
        state.last_reminded_steps = pending.reminded_steps;
    }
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
    plan_agy_delivery(ctx, entries, invocation_num, None, 0, None, false)
}

#[allow(dead_code)]
pub(crate) fn plan_agy_delivery(
    ctx: &Context,
    entries: &[Entry],
    invocation_num: Option<u64>,
    initial_num_steps: Option<u64>,
    diagnostic_count: usize,
    last_user_input: Option<&str>,
    is_subagent: bool,
) -> Result<DeliveryOutcome> {
    plan_agy_delivery_locked(
        ctx,
        entries,
        invocation_num,
        initial_num_steps,
        diagnostic_count,
        last_user_input,
        is_subagent,
    )
    .map(|(outcome, _)| outcome)
}

pub(crate) fn plan_agy_delivery_locked(
    ctx: &Context,
    entries: &[Entry],
    invocation_num: Option<u64>,
    initial_num_steps: Option<u64>,
    diagnostic_count: usize,
    last_user_input: Option<&str>,
    is_subagent: bool,
) -> Result<(DeliveryOutcome, Option<LockedDelivery>)> {
    let root = ensure_root_initialized()?;
    let first_step = invocation_num.unwrap_or(0) == 0;

    // Fast path: read without lock and avoid locking/writing on ordinary
    // mid-turn steps that neither deliver a catalog nor mutate reminder state.
    let probe = load_session_state(&root, &ctx.session);
    let needs_catalog = prepare_catalog(
        ctx,
        &probe,
        entries,
        diagnostic_count,
        first_step,
        false,
        CatalogOptions::default(),
    )?
    .is_some();
    let project_changed = probe.project != ctx.project;
    let is_new_turn_probe = first_step
        && initial_num_steps.is_some_and(|steps| steps > probe.last_reminded_steps.unwrap_or(0));
    // A failed turn-start save can leave the previous input's state on disk.
    // Recover only suppression, never replay the correction or reset the budget.
    let recover_suppression = !first_step
        && !is_subagent
        && !probe.task.turn_suppressed
        && last_user_input.is_some_and(|text| {
            user_input_digest(Some(text)) != probe.task.last_user_input_hash
                && matches_suppression(text)
        });
    let needs_mid_turn_work = !first_step
        && diagnostic_count == 0
        && probe.delivered_digest.is_some()
        && !probe.pending_delivery
        && (recover_suppression
            || probe.task.progress_anchor_pending
            || probe.task.mutation_cooldown_pending
            || probe.task.pending_candidate.is_some()
            || (!is_subagent
                && !probe.task.turn_suppressed
                && !probe.task.wrapup_reminded
                && !probe.long_loop_reminded
                && !probe.task.stage_or_fallback_reminded
                && invocation_num.is_some_and(|inv| inv >= AGY_LONG_LOOP_INVOCATION)));

    if !needs_catalog && !project_changed && !is_new_turn_probe && !needs_mid_turn_work {
        return Ok((
            DeliveryOutcome {
                message: None,
                pending: None,
            },
            None,
        ));
    }

    let _lock = SessionLock::acquire(&root, &ctx.session)?;
    let mut state = load_session_state(&root, &ctx.session);
    let project_switched = state.project != ctx.project && state.delivered_digest.is_some();
    let is_new_turn = first_step
        && (state.delivered_digest.is_none()
            || initial_num_steps
                .is_some_and(|steps| steps > state.last_reminded_steps.unwrap_or(0)));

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
        if project_switched || is_new_turn {
            state.task.reset_turn();
            if is_new_turn && !is_subagent {
                if let Some(hash) = user_input_digest(last_user_input) {
                    state.task.last_user_input_hash = Some(hash);
                }
                if last_user_input.is_some_and(matches_suppression) {
                    state.task.turn_suppressed = true;
                }
            }
        }
        if recover_suppression {
            state.task.turn_suppressed = true;
        }
        // Mark delivery in flight before writing to stdout without clobbering
        // previously confirmed baseline fields.
        let delivery_id = crate::host::random_hex(16)?;
        pending.delivery_id = delivery_id.clone();
        state.pending_delivery = true;
        state.pending_delivery_id = Some(delivery_id);
        state.pending_project = ctx.project.clone();
        if !try_save_session_state(&root, &ctx.session, &state) {
            return Err(crate::contracts::CuenibError::io(
                "failed to persist pending delivery state",
            ));
        }

        let locked = LockedDelivery {
            root,
            session_id: ctx.session.clone(),
            _lock,
            state,
            pending: pending.clone(),
        };
        return Ok((
            DeliveryOutcome {
                message: Some(message),
                pending: Some(pending),
            },
            Some(locked),
        ));
    }

    let mut dirty = false;
    if state.project != ctx.project {
        state.project = ctx.project.clone();
        state.task.reset_turn();
        dirty = true;
    }

    if recover_suppression {
        state.task.turn_suppressed = true;
        state.task.pending_candidate = None;
        dirty = true;
    }
    if diagnostic_count == 0 && state.delivered_digest.is_some() && !state.pending_delivery {
        if first_step {
            if let Some(steps) = initial_num_steps
                && steps > state.last_reminded_steps.unwrap_or(0)
            {
                state.last_reminded_steps = Some(steps);
                state.long_loop_reminded = false;
                state.task.reset_turn();

                if !is_subagent {
                    let input_hash = user_input_digest(last_user_input);
                    let is_new_input =
                        input_hash.is_some() && input_hash != state.task.last_user_input_hash;
                    if let Some(h) = input_hash {
                        state.task.last_user_input_hash = Some(h);
                    }
                    if last_user_input.is_some_and(matches_suppression) {
                        state.task.turn_suppressed = true;
                        save_session_state(&root, &ctx.session, &state);
                        return Ok((
                            DeliveryOutcome {
                                message: None,
                                pending: None,
                            },
                            None,
                        ));
                    }
                    if is_new_input && last_user_input.is_some_and(matches_correction) {
                        state.turns_since_reminder = 0;
                        let msg = if try_save_session_state(&root, &ctx.session, &state) {
                            Some(REMINDER_CORRECTION.to_string())
                        } else {
                            None
                        };
                        return Ok((
                            DeliveryOutcome {
                                message: msg,
                                pending: None,
                            },
                            None,
                        ));
                    }
                    state.turns_since_reminder = state.turns_since_reminder.saturating_add(1);
                    if state.turns_since_reminder >= AGY_REMINDER_INTERVAL_TURNS {
                        state.turns_since_reminder = 0;
                        let msg = if try_save_session_state(&root, &ctx.session, &state) {
                            Some(REMINDER_INTERVAL.to_string())
                        } else {
                            None
                        };
                        return Ok((
                            DeliveryOutcome {
                                message: msg,
                                pending: None,
                            },
                            None,
                        ));
                    }
                }
                save_session_state(&root, &ctx.session, &state);
                return Ok((
                    DeliveryOutcome {
                        message: None,
                        pending: None,
                    },
                    None,
                ));
            }
        } else if let Some(inv) = invocation_num {
            if state.task.progress_anchor_pending {
                state.task.progress_anchor_pending = false;
                state.task.last_progress_inv = Some(inv.saturating_sub(1));
                dirty = true;
            }
            if state.task.mutation_cooldown_pending {
                state.task.mutation_cooldown_pending = false;
                state.task.mutation_cooldown_until_inv =
                    Some(inv.saturating_add(AGY_MUTATION_COOLDOWN_CALLS));
                dirty = true;
            }
            let candidate = state.task.pending_candidate.take();
            if candidate.is_some() {
                dirty = true;
            }

            if !is_subagent && !state.task.turn_suppressed && !state.task.wrapup_reminded {
                let in_cooldown = state
                    .task
                    .mutation_cooldown_until_inv
                    .is_some_and(|until| inv < until);
                let distance_ok = state
                    .task
                    .last_auto_call_index
                    .is_none_or(|prev| inv.saturating_sub(prev) >= AGY_AUTO_REMINDER_MIN_GAP);
                let budget_ok = state.task.auto_reminder_count < AGY_AUTO_REMINDER_MAX_PER_TURN;

                if candidate == Some(PendingTaskCandidate::Wrapup)
                    && inv >= AGY_TASK_MIN_INVOCATION
                    && !in_cooldown
                    && distance_ok
                    && budget_ok
                {
                    state.task.wrapup_reminded = true;
                    state.task.last_auto_call_index = Some(inv);
                    state.task.auto_reminder_count =
                        state.task.auto_reminder_count.saturating_add(1);
                    state.turns_since_reminder = 0;
                    let msg = if try_save_session_state(&root, &ctx.session, &state) {
                        Some(REMINDER_WRAPUP.to_string())
                    } else {
                        None
                    };
                    return Ok((
                        DeliveryOutcome {
                            message: msg,
                            pending: None,
                        },
                        None,
                    ));
                }

                if candidate == Some(PendingTaskCandidate::Stage)
                    && !state.task.stage_or_fallback_reminded
                    && inv >= AGY_TASK_MIN_INVOCATION
                    && !in_cooldown
                    && distance_ok
                    && budget_ok
                {
                    state.task.stage_or_fallback_reminded = true;
                    state.long_loop_reminded = true;
                    state.task.last_auto_call_index = Some(inv);
                    state.task.auto_reminder_count =
                        state.task.auto_reminder_count.saturating_add(1);
                    state.turns_since_reminder = 0;
                    let msg = if try_save_session_state(&root, &ctx.session, &state) {
                        Some(REMINDER_STAGE.to_string())
                    } else {
                        None
                    };
                    return Ok((
                        DeliveryOutcome {
                            message: msg,
                            pending: None,
                        },
                        None,
                    ));
                }

                let stall_eligible = if state.task.has_checklist() {
                    !state.task.checklist_all_completed
                        && inv >= AGY_LONG_LOOP_INVOCATION
                        && state
                            .task
                            .last_progress_inv
                            .is_some_and(|p| inv.saturating_sub(p) >= AGY_LONG_LOOP_INVOCATION)
                } else {
                    inv >= AGY_LONG_LOOP_INVOCATION
                };

                if stall_eligible
                    && !state.long_loop_reminded
                    && !state.task.stage_or_fallback_reminded
                    && distance_ok
                    && budget_ok
                {
                    state.long_loop_reminded = true;
                    state.task.stage_or_fallback_reminded = true;
                    state.task.last_auto_call_index = Some(inv);
                    state.task.auto_reminder_count =
                        state.task.auto_reminder_count.saturating_add(1);
                    state.turns_since_reminder = 0;
                    let msg = if try_save_session_state(&root, &ctx.session, &state) {
                        Some(REMINDER_LONG_LOOP.to_string())
                    } else {
                        None
                    };
                    return Ok((
                        DeliveryOutcome {
                            message: msg,
                            pending: None,
                        },
                        None,
                    ));
                }
            }
        }
    }

    if dirty {
        save_session_state(&root, &ctx.session, &state);
    }

    Ok((
        DeliveryOutcome {
            message: None,
            pending: None,
        },
        None,
    ))
}

/// Clears `pending_delivery` and records the delivered catalog digest after stdout flush.
/// Ignores stale/late confirmations whose batch `delivery_id` or project scope no longer match.
pub fn confirm_delivery(session_id: &str, pending: &PendingDelivery) -> Result<()> {
    let root = ensure_root_initialized()?;
    let _lock = SessionLock::acquire(&root, session_id)?;
    let mut state = load_session_state(&root, session_id);
    let matches = state.pending_delivery
        && !pending.delivery_id.is_empty()
        && state.pending_delivery_id.as_deref() == Some(pending.delivery_id.as_str())
        && state.pending_project == pending.project;
    if !matches {
        return Ok(());
    }
    apply_confirmed_delivery(&mut state, pending);
    if !try_save_session_state(&root, session_id, &state) {
        return Err(crate::contracts::CuenibError::io(
            "failed to persist confirmed delivery state",
        ));
    }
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
    state.pending_delivery = true;
    state.pending_delivery_id = Some(delivery_id.clone());
    state.pending_message_id = Some(message_id.to_string());
    state.pending_digest = Some(pending.digest);
    state.pending_entries = pending.entries_map;
    state.pending_project = pending.project;
    if !try_save_session_state(&root, &ctx.session, &state) {
        return Err(crate::contracts::CuenibError::io(
            "failed to persist pending DSH delivery state",
        ));
    }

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
            delivery_id: String::new(),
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
    if !try_save_session_state(&root, session_id, &state) {
        return Err(crate::contracts::CuenibError::io(
            "failed to persist confirmed DSH delivery state",
        ));
    }
    Ok(true)
}
