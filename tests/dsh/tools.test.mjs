import test from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { openHost } from './fixture.mjs';

function walkNames(dir, prefix = '') {
  if (!existsSync(dir)) return [];
  const out = [];
  for (const ent of readdirSync(dir, { withFileTypes: true })) {
    const rel = prefix ? `${prefix}/${ent.name}` : ent.name;
    if (ent.isDirectory()) out.push(...walkNames(path.join(dir, ent.name), rel));
    else out.push(rel);
  }
  return out;
}

test('local read keeps body private until requested', async () => {
  const host = await openHost();
  try {
    host.initRoot();
    host.seedNote(path.join(host.root, 'global'), '包管理器', '项目使用 pnpm', '只用 pnpm');

    const session = host.createSession('sess-read-1', null);
    const agent = { id: session.id, session };

    const tool = host.tools.get('memory_list');
    assert.match(tool.description, /\{\}/);
    assert.match(tool.description, /Do not pass scope/);
    assert.deepEqual(Object.keys(tool.parameters.properties).sort(), ['cursor', 'trash']);
    await assert.rejects(
      () => host.call('memory_list', { scope: 'project' }, { agent }),
      (err) => err.code === 'INVALID_INPUT',
    );
    const list = await host.call('memory_list', {}, { agent });
    assert.equal(list.items.length, 1);
    assert.equal(list.items[0].id, '包管理器');
    assert.equal(list.items[0].body, undefined);

    const record = await host.call(
      'memory_read',
      { scope: 'global', id: '包管理器' },
      { agent },
    );
    assert.equal(record.body.trim(), '只用 pnpm');

    // Deployment default directory fallback must NOT be used when header cwd is null
    const projSentinelDir = path.join(host.baseDir, 'deployment-default-must-not-be-used');
    mkdirSync(projSentinelDir, { recursive: true });
    const nullList = await host.call('memory_list', {}, { agent });
    assert.equal(nullList.items.every((i) => i.scope === 'global'), true);
    await assert.rejects(
      () => host.call('memory_read', { scope: 'project', id: '哨兵' }, { agent }),
      (err) => err.code === 'SCOPE_DENIED',
    );
  } finally {
    await host.close();
  }
});

test('denial never reaches disk', async () => {
  const host = await openHost();
  try {
    const wsA = path.join(host.baseDir, 'ws-a');
    const wsB = path.join(host.baseDir, 'ws-b');
    mkdirSync(wsA, { recursive: true });
    mkdirSync(wsB, { recursive: true });

    const session = host.createSession('sess-deny', wsA);
    const agent = { id: session.id, session };

    // 1. Denied by host policy
    await assert.rejects(
      () => host.call('memory_list', {}, { agent, decision: { kind: 'deny', reason: 'no' } }),
      (err) => err.code === 'DENIED',
    );
    assert.equal(existsSync(host.root), false);

    // 2. Cancelled before dispatch
    const ac = new AbortController();
    ac.abort();
    await assert.rejects(
      () => host.call('memory_list', {}, { agent, signal: ac.signal }),
      (err) => err.code === 'ABORTED',
    );
    assert.equal(existsSync(host.root), false);

    // 3. Approval unavailable (treated as deny)
    await assert.rejects(
      () =>
        host.call(
          'memory_list',
          {},
          { agent, decision: { kind: 'deny', reason: 'approval unavailable' } },
        ),
      (err) => err.code === 'DENIED',
    );
    assert.equal(existsSync(host.root), false);

    // 4. Missing Agent
    await assert.rejects(
      () => host.call('memory_list', {}, { agent: undefined }),
      (err) => err.code === 'DENIED',
    );
    assert.equal(existsSync(host.root), false);

    // 5. Remote execution host
    const remoteSess = host.createSession('sess-remote', wsA);
    remoteSess.__remoteHost = { id: 'ssh-1', cwd: '/remote' };
    await assert.rejects(
      () => host.call('memory_list', {}, { agent: { id: remoteSess.id, session: remoteSess } }),
      (err) => err.code === 'DENIED',
    );
    assert.equal(existsSync(host.root), false);

    // 6. A -> B -> A switch during approval must reject even though cwd matches A again
    await assert.rejects(
      () =>
        host.call(
          'memory_list',
          {},
          {
            agent,
            onApprove: async () => {
              session.switchWorkspace(wsB);
              session.switchWorkspace(wsA);
              return { kind: 'allow' };
            },
          },
        ),
      (err) => err.code === 'SCOPE_DENIED',
    );
    assert.equal(existsSync(host.root), false);

    // 7. Duplicate token must be rejected
    const sharedTok = Symbol('dup');
    await assert.rejects(
      async () => {
        await host.call('memory_list', {}, { agent, token: sharedTok });
        await host.call('memory_list', {}, { agent, token: sharedTok });
      },
      (err) => err.code === 'DENIED' || err.code === 'UNTRUSTED',
    );

    // 8. Two different tokens sharing the same model callId do not collide
    host.initRoot();
    host.seedNote(path.join(host.root, 'global'), '并行项', '摘要', '正文');
    const [r1, r2] = await Promise.all([
      host.call('memory_list', {}, { agent, callId: 'same-call-id', token: Symbol('t1') }),
      host.call('memory_list', {}, { agent, callId: 'same-call-id', token: Symbol('t2') }),
    ]);
    assert.equal(r1.items.length, 1);
    assert.equal(r2.items.length, 1);

    // 9. Nested call with parent does not inherit parent authorization when denied
    await assert.rejects(
      () =>
        host.call(
          'memory_list',
          {},
          {
            agent,
            parent: { token: Symbol('parent'), host: undefined },
            decision: { kind: 'deny', reason: 'nested denied' },
          },
        ),
      (err) => err.code === 'DENIED',
    );
  } finally {
    await host.close();
  }
});

test('AGY plugin dist excludes dsh subtree', () => {
  const distPlugin = path.resolve(process.cwd(), 'dist', 'plugin');
  if (existsSync(distPlugin)) {
    const entries = walkNames(distPlugin);
    assert.equal(
      entries.some((e) => e === 'dsh' || e.startsWith('dsh/')),
      false,
      `AGY dist/plugin must not contain dsh subtree: ${entries.join(', ')}`,
    );
  } else {
    // Also verify plugin/dsh exists cleanly as its own subtree
    const dshSrc = path.resolve(process.cwd(), 'plugin', 'dsh');
    assert.equal(existsSync(path.join(dshSrc, 'index.mjs')), true);
  }
  const tmp = mkdtempSync(path.join(tmpdir(), 'cuenib-noop-'));
  writeFileSync(path.join(tmp, 'ok'), '1');
  rmSync(tmp, { recursive: true, force: true });
});

test('strict cordis proxy rejects uninjected ctx properties', async () => {
  const host = await openHost();
  try {
    assert.equal(host.tools.size, 5);
    assert.throws(
      () => host.ctx.cuenibExchange,
      /cannot get property "cuenibExchange" without inject/,
    );
    assert.throws(
      () => host.ctx.nonExistent,
      /cannot get property "nonExistent" without inject/,
    );
  } finally {
    await host.close();
  }
});
