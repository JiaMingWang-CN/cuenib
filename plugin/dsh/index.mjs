import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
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
    'Create a new memory (expectAbsent=true) or update an existing one using the revision from memory_read (base).',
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

  for (const [toolName, description] of ENABLED_TOOLS.entries()) {
    const schema = schemas[toolName];
    if (!schema || typeof schema !== 'object') {
      continue;
    }
    const disposeTool = ctx.tools.register({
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

        return exchange(
          { v: 1, op: 'invoke', request: callRequest, ticket },
          exec.signal,
        );
      },
    });
    if (typeof disposeTool === 'function') disposers.push(disposeTool);
  }

  const deliveryDispose = registerDelivery(ctx, { tracker, exchange });
  disposers.push(deliveryDispose);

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
