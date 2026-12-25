import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn as realSpawn } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { PassThrough } from 'node:stream';
import path from 'node:path';
import { openHost } from './fixture.mjs';

test('read_before_rename', async () => {
  const host = await openHost();
  try {
    const ws = path.join(host.baseDir, 'repo-a');
    mkdirSync(ws, { recursive: true });
    const s1 = host.createSession('sess-w1', ws);
    const a1 = { id: s1.id, session: s1 };
    const s2 = host.createSession('sess-w2', ws);
    const a2 = { id: s2.id, session: s2 };
    const child = host.createSession('sess-w1-child', ws);
    child.header.parentSessionId = s1.id;
    const aChild = { id: child.id, session: child };

    // Create with mismatched id != note.name must fail INVALID_INPUT
    await assert.rejects(
      () =>
        host.call(
          'memory_write',
          {
            scope: 'project',
            id: 'wrong-id',
            expectAbsent: true,
            note: { name: '包管理器', description: '使用 pnpm', body: '只用 pnpm' },
          },
          { agent: a1 },
        ),
      (err) => err.code === 'INVALID_INPUT',
    );

    // Valid create
    const created = await host.call(
      'memory_write',
      {
        scope: 'project',
        id: 'pkg-mgr',
        expectAbsent: true,
        note: { name: 'pkg-mgr', description: '使用 pnpm', body: '只用 pnpm' },
      },
      { agent: a1 },
    );
    assert.equal(created.status, 'created');
    assert.equal(created.id, 'pkg-mgr');

    // Same name, different content must NOT overwrite
    await assert.rejects(
      () =>
        host.call(
          'memory_write',
          {
            scope: 'project',
            id: 'pkg-mgr',
            expectAbsent: true,
            note: { name: 'pkg-mgr', description: '改用 yarn', body: '不同内容' },
          },
          { agent: a1 },
        ),
      (err) => err.code === 'NAME_CONFLICT' || err.code === 'EXISTS',
    );

    // Sensitive content rejected
    await assert.rejects(
      () =>
        host.call(
          'memory_write',
          {
            scope: 'global',
            id: 'bad-secret',
            expectAbsent: true,
            note: {
              name: 'bad-secret',
              description: 'key',
              body: '-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----',
            },
          },
          { agent: a1 },
        ),
      (err) => err.code === 'SENSITIVE_CONTENT',
    );

    // Another session or child session cannot borrow a1's read proof
    for (const otherAgent of [a2, aChild]) {
      await assert.rejects(
        () =>
          host.call(
            'memory_write',
            {
              scope: 'project',
              id: 'pkg-mgr',
              base: created.revision,
              note: { name: 'pkg-mgr', description: '偷写', body: '未读覆盖' },
            },
            { agent: otherAgent },
          ),
        (err) => err.code === 'PRECONDITION_REQUIRED',
      );
    }

    // Read then rename to 包管理器; old ID becomes invalid
    const read = await host.call('memory_read', { scope: 'project', id: 'pkg-mgr' }, { agent: a1 });
    const updated = await host.call(
      'memory_write',
      {
        scope: 'project',
        id: 'pkg-mgr',
        base: read.revision,
        note: { name: '包管理器', description: '项目 A 使用 pnpm', body: '只用 pnpm install' },
      },
      { agent: a1 },
    );
    assert.equal(updated.id, '包管理器');
    await assert.rejects(
      () => host.call('memory_read', { scope: 'project', id: 'pkg-mgr' }, { agent: a1 }),
      (err) => err.code === 'NOT_FOUND',
    );

    // Manual edit invalidates old base
    const projDir = path.join(host.root, 'projects');
    const folder = (await import('node:fs'))
      .readdirSync(projDir, { withFileTypes: true })
      .find((e) => e.isDirectory()).name;
    const mdPath = path.join(projDir, folder, '包管理器.md');
    writeFileSync(
      mdPath,
      '---\nname: "包管理器"\ndescription: "项目 A 使用 pnpm"\n---\n\n人工手改内容\n',
      'utf8',
    );
    await assert.rejects(
      () =>
        host.call(
          'memory_write',
          {
            scope: 'project',
            id: '包管理器',
            base: updated.revision,
            note: { name: '包管理器', description: '覆盖', body: '不应覆盖手改' },
          },
          { agent: a1 },
        ),
      (err) => err.code === 'CONFLICT',
    );
    assert.equal(readFileSync(mdPath, 'utf8').includes('人工手改内容'), true);
  } finally {
    await host.close();
  }
});

test('two_trash_batches', async () => {
  const host = await openHost();
  try {
    const s = host.createSession('sess-trash', null);
    const a = { id: s.id, session: s };

    // Batch 1 create + soft forget
    const c1 = await host.call(
      'memory_write',
      {
        scope: 'global',
        id: '约定',
        expectAbsent: true,
        note: { name: '约定', description: '版本1', body: '内容1' },
      },
      { agent: a },
    );
    const f1 = await host.call(
      'memory_forget',
      { scope: 'global', id: '约定', base: c1.revision, reason: 'soft 1' },
      { agent: a },
    );

    // Batch 2 recreate + soft forget
    const c2 = await host.call(
      'memory_write',
      {
        scope: 'global',
        id: '约定',
        expectAbsent: true,
        note: { name: '约定', description: '版本2', body: '内容2' },
      },
      { agent: a },
    );
    const f2 = await host.call(
      'memory_forget',
      { scope: 'global', id: '约定', base: c2.revision, reason: 'soft 2' },
      { agent: a },
    );
    assert.notEqual(f1.trashId, f2.trashId);

    // Wildcard permanent delete rejected
    await assert.rejects(
      () =>
        host.call(
          'memory_forget',
          { scope: 'global', id: '*', base: c2.revision, reason: 'purge all', permanent: true },
          { agent: a },
        ),
      (err) => err.code === 'INVALID_INPUT',
    );

    // Restore batch 1 specifically
    const rt1 = await host.call(
      'memory_read',
      { scope: 'global', id: f1.trashId, trash: true },
      { agent: a },
    );
    const rest1 = await host.call(
      'memory_restore',
      { scope: 'global', id: f1.trashId, base: rt1.revision, reason: 'restore batch 1' },
      { agent: a },
    );
    assert.equal(rest1.id, '约定');

    // Restoring batch 2 while active name occupied -> EXISTS, batch 2 preserved
    const rt2 = await host.call(
      'memory_read',
      { scope: 'global', id: f2.trashId, trash: true },
      { agent: a },
    );
    await assert.rejects(
      () =>
        host.call(
          'memory_restore',
          { scope: 'global', id: f2.trashId, base: rt2.revision, reason: 'restore batch 2' },
          { agent: a },
        ),
      (err) => err.code === 'EXISTS',
    );
    const trashList = await host.call('memory_list', { trash: true }, { agent: a });
    assert.equal(trashList.items.some((i) => i.trashId === f2.trashId), true);

    // Explicit permanent delete of specific trash entry removes only that entry
    const purgedTrash = await host.call(
      'memory_forget',
      {
        scope: 'global',
        id: f2.trashId,
        base: rt2.revision,
        reason: 'explicit purge',
        trash: true,
        permanent: true,
      },
      { agent: a },
    );
    assert.equal(purgedTrash.status, 'purged');
    const trashAfter = await host.call('memory_list', { trash: true }, { agent: a });
    assert.equal(trashAfter.items.length, 0);
    assert.equal(existsSync(path.join(host.root, 'global', '约定.md')), true);

    // Merge workflow: update target first, then stale source forget leaves both intact
    const src = await host.call(
      'memory_write',
      {
        scope: 'global',
        id: '来源',
        expectAbsent: true,
        note: { name: '来源', description: '待合并', body: '来源正文' },
      },
      { agent: a },
    );
    const dst = await host.call(
      'memory_write',
      {
        scope: 'global',
        id: '目标',
        expectAbsent: true,
        note: { name: '目标', description: '合并后', body: '合并目标与来源正文' },
      },
      { agent: a },
    );
    assert.equal(dst.status, 'created');
    // Simulate concurrent edit on source before removing it
    const srcPath = path.join(host.root, 'global', '来源.md');
    writeFileSync(
      srcPath,
      '---\nname: "来源"\ndescription: "待合并"\n---\n\n外部新改动\n',
      'utf8',
    );
    await assert.rejects(
      () =>
        host.call(
          'memory_forget',
          { scope: 'global', id: '来源', base: src.revision, reason: 'merged' },
          { agent: a },
        ),
      (err) => err.code === 'CONFLICT',
    );
    assert.equal(existsSync(srcPath), true);
    assert.equal(existsSync(path.join(host.root, 'global', '目标.md')), true);
  } finally {
    await host.close();
  }
});

test('lost_reply_is_not_a_retry', async () => {
  let invokeCount = 0;
  let dropNextStdout = false;
  const host = await openHost({
    exchangeWrapper: async (request, signal, baseExchange) => {
      if (request?.op === 'invoke' && request?.request?.tool === 'memory_write') {
        invokeCount += 1;
        dropNextStdout = invokeCount === 1;
      } else {
        dropNextStdout = false;
      }
      return baseExchange(request, signal);
    },
    spawn: (cmd, args, opts) => {
      const child = realSpawn(cmd, args, opts);
      if (!dropNextStdout) return child;
      dropNextStdout = false;

      // Let the real Rust subprocess finish writing to disk and exit cleanly,
      // then drop its stdout so bridge.mjs itself reports OUTCOME_UNKNOWN.
      const proxy = new EventEmitter();
      proxy.stdin = child.stdin;
      proxy.stdout = new PassThrough();
      proxy.stderr = child.stderr;
      proxy.kill = (...kargs) => child.kill(...kargs);
      child.stdout.resume();
      child.on('error', (e) => proxy.emit('error', e));
      child.on('close', (code, sig) => {
        proxy.stdout.end();
        proxy.emit('close', code, sig);
      });
      return proxy;
    },
  });
  try {
    const s = host.createSession('sess-lost', null);
    const a = { id: s.id, session: s };

    // Denial before dispatch performs zero writes
    await assert.rejects(
      () =>
        host.call(
          'memory_write',
          {
            scope: 'global',
            id: '拒绝项',
            expectAbsent: true,
            note: { name: '拒绝项', description: '拒绝', body: '不应落盘' },
          },
          { agent: a, decision: { kind: 'deny', reason: 'user denied' } },
        ),
      (err) => err.code === 'DENIED',
    );
    assert.equal(existsSync(path.join(host.root, 'global', '拒绝项.md')), false);

    // Lost reply after commit reports OUTCOME_UNKNOWN and does NOT retry
    await assert.rejects(
      () =>
        host.call(
          'memory_write',
          {
            scope: 'global',
            id: '断管项',
            expectAbsent: true,
            note: { name: '断管项', description: '单次提交', body: '只写一次' },
          },
          { agent: a },
        ),
      (err) => err.code === 'OUTCOME_UNKNOWN',
    );
    assert.equal(invokeCount, 1);
    const read = await host.call('memory_read', { scope: 'global', id: '断管项' }, { agent: a });
    assert.equal(read.body.trim(), '只写一次');

    // Concurrent updates with the same base: exactly one succeeds
    const [u1, u2] = await Promise.allSettled([
      host.call(
        'memory_write',
        {
          scope: 'global',
          id: '断管项',
          base: read.revision,
          note: { name: '断管项', description: '竞争1', body: '来自1' },
        },
        { agent: a },
      ),
      host.call(
        'memory_write',
        {
          scope: 'global',
          id: '断管项',
          base: read.revision,
          note: { name: '断管项', description: '竞争2', body: '来自2' },
        },
        { agent: a },
      ),
    ]);
    const okCount = [u1, u2].filter((r) => r.status === 'fulfilled').length;
    assert.equal(okCount, 1);
  } finally {
    await host.close();
  }
});
