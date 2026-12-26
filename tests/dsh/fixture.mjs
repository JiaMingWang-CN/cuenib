import { cpSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const REPO_ROOT = path.resolve(fileURLToPath(new URL('../..', import.meta.url)));
const CORDIS_CORE_KEYS = new Set(['on', 'effect', 'get', 'inject', 'logger', 'then']);

/**
 * Wrap a stub `ctx` in a strict Cordis-equivalent inject Proxy that throws on
 * any undeclared service/property read, matching `@deepseek-ai/cordis`.
 * @param {object} target
 * @param {readonly string[]} declaredInject
 */
export function createStrictCordisProxy(target, declaredInject = []) {
  const allowed = new Set([...CORDIS_CORE_KEYS, ...declaredInject]);
  return new Proxy(target, {
    get(obj, prop, receiver) {
      if (typeof prop === 'symbol') {
        return Reflect.get(obj, prop, receiver);
      }
      if (!allowed.has(prop)) {
        throw new Error(`cannot get property "${String(prop)}" without inject`);
      }
      return Reflect.get(obj, prop, receiver);
    },
  });
}

/**
 * Copy the debug `cuenib.exe` and `plugin/dsh/` bundle into a temporary directory
 * whose path contains Chinese characters and spaces, then activate the real
 * bundle `apply(ctx)` against a lightweight host stub.
 * @param {{ exchangeWrapper?: Function }} [options]
 */
export async function openHost(options = {}) {
  const baseDir = mkdtempSync(path.join(tmpdir(), 'cuenib dsh 测试 '));
  const homeDir = path.join(baseDir, 'home 用户');
  const dshHomeDir = path.join(baseDir, 'custom dsh home');
  const bundleDir = path.join(baseDir, 'bundle 插件');
  const binDir = path.join(bundleDir, 'bin');
  const root = path.join(homeDir, '.cuenib');
  const legacyAgyRoot = path.join(homeDir, '.gemini', 'cuenib');
  const legacyDshRoot = path.join(homeDir, '.dsh', 'cuenib');

  mkdirSync(homeDir, { recursive: true });
  mkdirSync(dshHomeDir, { recursive: true });
  mkdirSync(binDir, { recursive: true });

  const debugExe = path.join(REPO_ROOT, 'target', 'debug', 'cuenib.exe');
  if (!existsSync(debugExe)) {
    throw new Error(`Missing debug binary: ${debugExe}. Run 'cargo build --locked' first.`);
  }
  cpSync(path.join(REPO_ROOT, 'plugin', 'dsh'), bundleDir, { recursive: true });
  const stagedExe = path.join(binDir, 'cuenib.exe');
  cpSync(debugExe, stagedExe);

  const listeners = new Map();
  const tools = new Map();
  const effectCleanups = [];

  const emitOrWaterfall = (eventName, ...args) => {
    const list = listeners.get(eventName) ?? [];
    for (const fn of list) {
      fn(...args);
    }
  };

  const runWaterfall = async (eventName, ...args) => {
    const baseNext = args.pop();
    const list = listeners.get(eventName) ?? [];
    let idx = 0;
    const dispatch = () => {
      if (idx >= list.length) {
        return baseNext();
      }
      const fn = list[idx++];
      return fn(...args, dispatch);
    };
    return dispatch();
  };

  const childEnv = {
    ...process.env,
    USERPROFILE: homeDir,
    HOME: homeDir,
    DSH_HOME: dshHomeDir,
    DEEPSEEK_API_KEY: 'sk-should-never-leak-to-cuenib-child-process',
  };

  const bridgeModUrl = pathToFileURL(path.join(bundleDir, 'bridge.mjs')).href;
  const bridgeMod = await import(bridgeModUrl);
  bridgeMod.setTestOptions({
    binPath: stagedExe,
    env: childEnv,
    ...(options.spawn ? { spawn: options.spawn } : {}),
    ...(options.exchangeWrapper ? { exchangeWrapper: options.exchangeWrapper } : {}),
  });

  const rawCtx = {
    tools: {
      register(def) {
        tools.set(def.name, def);
        return () => tools.delete(def.name);
      },
      get(name, agent) {
        if (agent && agent.__hideCuenibTools) return undefined;
        return tools.get(name);
      },
      getAll(agent) {
        if (agent && agent.__hideCuenibTools) return [];
        return [...tools.values()];
      },
    },
    workingDirectory: {
      get(session) {
        if (session && typeof session === 'object') {
          if (Array.isArray(session.events)) {
            for (let i = session.events.length - 1; i >= 0; i -= 1) {
              const ev = session.events[i];
              if (ev?.type === 'workspace-root/change' && typeof ev.data?.cwd === 'string') {
                return ev.data.cwd;
              }
            }
          }
          if (typeof session.header?.cwd === 'string' && session.header.cwd.trim().length > 0) {
            return session.header.cwd;
          }
        }
        return path.join(baseDir, 'deployment-default-must-not-be-used');
      },
      host(session) {
        return session?.__remoteHost ?? undefined;
      },
    },
    on(eventName, fn, opts) {
      let list = listeners.get(eventName);
      if (!list) {
        list = [];
        listeners.set(eventName, list);
      }
      if (opts?.prepend) {
        list.unshift(fn);
      } else {
        list.push(fn);
      }
      return () => {
        const cur = listeners.get(eventName);
        if (!cur) return;
        const i = cur.indexOf(fn);
        if (i >= 0) cur.splice(i, 1);
      };
    },
    effect(fn) {
      const cleanup = fn();
      if (typeof cleanup === 'function') effectCleanups.push(cleanup);
    },
  };

  const modUrl = pathToFileURL(path.join(bundleDir, 'index.mjs')).href;
  const mod = await import(modUrl);
  const ctx = createStrictCordisProxy(rawCtx, Array.isArray(mod.inject) ? mod.inject : []);
  await mod.apply(ctx);

  const createSession = (id, headerCwd = null) => {
    const events = [];
    return {
      id,
      header: headerCwd ? { cwd: headerCwd } : {},
      events,
      __remoteHost: undefined,
      surface: { nodes: [] },
      snapshotEvents() {
        return [...events];
      },
      eventAt(seq) {
        return events.find((e) => e.seq === seq);
      },
      switchWorkspace(cwd, host = undefined) {
        const seq = events.length;
        const ev = {
          type: 'workspace-root/change',
          seq,
          data: host !== undefined ? { cwd, host } : { cwd },
        };
        events.push(ev);
        this.__remoteHost = host ?? undefined;
        emitOrWaterfall('session/event', this, ev);
        return ev;
      },
      commitUserMessage(msg) {
        const seq = events.length;
        const ev = { type: 'user/message', seq, data: msg };
        events.push(ev);
        this.surface.nodes.push(seq);
        emitOrWaterfall('session/event', this, ev);
        return ev;
      },
    };
  };

  const call = async (name, args, execInput = {}) => {
    const def = tools.get(name);
    if (!def) {
      const err = new Error(`Tool not registered: ${name}`);
      err.code = 'UNKNOWN_TOOL';
      throw err;
    }
    const token = execInput.token ?? Symbol(name);
    const signal = execInput.signal ?? new AbortController().signal;
    const exec = {
      name,
      callId: execInput.callId ?? 'call-1',
      token,
      agent: execInput.agent,
      host: execInput.host,
      parent: execInput.parent,
      signal,
      arguments: args,
    };

    const nextDecision = async () => {
      if (execInput.onApprove) {
        const d = await execInput.onApprove(exec);
        if (d) return d;
      }
      return execInput.decision ?? { kind: 'allow' };
    };

    const decision = await runWaterfall('tools/pre-execute', exec, nextDecision);
    if (!decision || decision.kind !== 'allow') {
      const err = new Error(decision?.reason ?? `DENIED:${decision?.kind ?? 'unknown'}`);
      err.code = decision?.kind === 'cancel' ? 'ABORTED' : 'DENIED';
      throw err;
    }
    if (signal.aborted) {
      const err = new Error('ABORTED');
      err.code = 'ABORTED';
      throw err;
    }
    try {
      const result = await def.execute(args, exec);
      emitOrWaterfall('tools/result', exec, { isError: false, content: [] });
      return result;
    } catch (err) {
      emitOrWaterfall('tools/result', exec, { isError: true, content: [] });
      throw err;
    }
  };

  const initRoot = (targetRoot = root) => {
    mkdirSync(path.join(targetRoot, 'global'), { recursive: true });
    mkdirSync(path.join(targetRoot, 'projects'), { recursive: true });
    mkdirSync(path.join(targetRoot, 'runtime', 'dsh', 'dsh-tickets'), { recursive: true });
    mkdirSync(path.join(targetRoot, 'runtime', 'dsh', 'sessions'), { recursive: true });
    writeFileSync(
      path.join(targetRoot, 'cuenib.root.json'),
      JSON.stringify({ format: 'cuenib', version: 2 }),
      'utf8',
    );
  };

  const seedNote = (dir, name, description, body) => {
    mkdirSync(dir, { recursive: true });
    const content = `---\nname: ${JSON.stringify(name)}\ndescription: ${JSON.stringify(description)}\n---\n\n${body}\n`;
    writeFileSync(path.join(dir, `${name}.md`), content, 'utf8');
  };

  const close = async () => {
    bridgeMod.setTestOptions(null);
    for (const fn of effectCleanups.splice(0)) {
      try {
        fn();
      } catch {
        // Ignore cleanup errors.
      }
    }
    rmSync(baseDir, { recursive: true, force: true });
  };

  return {
    baseDir,
    homeDir,
    dshHomeDir,
    bundleDir,
    root,
    agyRoot: legacyAgyRoot,
    dshLegacyRoot: legacyDshRoot,
    ctx,
    tools,
    call,
    createSession,
    initRoot,
    seedNote,
    runPreStep: (payload, baseNext) => runWaterfall('agent/pre-step', payload, baseNext),
    runAssemble: (assembly, context) =>
      runWaterfall('system-prompt/assemble', assembly, context, async () => assembly),
    emitToolResult: (exec, result) => emitOrWaterfall('tools/result', exec, result),
    close,
  };
}
