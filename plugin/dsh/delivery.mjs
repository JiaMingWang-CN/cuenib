import { randomUUID } from 'node:crypto';
import { createDshExtractorTracker } from './extractor.mjs';

const CATALOG_SOURCE_KIND = 'cuenib-catalog';
const CLAUSE_SPLIT_RE = /[\r\n。！？；，,.!?;：:]+/;

// Mirror src/session.rs. Task restrictions alone are not memory opt-outs.
const ZH_NEG_WORDS = [
  '不要', '别', '不用', '不需要', '无需', '不必', '不准', '不允许', '不可', '禁止', '勿', '无须', '不',
];
const EN_NEG_WORDS = [
  " don't ", ' dont ', ' do not ', ' never ', ' no need to ', ' avoid ', ' skip ', ' stop ', ' not to ', ' refrain from ',
];

function zhPrivacyRequest(clause) {
  if (containsAny(clause, ['关闭记忆', '跳过记忆', '禁用记忆', '禁止记忆', '禁止外发', '禁止外传', '禁止外泄', '禁止外流'])) return true;
  return ZH_NEG_WORDS.some((neg) => {
    let from = 0;
    while (from < clause.length) {
      const pos = clause.indexOf(neg, from);
      if (pos < 0) break;
      from = pos + neg.length;
      const after = clause.slice(from).trimStart().replace(/^再/, '');
      if (after.startsWith('忘')) continue;
      if (['记', '记了', '存', '存了'].includes(after) ||
          ['记住', '记忆', '记下来', '记一下', '记这', '记入记忆', '外发', '外传', '外泄', '外流'].some(s => after.startsWith(s))) return true;
      const memory = containsAny(after, ['记忆', '记住', '记下来', '记一下']);
      const conversation = containsAny(after, ['这段对话', '本次对话', '这次对话', '聊天内容', '本轮内容', '这次的内容']);
      const save = containsAny(after, ['存', '记入', '写入', '加入', '记录', '添加', '写进', '收录']);
      const send = containsAny(after, ['发送', '发给', '发到', '传给', '上传', '提交', '分享', '提供', '交给', '泄露', '透露', '暴露']);
      if ((save && (memory || conversation)) || containsAny(after, ['外发', '外传', '外泄', '外流']) ||
          (send && containsAny(after, ['外部', '第三方', '模型', '云端', '外网']))) return true;
    }
    return false;
  });
}

function enPrivacyRequest(clause) {
  const words = clause.toLowerCase().replaceAll('’', "'").replace(/\s+/g, ' ');
  const text = ' ' + words + ' ';
  if (containsAny(text, [' disable memory ', ' skip memory ', ' no external calls ', ' no external models ']) ||
      words === 'no memory' || words.startsWith('no memory for ')) return true;
  return EN_NEG_WORDS.some((neg) => {
    let from = 0;
    while (from < text.length) {
      const pos = text.indexOf(neg, from);
      if (pos < 0) break;
      from = pos + neg.length;
      const after = text.slice(from);
      if (after.startsWith('forget ')) continue;
      const begins = verbs => verbs.some(v => after.startsWith(v));
      if (begins(['remember ', 'memorize ', 'memorise ', 'remembering ', 'memorizing ']) ||
          (begins(['save ', 'store ', 'record ', 'write ', 'add ', 'keep ', 'saving ', 'storing ']) &&
           containsAny(after, [' memory ', ' memories ', ' this conversation ', ' this chat '])) ||
          (begins(['send ', 'share ', 'upload ', 'forward ', 'transmit ', 'leak ', 'expose ', 'reveal ', 'sending ', 'sharing ', 'leaking ', 'exposing ', 'revealing ']) &&
           containsAny(after, [' external ', ' externally ', ' third party ', ' third parties ', ' third-party ', ' cloud ', ' outside ']))) return true;
    }
    return false;
  });
}

function containsAny(lower, patterns) {
  return patterns.some((p) => lower.includes(p));
}

export function matchesSuppression(text) {
  return String(text ?? '').split(CLAUSE_SPLIT_RE).some((raw) => {
    const clause = raw.trim();
    return zhPrivacyRequest(clause) || enPrivacyRequest(clause);
  });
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
 * Register DSH catalog delivery, confirmation and extractor turn tracking.
 * @param {import('@deepseek-ai/cordis').Context} ctx
 * @param {{ tracker: ReturnType<import('./scope.mjs').createScopeTracker>, exchange: Function, listTool: object }} deps
 * @returns {{ dispose: () => void, noteMutation: (agent: object | null | undefined) => void }}
 */
export function registerDelivery(ctx, { tracker, exchange, listTool }) {
  /** @type {WeakMap<object, { scope: object, messageId: string, deliveryId: string | null }>} */
  const inflight = new WeakMap();
  /** @type {WeakMap<object, { messageId: string, epoch: string, cwd: string | null }>} */
  const lastConfirmed = new WeakMap();
  /** @type {WeakMap<object, boolean>} */
  const rulesSuppressed = new WeakMap();
  const turnState = new WeakMap();
  const extTracker = createDshExtractorTracker();

  const getTurnState = (session) => {
    let st = turnState.get(session);
    if (!st) {
      st = {
        lastUserMsgId: null,
        activeTurnKey: null,
        activeAgent: null,
        activeScope: null,
      };
      turnState.set(session, st);
    }
    return st;
  };

  const noteMutation = (agent, result) => {
    if (isMainSessionAgent(agent)) extTracker.noteExplicitWrite(agent.session, result);
  };

  const onSessionEvent = (session, event) => {
    if (!session || typeof session !== 'object') return;
    extTracker.onSessionEvent(session, event);
    if (event?.type === 'workspace-root/change') {
      turnState.delete(session);
      return;
    }
    if (event?.type !== 'user/message') return;
    const committedId = event.data?.id;
    const pending = inflight.get(session);
    if (!pending || typeof committedId !== 'string' || committedId !== pending.messageId) {
      return;
    }
    inflight.delete(session);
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
        const activeScope = turnState.get(session)?.activeScope;
        if (!activeScope || sameScope(pending.scope, activeScope)) {
          lastConfirmed.set(session, {
            messageId: pending.messageId,
            epoch: pending.scope.epoch,
            cwd: pending.scope.cwd,
          });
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
      if (!decision || decision.kind === 'reject' || signal?.aborted) {
        if (agent && isMainSessionAgent(agent)) extTracker.discardTurn(agent.session, turn);
        return decision;
      }
      if (step === 1 && (!Array.isArray(decision.messages) || decision.messages.length === 0)) {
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
      const st = getTurnState(session);
      const mainSession = isMainSessionAgent(agent);
      const latestUser = step === 1 ? extractLatestUserMessage(messages) : null;
      const isNewUserMsg = latestUser?.id != null && latestUser.id !== st.lastUserMsgId;
      const currentTurnKey = turn ?? latestUser?.id ?? st.activeTurnKey;
      const turnChanged = st.activeTurnKey !== currentTurnKey;
      const previousScope = st.activeScope;
      const scopeChangedSinceStep = !sameScope(previousScope, scope);
      st.activeTurnKey = currentTurnKey;
      st.activeAgent = mainSession ? agent : null;
      st.activeScope = scope;

      if (mainSession && latestUser?.id != null && (isNewUserMsg || turnChanged || scopeChangedSinceStep)) {
        if (scopeChangedSinceStep && previousScope) extTracker.discardTurn(session);
        const suppressed = matchesSuppression(latestUser.text);
        extTracker.bindTurnStart(session, {
          turn,
          project: scope.cwd,
          userMsgId: latestUser.id,
          userText: latestUser.text,
          suppressed,
        });
      }
      if (latestUser?.id != null) st.lastUserMsgId = latestUser.id;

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

      if (needsCatalogCheck) {
        const baseMessages = Array.isArray(decision.messages) ? decision.messages : [];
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
          const catalogMsg = createCatalogMessage(messageId, notice, 'notice');
          return { ...decision, messages: [...baseMessages, catalogMsg] };
        }

        if (signal?.aborted) {
          if (mainSession) extTracker.discardTurn(session, turn);
          return decision;
        }

        // Re-check scope and turn before appending to avoid injecting a stale project's catalog.
        let currentScope;
        try {
          currentScope = tracker.snapshot(agent);
        } catch {
          return decision;
        }
        if (!sameScope(currentScope, scope) || st.activeTurnKey !== currentTurnKey) {
          return decision;
        }

        if (plan && typeof plan.message === 'string' && plan.message) {
          if (typeof plan.deliveryId === 'string' && plan.deliveryId) {
            inflight.set(session, {
              scope,
              messageId,
              deliveryId: plan.deliveryId,
            });
          }
          const catalogMsg = createCatalogMessage(messageId, plan.message);
          return { ...decision, messages: [...baseMessages, catalogMsg] };
        }
      }

      return decision;
    },
    { prepend: true },
  );

  const eventDispose = ctx.on('session/event', onSessionEvent);
  const turnStoppingDispose = ctx.on('agent/turn-stopping', (input) => {
    try {
      const agent = input?.agent;
      if (!isMainSessionAgent(agent)) return;
      extTracker.onTurnStopping(agent.session);
    } catch {
      // Never throw or alter stop decision.
    }
  });

  return {
    noteMutation,
    dispose() {
      if (typeof assembleDispose === 'function') assembleDispose();
      if (typeof preStepDispose === 'function') preStepDispose();
      if (typeof eventDispose === 'function') eventDispose();
      if (typeof turnStoppingDispose === 'function') turnStoppingDispose();
    },
  };
}
