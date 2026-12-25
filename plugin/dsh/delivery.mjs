import { randomUUID } from 'node:crypto';

const CATALOG_SOURCE_KIND = 'cuenib-catalog';
const REMINDER_SOURCE_KIND = 'cuenib-reminder';
const REMINDER_INTERVAL_TURNS = 8;
const LONG_LOOP_STEP_THRESHOLD = 12;
const SIGNAL_RE =
  /以后|下次|默认|记住|别再|不要再|别用|改用|换成|统一用|每次|交付|规范|习惯|约定|禁止|必须|不要忘|always|never|prefer|remember|don't use|do not use|from now on/i;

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
    if (ev?.type === 'user/message' && ev.data?.source?.kind === CATALOG_SOURCE_KIND) {
      return true;
    }
  }
  return false;
}

function createCatalogMessage(messageId, text) {
  return Object.freeze({
    id: messageId,
    role: 'user',
    content: Object.freeze([Object.freeze({ type: 'text', text: wrapSystemReminder(text) })]),
    source: Object.freeze({
      kind: CATALOG_SOURCE_KIND,
      form: 'catalog',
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
  /** @type {WeakMap<object, { turnsSinceActivity: number, lastUserMsgId: string | null, turnCounter: number, activeTurnKey: number | string | null, longLoopRemindedTurn: number | string | null }>} */
  const reminderState = new WeakMap();

  const getReminderState = (session) => {
    let st = reminderState.get(session);
    if (!st) {
      st = {
        turnsSinceActivity: 0,
        lastUserMsgId: null,
        turnCounter: 0,
        activeTurnKey: null,
        longLoopRemindedTurn: null,
      };
      reminderState.set(session, st);
    }
    return st;
  };

  const noteToolActivity = (session, isMutation = false) => {
    if (!session || typeof session !== 'object') return;
    const st = getReminderState(session);
    st.turnsSinceActivity = 0;
    if (isMutation) {
      st.longLoopRemindedTurn = st.activeTurnKey ?? st.turnCounter;
    }
  };

  const onSessionEvent = (session, event) => {
    if (!session || typeof session !== 'object') return;
    if (event?.type !== 'user/message') return;
    const committedId = event.data?.id;
    const pending = inflight.get(session);
    if (!pending || typeof committedId !== 'string' || committedId !== pending.messageId) {
      return;
    }
    inflight.delete(session);
    const st = getReminderState(session);
    if (pending.kind === 'reminder') {
      st.turnsSinceActivity = 0;
      if (pending.userMsgId !== null) st.lastUserMsgId = pending.userMsgId;
      if (pending.turnKey !== null) st.longLoopRemindedTurn = pending.turnKey;
      return;
    }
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
        if (res?.accepted === true) {
          lastConfirmed.set(session, {
            messageId: pending.messageId,
            epoch: pending.scope.epoch,
            cwd: pending.scope.cwd,
          });
          st.turnsSinceActivity = 0;
          st.longLoopRemindedTurn = null;
          if (pending.userMsgId !== null) st.lastUserMsgId = pending.userMsgId;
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

  const preStepDispose = ctx.on(
    'agent/pre-step',
    async (input, next) => {
      const decision = await next();
      const { agent, messages, step, signal, turn } = input ?? {};
      if (!decision || decision.kind === 'reject') {
        return decision;
      }
      if (step === 1 && (!Array.isArray(decision.messages) || decision.messages.length === 0)) {
        return decision;
      }
      if (signal?.aborted) {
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
        return decision;
      }

      const session = agent.session;
      const st = getReminderState(session);
      const latestUser = extractLatestUserMessage(messages);
      const isNewUserMsg =
        latestUser.id !== null && latestUser.id !== st.lastUserMsgId;
      if (isNewUserMsg && step === 1) {
        st.turnCounter += 1;
      }
      const currentTurnKey = turn ?? st.turnCounter;
      st.activeTurnKey = currentTurnKey;

      const confirmed = lastConfirmed.get(session);
      const scopeChanged =
        !confirmed || confirmed.epoch !== scope.epoch || confirmed.cwd !== scope.cwd;
      const missingFromSurface =
        confirmed !== undefined
          ? !isSurfaceVisible(session, confirmed.messageId)
          : !hasVisibleCatalogOnSurface(session);
      const force = missingFromSurface;
      const isLongLoopCheck =
        confirmed !== undefined &&
        !isNewUserMsg &&
        typeof step === 'number' &&
        step >= LONG_LOOP_STEP_THRESHOLD &&
        st.longLoopRemindedTurn !== currentTurnKey;

      if (
        step !== 1 &&
        !scopeChanged &&
        !missingFromSurface &&
        !inflight.has(session) &&
        !isNewUserMsg &&
        !isLongLoopCheck
      ) {
        return decision;
      }

      const messageId = randomUUID();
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
        const catalogMsg = createCatalogMessage(messageId, notice);
        const baseMessages = Array.isArray(decision.messages) ? decision.messages : [];
        return { ...decision, messages: [...baseMessages, catalogMsg] };
      }

      if (signal?.aborted) {
        return decision;
      }

      // Re-check scope before appending to avoid injecting a stale project's catalog.
      let currentScope;
      try {
        currentScope = tracker.snapshot(agent);
      } catch {
        return decision;
      }
      if (
        currentScope.session !== scope.session ||
        currentScope.cwd !== scope.cwd ||
        currentScope.epoch !== scope.epoch
      ) {
        return decision;
      }

      const baseMessages = Array.isArray(decision.messages) ? decision.messages : [];
      if (plan && typeof plan.message === 'string' && plan.message) {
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

      if (confirmed !== undefined && !inflight.has(session)) {
        if (isNewUserMsg) {
          const hitSignal = SIGNAL_RE.test(latestUser.text);
          const hitInterval = st.turnsSinceActivity + 1 >= REMINDER_INTERVAL_TURNS;
          if (hitSignal || hitInterval) {
            const reminderMsg = createReminderMessage(
              messageId,
              buildReminderText(mode, 'turn'),
            );
            inflight.set(session, {
              kind: 'reminder',
              sessionId: scope.session,
              scope,
              messageId,
              deliveryId: null,
              userMsgId: latestUser.id,
              turnKey: null,
            });
            return { ...decision, messages: [...baseMessages, reminderMsg] };
          }
          st.turnsSinceActivity += 1;
          st.lastUserMsgId = latestUser.id;
        } else if (isLongLoopCheck) {
          const reminderMsg = createReminderMessage(
            messageId,
            buildReminderText(mode, 'long-loop'),
          );
          inflight.set(session, {
            kind: 'reminder',
            sessionId: scope.session,
            scope,
            messageId,
            deliveryId: null,
            userMsgId: latestUser.id,
            turnKey: currentTurnKey,
          });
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
    dispose() {
      if (typeof assembleDispose === 'function') assembleDispose();
      if (typeof preStepDispose === 'function') preStepDispose();
      if (typeof eventDispose === 'function') eventDispose();
    },
  };
}
