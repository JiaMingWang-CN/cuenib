import { createHash, randomUUID } from 'node:crypto';

const CATALOG_SOURCE_KIND = 'cuenib-catalog';
const REMINDER_SOURCE_KIND = 'cuenib-reminder';
const REMINDER_INTERVAL_TURNS = 8;
const LONG_LOOP_STEP_THRESHOLD = 12;
const TASK_MIN_CALL_INDEX = 8;
const AUTO_REMINDER_MIN_GAP = 10;
const AUTO_REMINDER_MAX_PER_TURN = 2;
const MUTATION_COOLDOWN_CALLS = 5;
const STALL_PROGRESS_GAP_CALLS = 11;

const CLAUSE_SPLIT_RE = /[\r\n。！？；，,.!?;：:]+/;

const DIRECT_SUPPRESSION_PATTERNS = [
  '禁止记忆',
  '关闭记忆',
  'no memory',
  'disable memory',
  'skip memory',
  '只读',
  '仅阅读',
  '只看别改',
  '只看不改',
  '不要修改',
  '别改任何文件',
  'read-only',
  'read only',
  'do not modify',
  "don't modify",
  '仅本次',
  '仅这一次',
  '只这一次',
  '就这一次',
  '仅限本次',
  '一次性要求',
  '一次性任务',
  '一次性处理',
  '临时改一下',
  '临时用一次',
  '本次临时',
  '不用长期',
  '不是长期',
  'this time only',
  'only this time',
  'just this once',
  'one-off',
  'one off',
  'for now only',
  'temporarily only',
];

const ZH_NEG_WORDS = [
  '不要',
  '别',
  '不用',
  '不需要',
  '无需',
  '不必',
  '不准',
  '不允许',
  '不可',
  '禁止',
  '勿',
  '无须',
  '切勿',
];
const EN_NEG_WORDS = [
  "don't",
  'do not',
  'dont',
  'never',
  'no need to',
  'avoid',
  'skip',
  'stop',
  'not to',
  'refrain from',
];
const EN_SAVE_TARGETS = ['remember', 'memory'];

function isAsciiAlphaNum(ch) {
  if (!ch) return false;
  const code = ch.charCodeAt(0);
  return (
    (code >= 48 && code <= 57) ||
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122)
  );
}

function findWordBoundary(haystack, needle, from = 0) {
  let start = from;
  while (start <= haystack.length) {
    const pos = haystack.indexOf(needle, start);
    if (pos === -1) return -1;
    const end = pos + needle.length;
    const beforeOk = pos === 0 || !isAsciiAlphaNum(haystack[pos - 1]);
    const afterOk = end === haystack.length || !isAsciiAlphaNum(haystack[end]);
    if (beforeOk && afterOk) return pos;
    start = pos + Math.max(needle.length, 1);
  }
  return -1;
}

function matchesZhNegatedSave(clause, explicitRule) {
  const targetsMemory = (after) => {
    if (containsAny(after, ['记忆', '记住', '记下来', '记一下', '记入', '存下来'])) return true;
    const verb = ['保存', '记录', '写入', '存'].find((v) => after.startsWith(v));
    if (verb) {
      const object = after.slice(verb.length).trim();
      return !explicitRule || !object || /^[这此它到入]/.test(object);
    }
    return containsAny(after, ['保存', '记录', '落盘']);
  };
  for (const match of clause.matchAll(/不(?=写入|保存|记录|记住|存(?!在))/g)) {
    if (targetsMemory(clause.slice(match.index + 1))) return true;
  }
  for (const neg of ZH_NEG_WORDS) {
    let from = 0;
    while (from <= clause.length) {
      const pos = clause.indexOf(neg, from);
      if (pos === -1) break;
      const afterPos = pos + neg.length;
      const after = clause.slice(afterPos);
      // "不要忘" / "别忘" express "remember", not suppression.
      if ((neg === '不要' || neg === '别') && after.startsWith('忘')) {
        from = afterPos;
        continue;
      }
      if ((neg === '不要' || neg === '别' || neg === '不用') && (after === '记' || after === '存')) {
        return true;
      }
      if (!after.startsWith('存在') && targetsMemory(after)) {
        return true;
      }
      from = afterPos;
    }
  }
  return false;
}

function matchesEnNegatedSave(clause) {
  for (const neg of EN_NEG_WORDS) {
    let from = 0;
    while (from <= clause.length) {
      const pos = findWordBoundary(clause, neg, from);
      if (pos === -1) break;
      const afterPos = pos + neg.length;
      const after = clause.slice(afterPos);
      if (after.trimStart().startsWith('forget')) {
        from = afterPos;
        continue;
      }
      if (EN_SAVE_TARGETS.some((t) => findWordBoundary(after, t, 0) !== -1)) {
        return true;
      }
      if (
        !clause.includes('file') &&
        (findWordBoundary(clause, 'save', afterPos) !== -1 ||
          findWordBoundary(clause, 'store', afterPos) !== -1)
      ) {
        return true;
      }
      from = afterPos;
    }
  }
  return false;
}

const CORRECTION_PATTERNS = [
  '记住',
  '记下来',
  '记一下',
  '存到记忆',
  '写入记忆',
  '保存记忆',
  '保存约定',
  '保存偏好',
  '不要忘',
  '别忘',
  'remember',
  'keep in mind',
  'save to memory',
  'save this memory',
  '以后',
  '今后',
  '下次都',
  '下次统一',
  '下次默认',
  '下次别',
  '下次不要',
  '下次记得',
  '下次改用',
  '从现在起',
  '默认统一',
  '默认都',
  '默认一律',
  '默认改用',
  '默认使用',
  '默认用',
  '统一改用',
  '统一使用',
  '统一用',
  '长期约定',
  '长期规范',
  '长期偏好',
  '长期规则',
  '偏好',
  'from now on',
  'by default',
  'i prefer',
  'my preference',
  'always use',
  'never use',
  '别再用',
  '不要再用',
  '别再',
  '不要再',
  '改成统一用',
  '全部改用',
  "don't use",
  'do not use',
  'stop using',
  'switch to',
];

function containsAny(lower, patterns) {
  return patterns.some((p) => lower.includes(p));
}

function matchesSuppression(text) {
  const trimmed = String(text ?? '').trim();
  if (!trimmed) return false;
  const remember = /^请?记住/.test(trimmed);
  for (const rawClause of trimmed.split(CLAUSE_SPLIT_RE)) {
    const clause = rawClause.trim();
    if (!clause) continue;
    const lower = clause.toLowerCase();
    const explicitRule = remember && /以后|今后|一律|始终|默认/.test(clause);
    if (
      containsAny(lower, DIRECT_SUPPRESSION_PATTERNS) ||
      matchesZhNegatedSave(lower, explicitRule) ||
      matchesEnNegatedSave(lower)
    ) {
      return true;
    }
  }
  return false;
}

function matchesCorrection(text) {
  const trimmed = String(text ?? '').trim();
  if (!trimmed) return false;
  const lower = trimmed.toLowerCase();
  if (containsAny(lower, CORRECTION_PATTERNS)) return true;
  const hasNeg = lower.includes('别用') || lower.includes('不要用');
  const hasRep = lower.includes('改用') || lower.includes('换成');
  return hasNeg && hasRep;
}

function isMainSessionAgent(agent) {
  if (!agent || typeof agent !== 'object') return false;
  if (agent.isSubagent === true) return false;
  const session = agent.session;
  if (!session || typeof session !== 'object') return false;
  const header = session.header;
  if (header?.origin === 'subagent') return false;
  if (typeof header?.delegationDepth === 'number' && header.delegationDepth > 0) return false;
  return true;
}

function sameScope(a, b) {
  return Boolean(a && b && a.session === b.session && a.cwd === b.cwd && a.epoch === b.epoch);
}

function parseDshTodos(args) {
  const list = args?.todos;
  if (!Array.isArray(list)) return { kind: 'malformed' };
  const identities = new Set();
  let fpInput = '';
  let done = 0;

  for (const item of list) {
    if (!item || typeof item !== 'object') return { kind: 'malformed' };
    const title = typeof item.content === 'string' ? item.content.trim() : '';
    const status = typeof item.status === 'string' ? item.status : null;
    if (!title || status === null) return { kind: 'malformed' };

    let id = null;
    if (typeof item.id === 'string') {
      const t = item.id.trim();
      if (t) id = t;
    } else if (typeof item.id === 'number' && Number.isSafeInteger(item.id)) {
      id = String(item.id);
    }
    const identity = id !== null ? `id:${id.length}:${id}` : `t:${title.length}:${title}`;
    if (identities.has(identity)) return { kind: 'unusable' };
    identities.add(identity);

    fpInput += id !== null
      ? `1:${id.length}:${id}|${title.length}:${title}\n`
      : `0:0:|${title.length}:${title}\n`;
    if (status === 'completed') done += 1;
  }

  if (list.length < 2) return { kind: 'unusable' };
  const fingerprint = createHash('sha256').update(fpInput).digest('hex').slice(0, 32);
  return { kind: 'valid', fingerprint, total: list.length, done };
}

function wrapSystemReminder(text) {
  return `<system-reminder>\n${text}\n</system-reminder>`;
}

function isSurfaceVisible(session, messageId) {
  if (!messageId || !session?.surface || !Array.isArray(session.surface.nodes)) {
    return false;
  }
  const eventAt = typeof session.eventAt === 'function' ? (seq) => session.eventAt(seq) : null;
  if (!eventAt) {
    return false;
  }
  for (const seq of session.surface.nodes) {
    const ev = eventAt(seq);
    if (ev?.type === 'user/message' && ev.data?.id === messageId) {
      return true;
    }
  }
  return false;
}

function hasVisibleCatalogOnSurface(session) {
  if (!session?.surface || !Array.isArray(session.surface.nodes)) {
    return false;
  }
  const eventAt = typeof session.eventAt === 'function' ? (seq) => session.eventAt(seq) : null;
  if (!eventAt) {
    return false;
  }
  for (const seq of session.surface.nodes) {
    const ev = eventAt(seq);
    if (
      ev?.type === 'user/message' &&
      ev.data?.source?.kind === CATALOG_SOURCE_KIND &&
      ev.data?.source?.form !== 'notice'
    ) {
      return true;
    }
  }
  return false;
}

function createCatalogMessage(messageId, text, form = 'catalog') {
  return Object.freeze({
    id: messageId,
    role: 'user',
    content: Object.freeze([Object.freeze({ type: 'text', text: wrapSystemReminder(text) })]),
    source: Object.freeze({
      kind: CATALOG_SOURCE_KIND,
      form,
    }),
  });
}

function createReminderMessage(messageId, text) {
  return Object.freeze({
    id: messageId,
    role: 'user',
    content: Object.freeze([Object.freeze({ type: 'text', text: wrapSystemReminder(text) })]),
    source: Object.freeze({
      kind: REMINDER_SOURCE_KIND,
      form: 'reminder',
    }),
  });
}

function buildReminderText(mode, kind) {
  if (kind === 'stage') {
    return mode === 'ptc'
      ? 'Cuenib 提醒：若刚验证了下次易重犯且仓库难以说明的经验，请先 await tools.memory_list({}) 查重后维护；无则继续。'
      : 'Cuenib 提醒：若刚验证了下次易重犯且仓库难以说明的经验，请先 memory_list({}) 查重后维护；无则继续。';
  }
  if (kind === 'wrapup') {
    return mode === 'ptc'
      ? 'Cuenib 提醒：任务清单已全部完成，若有已验证的新经验或发现旧记忆失效，请先 await tools.memory_list({}) 查重并核对适用范围、保留仍有效的约定，无则跳过。'
      : 'Cuenib 提醒：任务清单已全部完成，若有已验证的新经验或发现旧记忆失效，请先 memory_list({}) 查重并核对适用范围、保留仍有效的约定，无则跳过。';
  }
  if (kind === 'correction') {
    return mode === 'ptc'
      ? 'Cuenib 提醒：若本轮包含新的长期约定、偏好变更或纠正，请先 await tools.memory_list({}) 查重并用 await tools.memory_write(...) 维护；若仅本次生效或无新增价值则跳过。'
      : 'Cuenib 提醒：若本轮包含新的长期约定、偏好变更或纠正，请先 memory_list({}) 查重并用 memory_write 维护；若仅本次生效或无新增价值则跳过。';
  }
  if (kind === 'long-loop') {
    return mode === 'ptc'
      ? 'Cuenib 提醒：本轮已连续执行多步，收尾交付前若沉淀出经复现验证、下次能避免踩坑的经验或新约定，请先 await tools.memory_list({}) 查重并用 await tools.memory_write(...) 保存；无新增价值则跳过。'
      : 'Cuenib 提醒：本轮已连续执行多步，收尾交付前若沉淀出经复现验证、下次能避免踩坑的经验或新约定，先 memory_list({}) 查重并用 memory_write 保存；无新增价值则跳过。';
  }
  return mode === 'ptc'
    ? 'Cuenib 提醒：若本轮有长期约定、纠偏或已验证可复用经验，请先 await tools.memory_list({}) 查重并用 await tools.memory_write(...) 维护；无则跳过。'
    : 'Cuenib 提醒：若本轮有长期约定、纠偏或已验证可复用经验，先 memory_list({}) 查重并用 memory_write 维护；无则跳过。';
}

function extractLatestUserMessage(messages) {
  if (!Array.isArray(messages)) return { id: null, text: '' };
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    const m = messages[i];
    if (m?.role !== 'user') continue;
    const kind = m?.source?.kind;
    if (kind !== 'user' && kind !== undefined) continue;
    const parts = Array.isArray(m.content) ? m.content : [];
    const text = parts
      .filter((b) => b && b.type === 'text' && typeof b.text === 'string')
      .map((b) => b.text)
      .join('\n');
    const id = typeof m.id === 'string' && m.id ? m.id : null;
    if (id !== null || text.length > 0) {
      return { id, text };
    }
  }
  return { id: null, text: '' };
}

function getCuenibMode(ctx, agent, listTool) {
  if (!agent || !listTool) return null;
  try {
    const tools = ctx.tools;
    const direct = tools.get('memory_list', agent);
    if (direct) return direct.execute === listTool.execute ? 'direct' : null;
    // DSH's PTC root exposes only run_code. Its bindings still respect the
    // viewing Agent's restrictions and may be shadowed in a child scope.
    if (!tools.get('run_code', agent)) return null;
    return tools.getRegistration?.('memory_list', agent)?.execute === listTool.execute
      ? 'ptc'
      : null;
  } catch {
    // A missing or unloading registry cannot establish visibility.
    return null;
  }
}

/**
 * Register DSH `agent/pre-step` catalog delivery, adaptive reminders, and
 * `session/event` confirmation.
 * @param {import('@deepseek-ai/cordis').Context} ctx
 * @param {{ tracker: ReturnType<import('./scope.mjs').createScopeTracker>, exchange: Function, listTool: object }} deps
 * @returns {{ dispose: () => void, noteToolActivity: (session: object | null | undefined) => void }}
 */
export function registerDelivery(ctx, { tracker, exchange, listTool }) {
  /** @type {WeakMap<object, { kind: 'catalog' | 'reminder', sessionId: string, scope: object, messageId: string, deliveryId: string | null, userMsgId: string | null, turnKey: number | string | null }>} */
  const inflight = new WeakMap();
  /** @type {WeakMap<object, { messageId: string, epoch: string, cwd: string | null }>} */
  const lastConfirmed = new WeakMap();
  /** @type {WeakMap<object, boolean>} */
  const rulesSuppressed = new WeakMap();
  const reminderState = new WeakMap();
  const seenTodoTokens = new WeakSet();
  const seenGlobalTodoTokens = new Set();

  const hasSeenTodoToken = (token) =>
    Symbol.keyFor(token) !== undefined ? seenGlobalTodoTokens.has(token) : seenTodoTokens.has(token);
  const markSeenTodoToken = (token) => {
    if (Symbol.keyFor(token) !== undefined) {
      if (seenGlobalTodoTokens.size > 1024) seenGlobalTodoTokens.clear();
      seenGlobalTodoTokens.add(token);
    } else {
      seenTodoTokens.add(token);
    }
  };

  const getReminderState = (session) => {
    let st = reminderState.get(session);
    if (!st) {
      st = {
        turnsSinceActivity: 0,
        lastUserMsgId: null,
        turnCounter: 0,
        activeTurnKey: null,
        activeAgent: null,
        activeScope: null,
        activeCallIndex: 0,
        lastEvaluatedUserMsgId: null,
        longLoopMutedTurn: null,
        turnSuppressed: false,
        checklist: null,
        pendingCandidate: null,
        stageOrFallbackReminded: false,
        wrapupReminded: false,
        autoReminderCount: 0,
        lastAutoCallIndex: null,
        mutationCooldownUntilCallIndex: null,
      };
      reminderState.set(session, st);
    }
    return st;
  };

  const resetTurnState = (st) => {
    st.turnSuppressed = false;
    st.checklist = null;
    st.pendingCandidate = null;
    st.stageOrFallbackReminded = false;
    st.wrapupReminded = false;
    st.autoReminderCount = 0;
    st.lastAutoCallIndex = null;
    st.mutationCooldownUntilCallIndex = null;
    st.longLoopMutedTurn = null;
  };

  const noteToolActivity = (session, isMutation = false) => {
    if (!session || typeof session !== 'object') return;
    const st = getReminderState(session);
    st.turnsSinceActivity = 0;
    if (isMutation) {
      st.longLoopMutedTurn = st.activeTurnKey ?? st.turnCounter;
      st.mutationCooldownUntilCallIndex = st.activeCallIndex + MUTATION_COOLDOWN_CALLS + 1;
      st.pendingCandidate = null;
    }
  };

  const observeTodoResult = (exec, result) => {
    try {
      if (exec?.name !== 'todo_write') return;
      if (!result || typeof result !== 'object' || result.isError !== false) return;
      if (exec.signal?.aborted) return;
      if (exec.host !== undefined && exec.host !== null) return;
      if (!isMainSessionAgent(exec.agent)) return;
      const token = exec.token;
      if (typeof token === 'symbol') {
        if (hasSeenTodoToken(token)) return;
      }
      const session = exec.agent.session;
      const st = getReminderState(session);
      if (st.activeTurnKey === null || !st.activeScope) return;
      if (st.activeAgent && st.activeAgent !== exec.agent) return;
      let snap;
      try {
        snap = tracker.snapshot(exec.agent);
      } catch {
        return;
      }
      if (!sameScope(snap, st.activeScope)) return;

      const parsed = parseDshTodos(exec.arguments);
      if (parsed.kind === 'malformed') return;
      if (typeof token === 'symbol') markSeenTodoToken(token);

      if (parsed.kind === 'unusable') {
        st.checklist = null;
        st.pendingCandidate = null;
        return;
      }

      if (!st.checklist || st.checklist.fingerprint !== parsed.fingerprint) {
        st.checklist = {
          fingerprint: parsed.fingerprint,
          total: parsed.total,
          maxDone: parsed.done,
          lastDone: parsed.done,
          allCompleted: parsed.done === parsed.total,
          lastProgressCallIndex: st.activeCallIndex,
        };
        st.pendingCandidate = null;
        return;
      }

      const cl = st.checklist;
      const allDone = parsed.done === parsed.total;
      if (parsed.done > cl.maxDone) {
        cl.maxDone = parsed.done;
        cl.lastDone = parsed.done;
        cl.allCompleted = allDone;
        cl.lastProgressCallIndex = st.activeCallIndex;
        st.pendingCandidate = allDone ? 'wrapup' : 'stage';
      } else if (parsed.done < cl.lastDone) {
        cl.lastDone = parsed.done;
        cl.allCompleted = false;
        st.pendingCandidate = null;
      } else {
        cl.lastDone = parsed.done;
        cl.allCompleted = allDone;
      }
    } catch {
      // Never block or throw from todo observation.
    }
  };

  const onSessionEvent = (session, event) => {
    if (!session || typeof session !== 'object') return;
    if (event?.type === 'workspace-root/change') {
      const st = getReminderState(session);
      resetTurnState(st);
      st.activeScope = null;
      return;
    }
    if (event?.type !== 'user/message') return;
    const committedId = event.data?.id;
    const pending = inflight.get(session);
    if (!pending || typeof committedId !== 'string' || committedId !== pending.messageId) {
      return;
    }
    inflight.delete(session);
    const st = getReminderState(session);
    const confirmPromise = Promise.resolve()
      .then(() =>
        exchange({
          v: 1,
          op: 'confirm',
          scope: pending.scope,
          messageId: pending.messageId,
          deliveryId: pending.deliveryId,
        }),
      )
      .then((res) => {
        if (res?.accepted !== true) {
          return;
        }
        if (st.activeScope === null || sameScope(pending.scope, st.activeScope)) {
          lastConfirmed.set(session, {
            messageId: pending.messageId,
            epoch: pending.scope.epoch,
            cwd: pending.scope.cwd,
          });
        }
        if (st.activeTurnKey === pending.turnKey) {
          st.turnsSinceActivity = 0;
        }
        if (
          pending.userMsgId !== null &&
          (st.lastUserMsgId === null || st.activeTurnKey === pending.turnKey)
        ) {
          st.lastUserMsgId = pending.userMsgId;
        }
      })
      .catch(() => {
        // Confirmation failure leaves state pending; next check re-delivers safely.
      });
    void confirmPromise;
  };

  const assembleDispose = ctx.on('system-prompt/assemble', async (assembly, context, next) => {
    const result = await next();
    const session = context?.agent?.session;
    if (session && typeof session === 'object') {
      const sections = Array.isArray(result?.sections)
        ? result.sections
        : Array.isArray(assembly?.sections)
          ? assembly.sections
          : [];
      const hasOtherComplete = sections.some(
        (s) => s?.complete === true && s?.name !== 'cuenib:memory',
      );
      const hasCuenibSection = sections.some((s) => s?.name === 'cuenib:memory');
      rulesSuppressed.set(session, hasOtherComplete || !hasCuenibSection);
    }
    return result;
  });

  const clearPendingOnSession = (agent) => {
    const session = agent?.session;
    if (!session || typeof session !== 'object') return;
    const st = reminderState.get(session);
    if (st) st.pendingCandidate = null;
  };

  const preStepDispose = ctx.on(
    'agent/pre-step',
    async (input, next) => {
      const decision = await next();
      const { agent, messages, step, signal, turn } = input ?? {};
      if (!decision || decision.kind === 'reject') {
        clearPendingOnSession(agent);
        return decision;
      }
      if (step === 1 && (!Array.isArray(decision.messages) || decision.messages.length === 0)) {
        return decision;
      }
      if (signal?.aborted) {
        clearPendingOnSession(agent);
        return decision;
      }
      const mode = getCuenibMode(ctx, agent, listTool);
      if (!mode) {
        return decision;
      }

      let scope;
      try {
        scope = tracker.snapshot(agent);
      } catch {
        clearPendingOnSession(agent);
        return decision;
      }

      const session = agent.session;
      const st = getReminderState(session);
      if (signal?.aborted) {
        st.pendingCandidate = null;
        return decision;
      }

      const mainSession = isMainSessionAgent(agent);
      const callIndex = typeof step === 'number' && step >= 1 ? step - 1 : 0;
      const latestUser = extractLatestUserMessage(messages);
      const isNewUserMsg =
        latestUser.id !== null && latestUser.id !== st.lastUserMsgId;
      const turnChanged = turn !== undefined && st.activeTurnKey !== null && turn !== st.activeTurnKey;
      if (isNewUserMsg && step === 1) {
        st.turnCounter += 1;
      }
      const currentTurnKey = turn ?? st.turnCounter;
      if (isNewUserMsg || turnChanged || !sameScope(st.activeScope, scope)) {
        resetTurnState(st);
      }
      st.activeTurnKey = currentTurnKey;
      st.activeAgent = mainSession ? agent : null;
      st.activeScope = scope;
      st.activeCallIndex = callIndex;

      if (mainSession && (isNewUserMsg || (latestUser.id !== null && latestUser.id !== st.lastEvaluatedUserMsgId))) {
        st.lastEvaluatedUserMsgId = latestUser.id;
        if (matchesSuppression(latestUser.text)) {
          st.turnSuppressed = true;
        }
      }

      const confirmed = lastConfirmed.get(session);
      const scopeChanged =
        !confirmed || confirmed.epoch !== scope.epoch || confirmed.cwd !== scope.cwd;
      const missingFromSurface =
        confirmed !== undefined
          ? !isSurfaceVisible(session, confirmed.messageId)
          : !hasVisibleCatalogOnSurface(session);
      const force = missingFromSurface;
      const needsCatalogCheck =
        step === 1 || scopeChanged || missingFromSurface || inflight.has(session) || isNewUserMsg;

      const baseMessages = Array.isArray(decision.messages) ? decision.messages : [];
      const messageId = randomUUID();

      if (needsCatalogCheck) {
        let plan;
        try {
          plan = await exchange(
            {
              v: 1,
              op: 'plan',
              scope,
              messageId,
              force,
              ptc: mode === 'ptc',
              rulesSuppressed: rulesSuppressed.get(session) === true,
            },
            signal,
          );
        } catch (err) {
          // Directory faults must never block ordinary conversation.
          const notice = `Cuenib 记忆目录暂不可用（${err?.code ?? 'IO_ERROR'}）：${err?.message ?? 'unknown error'}`;
          const catalogMsg = createCatalogMessage(messageId, notice, 'notice');
          return { ...decision, messages: [...baseMessages, catalogMsg] };
        }

        if (signal?.aborted) {
          st.pendingCandidate = null;
          return decision;
        }

        // Re-check scope and turn before appending to avoid injecting a stale project's catalog.
        let currentScope;
        try {
          currentScope = tracker.snapshot(agent);
        } catch {
          st.pendingCandidate = null;
          return decision;
        }
        if (!sameScope(currentScope, scope) || st.activeTurnKey !== currentTurnKey) {
          st.pendingCandidate = null;
          return decision;
        }

        if (plan && typeof plan.message === 'string' && plan.message) {
          st.pendingCandidate = null;
          if (typeof plan.deliveryId === 'string' && plan.deliveryId) {
            inflight.set(session, {
              kind: 'catalog',
              sessionId: scope.session,
              scope,
              messageId,
              deliveryId: plan.deliveryId,
              userMsgId: latestUser.id,
              turnKey: currentTurnKey,
            });
          }
          const catalogMsg = createCatalogMessage(messageId, plan.message);
          return { ...decision, messages: [...baseMessages, catalogMsg] };
        }
      }

      if (mainSession && confirmed !== undefined && !inflight.has(session)) {
        if (isNewUserMsg) {
          st.pendingCandidate = null;
          st.lastUserMsgId = latestUser.id;
          if (st.turnSuppressed) {
            return decision;
          }
          const hitCorrection = matchesCorrection(latestUser.text);
          const hitInterval = st.turnsSinceActivity + 1 >= REMINDER_INTERVAL_TURNS;
          if (hitCorrection || hitInterval) {
            const reminderKind = hitCorrection ? 'correction' : 'turn';
            st.turnsSinceActivity = 0;
            const reminderMsg = createReminderMessage(
              messageId,
              buildReminderText(mode, reminderKind),
            );
            return { ...decision, messages: [...baseMessages, reminderMsg] };
          }
          st.turnsSinceActivity += 1;
          return decision;
        }

        const candidate = st.pendingCandidate;
        st.pendingCandidate = null;
        if (st.turnSuppressed || st.wrapupReminded) {
          return decision;
        }

        const inCooldown =
          st.mutationCooldownUntilCallIndex !== null &&
          callIndex < st.mutationCooldownUntilCallIndex;
        const distanceOk =
          st.lastAutoCallIndex === null ||
          callIndex - st.lastAutoCallIndex >= AUTO_REMINDER_MIN_GAP;
        const budgetOk = st.autoReminderCount < AUTO_REMINDER_MAX_PER_TURN;

        if (
          candidate === 'wrapup' &&
          callIndex >= TASK_MIN_CALL_INDEX &&
          !inCooldown &&
          distanceOk &&
          budgetOk
        ) {
          st.wrapupReminded = true;
          st.lastAutoCallIndex = callIndex;
          st.autoReminderCount += 1;
          st.turnsSinceActivity = 0;
          const reminderMsg = createReminderMessage(
            messageId,
            buildReminderText(mode, 'wrapup'),
          );
          return { ...decision, messages: [...baseMessages, reminderMsg] };
        }

        if (
          candidate === 'stage' &&
          !st.stageOrFallbackReminded &&
          callIndex >= TASK_MIN_CALL_INDEX &&
          !inCooldown &&
          distanceOk &&
          budgetOk
        ) {
          st.stageOrFallbackReminded = true;
          st.longLoopMutedTurn = currentTurnKey;
          st.lastAutoCallIndex = callIndex;
          st.autoReminderCount += 1;
          st.turnsSinceActivity = 0;
          const reminderMsg = createReminderMessage(
            messageId,
            buildReminderText(mode, 'stage'),
          );
          return { ...decision, messages: [...baseMessages, reminderMsg] };
        }

        const stallEligible = st.checklist
          ? !st.checklist.allCompleted &&
            typeof step === 'number' &&
            step >= LONG_LOOP_STEP_THRESHOLD &&
            callIndex - st.checklist.lastProgressCallIndex >= STALL_PROGRESS_GAP_CALLS
          : typeof step === 'number' && step >= LONG_LOOP_STEP_THRESHOLD;

        if (
          stallEligible &&
          st.longLoopMutedTurn !== currentTurnKey &&
          !st.stageOrFallbackReminded &&
          distanceOk &&
          budgetOk
        ) {
          st.longLoopMutedTurn = currentTurnKey;
          st.stageOrFallbackReminded = true;
          st.lastAutoCallIndex = callIndex;
          st.autoReminderCount += 1;
          st.turnsSinceActivity = 0;
          const reminderMsg = createReminderMessage(
            messageId,
            buildReminderText(mode, 'long-loop'),
          );
          return { ...decision, messages: [...baseMessages, reminderMsg] };
        }
      }

      return decision;
    },
    { prepend: true },
  );

  const eventDispose = ctx.on('session/event', onSessionEvent);

  return {
    noteToolActivity,
    observeTodoResult,
    dispose() {
      if (typeof assembleDispose === 'function') assembleDispose();
      if (typeof preStepDispose === 'function') preStepDispose();
      if (typeof eventDispose === 'function') eventDispose();
    },
  };
}
