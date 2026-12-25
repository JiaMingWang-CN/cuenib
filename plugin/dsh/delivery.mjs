import { randomUUID } from 'node:crypto';

const CATALOG_SOURCE_KIND = 'cuenib-catalog';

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
    content: Object.freeze([Object.freeze({ type: 'text', text })]),
    source: Object.freeze({
      kind: CATALOG_SOURCE_KIND,
      form: 'catalog',
    }),
  });
}

function canAgentUseCuenib(ctx, agent) {
  if (!agent) return false;
  if (typeof ctx.tools?.get === 'function') {
    return ctx.tools.get('memory_list', agent) !== undefined;
  }
  return false;
}

/**
 * Register DSH `agent/pre-step` catalog delivery and `session/event` confirmation.
 * @param {import('@deepseek-ai/cordis').Context} ctx
 * @param {{ tracker: ReturnType<import('./scope.mjs').createScopeTracker>, exchange: Function }} deps
 * @returns {() => void}
 */
export function registerDelivery(ctx, { tracker, exchange }) {
  /** @type {WeakMap<object, { sessionId: string, scope: object, messageId: string, deliveryId: string }>} */
  const inflight = new WeakMap();
  /** @type {WeakMap<object, { messageId: string, epoch: string, cwd: string | null }>} */
  const lastConfirmed = new WeakMap();

  const onSessionEvent = (session, event) => {
    if (!session || typeof session !== 'object') return;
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
        if (res?.accepted === true) {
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

  const preStepDispose = ctx.on('agent/pre-step', async (input, next) => {
    const decision = await next();
    const { agent, messages, step, signal } = input ?? {};
    if (!decision || decision.kind === 'reject') {
      return decision;
    }
    if (step === 1 && (!Array.isArray(decision.messages) || decision.messages.length === 0)) {
      return decision;
    }
    if (signal?.aborted || !canAgentUseCuenib(ctx, agent)) {
      return decision;
    }

    let scope;
    try {
      scope = tracker.snapshot(agent);
    } catch {
      return decision;
    }

    const session = agent.session;
    const confirmed = lastConfirmed.get(session);
    const scopeChanged =
      !confirmed || confirmed.epoch !== scope.epoch || confirmed.cwd !== scope.cwd;
    const missingFromSurface =
      confirmed !== undefined
        ? !isSurfaceVisible(session, confirmed.messageId)
        : !hasVisibleCatalogOnSurface(session);
    const force = missingFromSurface;

    if (step !== 1 && !scopeChanged && !missingFromSurface && !inflight.has(session)) {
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
        },
        signal,
      );
    } catch (err) {
      // Directory faults must never block ordinary conversation.
      const notice = `Cuenib 记忆目录暂不可用（${err?.code ?? 'IO_ERROR'}）：${err?.message ?? 'unknown error'}`;
      const catalogMsg = createCatalogMessage(messageId, notice);
      const claimed = Array.isArray(messages) ? messages : [];
      const baseMessages = Array.isArray(decision.messages) ? decision.messages : [];
      const lastClaimedIndex = baseMessages.findLastIndex((m) => claimed.includes(m));
      const entered = baseMessages.toSpliced(lastClaimedIndex + 1, 0, catalogMsg);
      return { ...decision, messages: entered };
    }

    if (signal?.aborted || !plan || typeof plan.message !== 'string' || !plan.message) {
      return decision;
    }

    // Re-check scope before splicing to avoid injecting a stale project's catalog.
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

    if (typeof plan.deliveryId === 'string' && plan.deliveryId) {
      inflight.set(session, {
        sessionId: scope.session,
        scope,
        messageId,
        deliveryId: plan.deliveryId,
      });
    }

    const catalogMsg = createCatalogMessage(messageId, plan.message);
    const claimed = Array.isArray(messages) ? messages : [];
    const baseMessages = Array.isArray(decision.messages) ? decision.messages : [];
    const lastClaimedIndex = baseMessages.findLastIndex((m) => claimed.includes(m));
    const entered = baseMessages.toSpliced(lastClaimedIndex + 1, 0, catalogMsg);
    return { ...decision, messages: entered };
  });

  const eventDispose = ctx.on('session/event', onSessionEvent);

  return () => {
    if (typeof preStepDispose === 'function') preStepDispose();
    if (typeof eventDispose === 'function') eventDispose();
  };
}
