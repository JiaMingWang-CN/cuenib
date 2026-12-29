import { randomUUID } from 'node:crypto';
import { existsSync, readFileSync, realpathSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  disposeActiveProcesses,
  exchange,
  makeCuenibError,
} from './bridge.mjs';
import { registerDelivery } from './delivery.mjs';
import { createScopeTracker } from './scope.mjs';

const RULES_PATH = fileURLToPath(new URL('./rules.md', import.meta.url));

export const name = 'cuenib';
export const inject = ['tools', 'workingDirectory'];

const ENABLED_TOOLS = new Map([
  [
    'memory_list',
    'Call with {} to list active memory summaries and IDs across global and current project memory (when available). Do not pass scope or make separate calls per scope. Use trash=true for deleted entries and pass the returned next value as cursor to continue. Use memory_read for bodies.',
  ],
  [
    'memory_read',
    "Read a specific memory entry's full Markdown body and current revision fingerprint.",
  ],
  [
    'memory_write',
    'Save a reusable preference, project convention or verified correction after checking memory_list. Supply exactly one write condition: expectAbsent=true to create (id=note.name), or base=<revision from memory_read in this session> to update the existing id.',
  ],
  [
    'memory_forget',
    'Soft-delete a memory into scope trash (default) or permanently delete a specific entry when permanent=true.',
  ],
  [
    'memory_restore',
    'Restore a specific trash entry back into active scope without overwriting existing IDs.',
  ],
]);

const FORBIDDEN_FIELDS = new Set(['_cuenibBinding', 'turbo', 'approved']);
const FILE_WRITE_TOOLS = new Set([
  'write',
  'edit',
  'apply_patch',
  'write_file',
  'edit_file',
  'replace',
]);
const FILE_READ_CONFIG_TOOLS = new Set([
  'read',
  'read_file',
  'read_image',
  'str_replace_editor',
]);

function resolveDshHome() {
  return process.env.USERPROFILE || process.env.HOME || homedir();
}

function expandHomePrefix(raw, home) {
  const trimmed = String(raw ?? '').trim();
  if (!trimmed) return '';
  if (trimmed === '~') return home;
  if (trimmed.startsWith('~/') || trimmed.startsWith('~\\')) {
    return path.join(home, trimmed.slice(2));
  }
  const lower = trimmed.toLowerCase();
  for (const prefix of ['$env:userprofile', '%userprofile%', '${home}', '$home']) {
    if (lower === prefix) return home;
    if (lower.startsWith(prefix)) {
      const rest = trimmed.slice(prefix.length);
      if (rest.startsWith('/') || rest.startsWith('\\')) {
        return path.join(home, rest.slice(1));
      }
    }
  }
  return trimmed;
}

function normalizePathForGuard(targetPath) {
  let cur = path.resolve(targetPath);
  const tail = [];
  while (!existsSync(cur)) {
    const parent = path.dirname(cur);
    if (parent === cur) break;
    tail.push(path.basename(cur));
    cur = parent;
  }
  let base = cur;
  try {
    base = realpathSync(cur);
  } catch {
    // Keep lexical path if realpath is unavailable.
  }
  for (let i = tail.length - 1; i >= 0; i -= 1) {
    base = path.join(base, tail[i]);
  }
  return path.resolve(base).replace(/[\\/]+$/, '').toLowerCase();
}

function extractPatchTargets(patchText) {
  const targets = [];
  for (const line of String(patchText ?? '').split(/\r?\n/)) {
    const t = line.trim();
    for (const prefix of [
      '*** Update File:',
      '*** Add File:',
      '*** Delete File:',
      '*** Move to:',
    ]) {
      if (t.startsWith(prefix)) {
        const rest = t.slice(prefix.length).trim();
        if (rest) targets.push(rest);
      }
    }
    if (t.startsWith('+++ ') || t.startsWith('--- ')) {
      const first = t.slice(4).split('\t')[0].trim();
      if (!first || first === '/dev/null') continue;
      const cleaned = first.startsWith('a/') || first.startsWith('b/') ? first.slice(2) : first;
      if (cleaned) targets.push(cleaned);
    }
  }
  return targets;
}

function isDirectCuenibWrite(exec, tracker) {
  const toolName = String(exec?.name ?? '').toLowerCase();
  if (!FILE_WRITE_TOOLS.has(toolName)) return false;
  const args = exec?.arguments;
  if (!args || typeof args !== 'object') return false;
  const targets = [];
  if (toolName === 'apply_patch') {
    for (const key of ['input', 'patch']) {
      if (typeof args[key] === 'string') targets.push(...extractPatchTargets(args[key]));
    }
  } else {
    for (const key of ['file_path', 'path', 'Path', 'TargetFile', 'target_file']) {
      if (typeof args[key] === 'string') targets.push(args[key]);
    }
  }
  if (targets.length === 0) return false;

  const home = resolveDshHome();
  const rootNorm = normalizePathForGuard(path.join(home, '.cuenib'));
  let baseDir = process.cwd();
  if (exec?.agent) {
    try {
      const snap = tracker.snapshot(exec.agent);
      if (snap?.cwd) baseDir = snap.cwd;
    } catch {
      // Fallback to process.cwd() when session scope is unavailable.
    }
  }
  return targets.some((raw) => {
    const expanded = expandHomePrefix(raw, home);
    if (!expanded) return false;
    const abs = path.isAbsolute(expanded) ? expanded : path.resolve(baseDir, expanded);
    const norm = normalizePathForGuard(abs);
    return norm === rootNorm || norm.startsWith(`${rootNorm}${path.sep}`);
  });
}

function isDirectCuenibConfigRead(exec, tracker) {
  const toolName = String(exec?.name ?? '').toLowerCase();
  if (!FILE_READ_CONFIG_TOOLS.has(toolName)) return false;
  const args = exec?.arguments;
  if (!args || typeof args !== 'object') return false;
  const targets = [];
  for (const key of ['file_path', 'path', 'Path', 'TargetFile', 'target_file']) {
    if (typeof args[key] === 'string') targets.push(args[key]);
  }
  if (targets.length === 0) return false;

  const home = resolveDshHome();
  const configNorm = normalizePathForGuard(path.join(home, '.cuenib', 'config.json'));
  let baseDir = process.cwd();
  if (exec?.agent) {
    try {
      const snap = tracker.snapshot(exec.agent);
      if (snap?.cwd) baseDir = snap.cwd;
    } catch {
      // Fallback to process.cwd().
    }
  }
  return targets.some((raw) => {
    const expanded = expandHomePrefix(raw, home);
    if (!expanded) return false;
    const abs = path.isAbsolute(expanded) ? expanded : path.resolve(baseDir, expanded);
    const norm = normalizePathForGuard(abs);
    return norm === configNorm;
  });
}

function validateBusinessArgs(toolName, schema, args) {
  if (!args || typeof args !== 'object' || Array.isArray(args)) {
    throw makeCuenibError('INVALID_INPUT', 'tool arguments must be a plain object');
  }
  const props = schema?.properties && typeof schema.properties === 'object'
    ? schema.properties
    : {};
  for (const key of Object.keys(args)) {
    if (FORBIDDEN_FIELDS.has(key)) {
      throw makeCuenibError('INVALID_INPUT', 'forbidden authorization override field');
    }
    if (!Object.hasOwn(props, key)) {
      throw makeCuenibError('INVALID_INPUT', `unexpected field '${key}' in ${toolName}`);
    }
  }
  if (args.note && typeof args.note === 'object' && !Array.isArray(args.note)) {
    const noteProps = props.note?.properties ?? {};
    for (const key of Object.keys(args.note)) {
      if (FORBIDDEN_FIELDS.has(key)) {
        throw makeCuenibError('INVALID_INPUT', 'forbidden authorization override field');
      }
      if (!Object.hasOwn(noteProps, key)) {
        throw makeCuenibError('INVALID_INPUT', `unexpected field '${key}' in note`);
      }
    }
  }
}

function sameScope(a, b) {
  return a && b && a.session === b.session && a.cwd === b.cwd && a.epoch === b.epoch;
}

/**
 * Activate the Cuenib DSH Host bundle plugin.
 * @param {import('@deepseek-ai/cordis').Context} ctx
 */
export async function apply(ctx) {
  const tracker = createScopeTracker(ctx);
  const schemas = await exchange({ v: 1, op: 'schemas' });
  if (!schemas || typeof schemas !== 'object') {
    tracker.dispose();
    throw makeCuenibError('IO_ERROR', 'failed to load Cuenib tool schemas');
  }
  const rulesText = readFileSync(RULES_PATH, 'utf8').trim();
  const sharedGuidance = Object.freeze({
    section: 'cuenib:memory',
    order: 'MCP_SERVERS',
    text: rulesText,
  });

  /** @type {Map<symbol, { scope: { session: string, cwd: string | null, epoch: string } } | null>} */
  const tokenSnapshots = new Map();
  const seenTokens = new WeakSet();
  const seenGlobalTokens = new Set();
  const disposers = [];

  const hasSeenToken = (token) =>
    Symbol.keyFor(token) !== undefined ? seenGlobalTokens.has(token) : seenTokens.has(token);
  const markSeenToken = (token) => {
    if (Symbol.keyFor(token) !== undefined) {
      if (seenGlobalTokens.size > 1024) seenGlobalTokens.clear();
      seenGlobalTokens.add(token);
    } else {
      seenTokens.add(token);
    }
  };

  const clearToken = (token) => {
    tokenSnapshots.delete(token);
  };

  const preExecuteDispose = ctx.on('tools/pre-execute', async (exec, next) => {
    if (isDirectCuenibWrite(exec, tracker)) {
      return {
        kind: 'deny',
        reason:
          '禁止直接修改 Cuenib 记忆库目录（~/.cuenib/）。请改用 Cuenib 工具（memory_list / memory_read / memory_write / memory_forget / memory_restore；若在 run_code 模式下请调用 await tools.memory_*）操作。',
      };
    }
    if (isDirectCuenibConfigRead(exec, tracker)) {
      return {
        kind: 'deny',
        reason:
          '禁止直接读取 Cuenib 提取器配置文件（~/.cuenib/config.json），以防凭据泄露。如需诊断请让用户运行 `cuenib extractor check`。',
      };
    }
    if (!ENABLED_TOOLS.has(exec?.name)) {
      return next();
    }
    const token = exec?.token;
    if (typeof token !== 'symbol') {
      return { kind: 'deny', reason: 'UNTRUSTED: missing execution token' };
    }
    if (tokenSnapshots.has(token) || hasSeenToken(token)) {
      tokenSnapshots.set(token, null);
      return { kind: 'deny', reason: 'UNTRUSTED: duplicate execution token' };
    }
    markSeenToken(token);

    let captured = null;
    try {
      captured = tracker.snapshot(exec.agent);
      tokenSnapshots.set(token, { scope: captured });
    } catch (err) {
      tokenSnapshots.set(token, null);
      return { kind: 'deny', reason: `${err.code ?? 'SCOPE_DENIED'}: ${err.message}` };
    }

    let decision;
    try {
      decision = await next();
    } catch (err) {
      clearToken(token);
      throw err;
    }

    if (!decision || decision.kind !== 'allow' || exec.signal?.aborted) {
      clearToken(token);
    }
    return decision;
  });
  if (typeof preExecuteDispose === 'function') disposers.push(preExecuteDispose);

  const resultDispose = ctx.on('tools/result', (exec) => {
    if (typeof exec?.token === 'symbol') {
      clearToken(exec.token);
    }
  });
  if (typeof resultDispose === 'function') disposers.push(resultDispose);

  let noteMutation = () => {};
  let listTool;
  for (const [toolName, description] of ENABLED_TOOLS.entries()) {
    const schema = schemas[toolName];
    if (!schema || typeof schema !== 'object') {
      continue;
    }
    const definition = {
      name: toolName,
      description,
      parameters: schema,
      guidance: sharedGuidance,
      output: {
        schema: { type: 'object' },
        render(_args, value) {
          return [{ type: 'text', text: JSON.stringify(value) }];
        },
      },
      async execute(args, exec) {
        const token = exec?.token;
        if (typeof token !== 'symbol') {
          throw makeCuenibError('UNTRUSTED', 'missing execution token');
        }
        if (exec?.host !== undefined && exec?.host !== null) {
          clearToken(token);
          throw makeCuenibError('SCOPE_DENIED', 'Cuenib runs only on the local host');
        }
        const entry = tokenSnapshots.get(token);
        clearToken(token);
        if (!entry || !entry.scope) {
          throw makeCuenibError(
            'UNTRUSTED',
            'missing or invalidated pre-execute scope snapshot',
          );
        }
        if (exec.signal?.aborted) {
          throw makeCuenibError('ABORTED', 'operation aborted before ticket issue');
        }
        validateBusinessArgs(toolName, schema, args);

        const beforeIssue = tracker.snapshot(exec.agent);
        if (!sameScope(entry.scope, beforeIssue)) {
          throw makeCuenibError(
            'SCOPE_DENIED',
            'session or workspace changed during approval; please retry',
          );
        }

        const callRequest = {
          scope: beforeIssue,
          call: randomUUID(),
          tool: toolName,
          args,
        };
        const issued = await exchange(
          { v: 1, op: 'issue', request: callRequest },
          exec.signal,
        );
        const ticket = issued?.ticket;
        if (typeof ticket !== 'string' || !ticket) {
          throw makeCuenibError('UNTRUSTED', 'failed to obtain single-use execution ticket');
        }

        if (exec.signal?.aborted) {
          throw makeCuenibError('ABORTED', 'operation aborted before invoke');
        }
        const beforeInvoke = tracker.snapshot(exec.agent);
        if (!sameScope(beforeIssue, beforeInvoke)) {
          throw makeCuenibError(
            'SCOPE_DENIED',
            'session or workspace changed before execution; please retry',
          );
        }

        const result = await exchange(
          { v: 1, op: 'invoke', request: callRequest, ticket },
          exec.signal,
        );
        if (toolName === 'memory_write') noteMutation(exec?.agent, result);
        return result;
      },
    };
    if (toolName === 'memory_list') listTool = definition;
    const disposeTool = ctx.tools.register(definition);
    if (typeof disposeTool === 'function') disposers.push(disposeTool);
  }

  const delivery = registerDelivery(ctx, { tracker, exchange, listTool });
  noteMutation = delivery.noteMutation;
  disposers.push(delivery.dispose);

  const cleanup = () => {
    for (const fn of disposers) {
      try {
        fn();
      } catch {
        // Best-effort disposer cleanup.
      }
    }
    tracker.dispose();
    tokenSnapshots.clear();
    seenGlobalTokens.clear();
    disposeActiveProcesses();
  };
  if (typeof ctx.effect === 'function') {
    ctx.effect(() => cleanup);
  }
}
