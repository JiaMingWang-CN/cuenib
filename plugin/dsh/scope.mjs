import { makeCuenibError } from './bridge.mjs';

/**
 * @typedef {{ session: string, cwd: string | null, epoch: string }} ScopeSnapshot
 */

function normalizeWinPath(p) {
  return String(p).replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();
}

/**
 * Tracks committed `workspace-root/change` events per Session object so scope
 * epochs never depend on `workingDirectory.get()` deployment fallbacks.
 * @param {import('@deepseek-ai/cordis').Context} ctx
 */
export function createScopeTracker(ctx) {
  /** @type {WeakMap<object, { cwd: string | null, epoch: string, remote: boolean, initialized: boolean, counter: number }>} */
  const states = new WeakMap();

  const readInitialEvents = (session) => {
    try {
      if (typeof session.snapshotEvents === 'function') {
        return session.snapshotEvents() ?? [];
      }
      if (Array.isArray(session.events)) {
        return session.events;
      }
    } catch {
      // Fail closed to header only if historical read is unavailable.
    }
    return [];
  };

  const applyWorkspaceChange = (state, event) => {
    const data = event?.data;
    if (!data || typeof data !== 'object') return;
    if (data.host !== undefined && data.host !== null) {
      state.remote = true;
      state.cwd = null;
    } else {
      state.remote = false;
      state.cwd =
        typeof data.cwd === 'string' && data.cwd.trim().length > 0 ? data.cwd : null;
    }
    if (typeof event.seq === 'number' && Number.isSafeInteger(event.seq)) {
      state.epoch = String(event.seq);
    } else {
      state.counter += 1;
      state.epoch = `evt-${state.counter}`;
    }
  };

  const ensureState = (session) => {
    let state = states.get(session);
    if (state) return state;

    const headerCwd = session?.header?.cwd;
    state = {
      cwd: typeof headerCwd === 'string' && headerCwd.trim().length > 0 ? headerCwd : null,
      epoch: 'header',
      remote: false,
      initialized: true,
      counter: 0,
    };
    const events = readInitialEvents(session);
    for (const ev of events) {
      if (ev?.type === 'workspace-root/change') {
        applyWorkspaceChange(state, ev);
      }
    }
    states.set(session, state);
    return state;
  };

  const onSessionEvent = (session, event) => {
    if (!session || typeof session !== 'object') return;
    if (event?.type !== 'workspace-root/change') return;
    const state = ensureState(session);
    applyWorkspaceChange(state, event);
  };

  const dispose = ctx.on('session/event', onSessionEvent);

  const isRemote = (session) => {
    const state = ensureState(session);
    if (state.remote) return true;
    const host = ctx.workingDirectory?.host?.(session);
    return host !== undefined && host !== null;
  };

  const snapshot = (agent) => {
    const session = agent?.session;
    if (!session || typeof session !== 'object') {
      throw makeCuenibError('UNTRUSTED', 'missing trusted session on agent');
    }
    const sessionId =
      typeof session.id === 'string' && session.id.trim().length > 0 ? session.id : null;
    if (!sessionId) {
      throw makeCuenibError('UNTRUSTED', 'missing trusted session id');
    }
    if (isRemote(session)) {
      throw makeCuenibError('SCOPE_DENIED', 'Cuenib runs only on the local host');
    }
    const state = ensureState(session);
    if (state.cwd !== null && typeof ctx.workingDirectory?.get === 'function') {
      const hostCwd = ctx.workingDirectory.get(session);
      if (
        typeof hostCwd === 'string' &&
        hostCwd.trim().length > 0 &&
        normalizeWinPath(hostCwd) !== normalizeWinPath(state.cwd)
      ) {
        throw makeCuenibError(
          'SCOPE_DENIED',
          'working directory does not match committed session scope',
        );
      }
    }
    return {
      session: sessionId,
      cwd: state.cwd,
      epoch: state.epoch,
    };
  };

  return {
    snapshot,
    isRemote,
    dispose: typeof dispose === 'function' ? dispose : () => {},
  };
}

/**
 * Compute a point-in-time ScopeSnapshot for `agent`.
 * Prefer using the tracker instance inside `apply(ctx)` for live epoch tracking.
 * @param {import('@deepseek-ai/cordis').Context} ctx
 * @param {object} agent
 * @returns {ScopeSnapshot}
 */
export function snapshot(ctx, agent) {
  const session = agent?.session;
  if (!session || typeof session !== 'object') {
    throw makeCuenibError('UNTRUSTED', 'missing trusted session on agent');
  }
  const sessionId =
    typeof session.id === 'string' && session.id.trim().length > 0 ? session.id : null;
  if (!sessionId) {
    throw makeCuenibError('UNTRUSTED', 'missing trusted session id');
  }
  const host = ctx.workingDirectory?.host?.(session);
  if (host !== undefined && host !== null) {
    throw makeCuenibError('SCOPE_DENIED', 'Cuenib runs only on the local host');
  }
  const headerCwd = session?.header?.cwd;
  let cwd = typeof headerCwd === 'string' && headerCwd.trim().length > 0 ? headerCwd : null;
  let epoch = 'header';
  const events =
    typeof session.snapshotEvents === 'function'
      ? (session.snapshotEvents() ?? [])
      : Array.isArray(session.events)
        ? session.events
        : [];
  for (const ev of events) {
    if (ev?.type !== 'workspace-root/change') continue;
    const data = ev.data;
    if (data?.host !== undefined && data?.host !== null) {
      throw makeCuenibError('SCOPE_DENIED', 'Cuenib runs only on the local host');
    }
    cwd = typeof data?.cwd === 'string' && data.cwd.trim().length > 0 ? data.cwd : null;
    if (typeof ev.seq === 'number' && Number.isSafeInteger(ev.seq)) {
      epoch = String(ev.seq);
    }
  }
  return { session: sessionId, cwd, epoch };
}
