import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { buildExtractorEnv } from '../../plugin/dsh/bridge.mjs';
import { matchesSuppression } from '../../plugin/dsh/delivery.mjs';
import { ensureOrReadGeneration, sessionHash } from '../../plugin/dsh/extractor.mjs';
import { openHost } from './fixture.mjs';

const SIGNALS = JSON.parse(
  fs.readFileSync(new URL('../extractor-signals.json', import.meta.url), 'utf8'),
);

test('DSH matches the shared Rust privacy suppression signal cases', () => {
  for (const v of SIGNALS) {
    assert.equal(matchesSuppression(v.text), v.suppress, v.text);
  }
});

function writeEnabledConfig(homeDir, url = 'https://api.deepseek.com', apiKey = 'env:CUENIB_EXTRACTOR_API_KEY') {
  const root = path.join(homeDir, '.cuenib');
  fs.mkdirSync(root, { recursive: true });
  fs.writeFileSync(path.join(root, 'cuenib.root.json'), JSON.stringify({ format: 'cuenib', version: 2 }));
  fs.writeFileSync(
    path.join(root, 'config.json'),
    JSON.stringify({
      extractor: {
        enabled: true,
        provider: 'deepseek',
        modelName: 'deepseek-chat',
        apiKey,
        url,
      },
    }),
  );
  process.env.USERPROFILE = homeDir;
  process.env.HOME = homeDir;
}

function makeWorkspace(host) {
  const ws = path.join(host.baseDir, 'ws');
  fs.mkdirSync(ws, { recursive: true });
  return ws;
}

async function emitPreStep(host, agent, msg, turn = 1) {
  return host.runPreStep(
    { agent, messages: [msg], step: 1, turn, signal: new AbortController().signal },
    async () => ({ kind: 'proceed', messages: [msg] }),
  );
}

function emitSessionEvent(host, session, ev) {
  session.events.push(ev);
  return host.runAssemble ? host.emitSessionEvent?.(session, ev) : undefined;
}

test('DSH collects ordered failure-fix-verify turn events and waits for turn/end', async () => {
  const spawned = [];
  const host = await openHost({
    spawnExtractorHook(payload, apiKeyEnv) {
      spawned.push({ payload, apiKeyEnv });
      return true;
    },
  });
  try {
    writeEnabledConfig(host.homeDir);
    const ws = makeWorkspace(host);
    const session = host.createSession('sess-ffv', ws);
    const agent = { id: session.id, session };

    const u1 = { id: 'u1', role: 'user', content: [{ type: 'text', text: 'Fix the failing test' }], source: { kind: 'user' } };
    session.events.push({ seq: 1, type: 'user/message', data: u1 });
    await emitPreStep(host, agent, u1, 1);

    // Assistant text + tool call + error result + nested call + fix + verify
    session.events.push({
      seq: 2,
      type: 'assistant/message',
      data: { content: [{ type: 'text', text: 'Running tests first.' }] },
    });
    session.events.push({
      seq: 3,
      type: 'tool/call',
      data: { callId: 'c1', name: 'run_command', arguments: { cmd: 'npm test' } },
    });
    session.events.push({
      seq: 4,
      type: 'tool/result',
      data: { toolCallId: 'c1', content: 'ERR! missing script test', isError: true },
    });
    session.events.push({
      seq: 5,
      type: 'tool/call',
      data: { callId: 'c2', parentCallId: 'c1', name: 'run_command', arguments: { cmd: 'pnpm test' } },
    });
    session.events.push({
      seq: 6,
      type: 'tool/result',
      data: { toolCallId: 'c2', content: 'All 12 tests passed', isError: false },
    });

    // agent/turn-stopping arrives BEFORE turn/end: must NOT emit yet.
    await host.emitTurnStopping({ agent, turn: 1 });
    assert.equal(spawned.length, 0, 'must wait for turn/end event');

    // turn/end lands on session/event: emits complete v2 CollectedTurn.
    const endEv = { seq: 7, type: 'turn/end', data: { turn: 1, reason: { kind: 'completed' } } };
    emitSessionEvent(host, session, endEv);

    assert.equal(spawned.length, 1);
    assert.equal(spawned[0].apiKeyEnv, 'CUENIB_EXTRACTOR_API_KEY');
    const turn = spawned[0].payload.turn;
    assert.equal(turn.v, 2);
    assert.equal(turn.host, 'dsh');
    assert.equal(turn.endStatus, 'completed');
    assert.deepEqual(
      turn.events.map((e) => e.kind),
      ['user', 'assistant', 'tool_call', 'tool_result', 'tool_call', 'tool_result'],
    );
    assert.equal(turn.events[3].isError, true);
    assert.equal(turn.events[4].parentCallId, 'c1');
    assert.equal(turn.events[5].content, 'All 12 tests passed');

    // Duplicate turn/end must not re-emit the same turnId.
    emitSessionEvent(host, session, endEv);
    assert.equal(spawned.length, 1);
  } finally {
    await host.close();
  }
});

test('DSH excludes inheritedEventCount on fork, persists cursor, and pauses on compaction', async () => {
  const spawned = [];
  const host = await openHost({
    spawnExtractorHook(payload) {
      spawned.push(payload.turn);
      return true;
    },
  });
  try {
    writeEnabledConfig(host.homeDir);
    const ws = makeWorkspace(host);
    const session = host.createSession('sess-fork', ws);
    session.header.inheritedEventCount = 5;
    const agent = { id: session.id, session };

    // Inherited history (seq 0..4) must be excluded.
    session.events.push({
      seq: 1,
      type: 'user/message',
      data: { id: 'old-u', role: 'user', content: [{ type: 'text', text: 'OLD_FORK_HISTORY' }], source: { kind: 'user' } },
    });
    const uNew = { id: 'new-u', role: 'user', content: [{ type: 'text', text: 'NEW_TURN' }], source: { kind: 'user' } };
    session.events.push({ seq: 5, type: 'user/message', data: uNew });
    await emitPreStep(host, agent, uNew, 1);
    const endEv = { seq: 6, type: 'turn/end', data: { turn: 1, reason: { kind: 'completed' } } };
    emitSessionEvent(host, session, endEv);

    assert.equal(spawned.length, 1);
    assert.equal(JSON.stringify(spawned[0].events).includes('OLD_FORK_HISTORY'), false);
    assert.equal(JSON.stringify(spawned[0].events).includes('NEW_TURN'), true);

    const cursorFile = path.join(
      host.homeDir,
      '.cuenib',
      'runtime',
      'dsh',
      'extractor',
      `${sessionHash('sess-fork')}.collector.json`,
    );
    assert.equal(fs.existsSync(cursorFile), true);
    const saved = JSON.parse(fs.readFileSync(cursorFile, 'utf8'));
    assert.equal(saved.lastSeq, 6);

    // Compaction pauses collector rather than replaying history.
    emitSessionEvent(host, session, { seq: 7, type: 'compaction/start', data: {} });
    const uAfter = { id: 'u-after', role: 'user', content: [{ type: 'text', text: 'AFTER_COMPACT' }], source: { kind: 'user' } };
    session.events.push({ seq: 8, type: 'user/message', data: uAfter });
    await emitPreStep(host, agent, uAfter, 2);
    const endAfter = { seq: 9, type: 'turn/end', data: { turn: 2, reason: { kind: 'completed' } } };
    emitSessionEvent(host, session, endAfter);
    assert.equal(spawned.length, 1);
  } finally {
    await host.close();
  }
});

test('DSH explicit privacy suppression blocks enqueue while explicit memory_write attaches ref', async () => {
  const spawned = [];
  const host = await openHost({
    spawnExtractorHook(payload) {
      spawned.push(payload.turn);
      return true;
    },
  });
  try {
    writeEnabledConfig(host.homeDir);
    const ws = makeWorkspace(host);
    const session = host.createSession('sess-priv', ws);
    const agent = { id: session.id, session };

    // Suppressed turn: never emits.
    const uPriv = { id: 'up', role: 'user', content: [{ type: 'text', text: '不要记住 PRIVATE_XYZ' }], source: { kind: 'user' } };
    session.events.push({ seq: 1, type: 'user/message', data: uPriv });
    await emitPreStep(host, agent, uPriv, 1);
    const e1 = { seq: 2, type: 'turn/end', data: { turn: 1, reason: { kind: 'completed' } } };
    emitSessionEvent(host, session, e1);
    assert.equal(spawned.length, 0);

    // Explicit memory_write turn: still emits turn with explicitWrites ref!
    const uWrite = { id: 'uw', role: 'user', content: [{ type: 'text', text: '记住我用 pnpm，顺便排查了这个报错' }], source: { kind: 'user' } };
    session.events.push({ seq: 3, type: 'user/message', data: uWrite });
    await emitPreStep(host, agent, uWrite, 2);
    await host.call('memory_write', {
      scope: 'project',
      id: 'pkg-pnpm',
      expectAbsent: true,
      note: { name: 'pkg-pnpm', description: 'Use pnpm', body: 'Use pnpm.' },
    }, { agent });
    const e2 = { seq: 4, type: 'turn/end', data: { turn: 2, reason: { kind: 'completed' } } };
    emitSessionEvent(host, session, e2);
    assert.equal(spawned.length, 1);
    assert.equal(spawned[0].explicitWrites.length, 1);
    assert.equal(spawned[0].explicitWrites[0].id, 'pkg-pnpm');
  } finally {
    await host.close();
  }
});

test('DSH config read guard and extractor env isolation', async () => {
  const host = await openHost();
  try {
    const ws = makeWorkspace(host);
    const session = host.createSession('sess-guard', ws);
    const agent = { id: session.id, session };
    const prevUser = process.env.USERPROFILE;
    const prevHome = process.env.HOME;
    process.env.USERPROFILE = host.homeDir;
    process.env.HOME = host.homeDir;
    try {
      const cfgPath = path.join(host.homeDir, '.cuenib', 'config.json');
      const deny = await host.runPreExecute(
        {
          name: 'read_file',
          token: Symbol('read-cfg'),
          agent,
          arguments: { path: cfgPath },
        },
        async () => ({ kind: 'allow' }),
      );
      assert.equal(deny.kind, 'deny');
    } finally {
      if (prevUser === undefined) delete process.env.USERPROFILE;
      else process.env.USERPROFILE = prevUser;
      if (prevHome === undefined) delete process.env.HOME;
      else process.env.HOME = prevHome;
    }

    const env = buildExtractorEnv(
      {
        USERPROFILE: host.homeDir,
        DEEPSEEK_API_KEY: 'sk-ok',
        OTHER_SECRET: 'nope',
        HTTPS_PROXY: 'http://127.0.0.1:7890',
      },
      'DEEPSEEK_API_KEY',
    );
    assert.equal(env.DEEPSEEK_API_KEY, 'sk-ok');
    assert.equal(env.HTTPS_PROXY, 'http://127.0.0.1:7890');
    assert.equal(env.OTHER_SECRET, undefined);
  } finally {
    await host.close();
  }
});

test('DSH replays 10 real 0.4.0-rc.1 shaped turns keeping all replies, tool outputs, errors, and PTC calls', async () => {
  const spawned = [];
  const host = await openHost({
    spawnExtractorHook(payload) {
      spawned.push(payload.turn);
      return true;
    },
  });
  try {
    writeEnabledConfig(host.homeDir);
    const ws = makeWorkspace(host);
    const session = host.createSession('sess-real-10', ws);
    const agent = { id: session.id, session };

    // Inherited seed marker from fork (must be excluded).
    session.events.push({
      seq: 0,
      type: 'user/message',
      data: { id: 'seed-u', role: 'user', content: [{ type: 'text', text: 'FORK_SEED_IGNORED' }], source: { kind: 'user' } },
    });
    session.events.push({ seq: 1, type: 'session/end-seed', data: { inherited: true } });

    let seq = 2;
    let expectedAssistantCount = 0;
    let expectedToolResultCount = 0;
    let expectedErrorCount = 0;

    for (let turn = 1; turn <= 10; turn += 1) {
      const uid = `u-real-${turn}`;
      const uMsg = { id: uid, role: 'user', content: [{ type: 'text', text: `User turn ${turn}` }], source: { kind: 'user' } };
      session.events.push({ seq: seq++, type: 'user/message', data: uMsg });
      await emitPreStep(host, agent, uMsg, turn);

      // Emit real nested assistant/message with hidden reasoning + visible text + tool-call
      const cid = `call-real-${turn}`;
      session.events.push({
        seq: seq++,
        type: 'assistant/message',
        data: {
          turn,
          step: 1,
          message: {
            id: `asst-${turn}-1`,
            role: 'assistant',
            content: [
              { type: 'reasoning', text: `HIDDEN_COT_${turn}` },
              { type: 'text', text: `Agent reply ${turn}.1` },
              { type: 'tool-call', id: cid, name: 'run_code', arguments: JSON.stringify({ cmd: `step-${turn}` }) },
            ],
          },
        },
      });
      expectedAssistantCount += 1;

      session.events.push({
        seq: seq++,
        type: 'tool/call',
        data: { turn, step: 1, callId: cid, name: 'run_code', arguments: JSON.stringify({ cmd: `step-${turn}` }) },
      });

      const isErr = turn % 3 === 0;
      if (isErr) expectedErrorCount += 1;
      session.events.push({
        seq: seq++,
        type: 'tool/result',
        data: {
          turn,
          step: 1,
          message: {
            role: 'tool',
            source: { kind: 'tool', callId: cid },
            toolCallId: cid,
            content: [{ type: 'text', text: isErr ? `Command failed at turn ${turn}` : `Output ok at turn ${turn}` }],
            isError: isErr,
          },
          ...(isErr ? { error: { name: 'ExecError', code: 'EXIT_1', message: `exit code 1 turn ${turn}` } } : {}),
        },
      });
      expectedToolResultCount += 1;

      // Also include a nested PTC dispatch on even turns.
      if (turn % 2 === 0) {
        session.events.push({
          seq: seq++,
          type: 'tool/ptc-dispatch',
          data: {
            rootCallId: cid,
            parentCallId: cid,
            subCallId: `sub-${turn}`,
            name: 'read_file',
            arguments: JSON.stringify({ path: `src/file-${turn}.rs` }),
            isError: false,
            content: `PTC content ${turn}`,
          },
        });
        expectedToolResultCount += 1;
      }

      session.events.push({
        seq: seq++,
        type: 'assistant/message',
        data: {
          turn,
          step: 2,
          message: {
            id: `asst-${turn}-2`,
            role: 'assistant',
            content: [
              { type: 'reasoning', text: `HIDDEN_COT_${turn}_FINAL` },
              { type: 'text', text: `Agent final reply ${turn}.2` },
            ],
          },
        },
      });
      expectedAssistantCount += 1;

      const endEv = { seq: seq++, type: 'turn/end', data: { turn, reason: { kind: 'completed' } } };
      emitSessionEvent(host, session, endEv);
    }

    assert.equal(spawned.length, 10);
    let actualAssistant = 0;
    let actualResults = 0;
    let actualErrors = 0;
    let actualPtcNested = 0;
    for (const t of spawned) {
      const serialized = JSON.stringify(t);
      assert.equal(serialized.includes('FORK_SEED_IGNORED'), false);
      assert.equal(serialized.includes('HIDDEN_COT_'), false);
      for (const ev of t.events) {
        if (ev.kind === 'assistant') {
          assert.ok(ev.text.length > 0);
          actualAssistant += 1;
        } else if (ev.kind === 'tool_result') {
          assert.ok(ev.content.length > 0, `empty tool result in ${t.turnId}`);
          actualResults += 1;
          if (ev.isError) actualErrors += 1;
        } else if (ev.kind === 'tool_call' && ev.parentCallId) {
          actualPtcNested += 1;
        }
      }
    }
    assert.equal(actualAssistant, expectedAssistantCount);
    assert.equal(actualResults, expectedToolResultCount);
    assert.equal(actualErrors, expectedErrorCount);
    assert.equal(actualPtcNested, 5);
  } finally {
    await host.close();
  }
});

test('DSH real payload wire-roundtrip preserves isError=true inside Rust cuenib.exe extract', async () => {
  const http = await import('node:http');
  const requests = [];
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (chunk) => { body += chunk; });
    req.on('end', () => {
      requests.push(body);
      const reply = requests.length === 1
        ? JSON.stringify({
            currentGoal: 'verify error propagation',
            completed: [],
            keyDecisions: [],
            pitfallsAndFixes: ['EXIT_1 on npm test'],
            unresolved: [],
          })
        : JSON.stringify({ actions: [] });
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ choices: [{ finish_reason: 'stop', message: { content: reply } }] }));
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();

  let capturedEnvelope = null;
  const host = await openHost({
    spawnExtractorHook(payload) {
      capturedEnvelope = payload;
      return true;
    },
  });
  try {
    writeEnabledConfig(host.homeDir, `http://127.0.0.1:${port}`, 'fake-key');
    const ws = makeWorkspace(host);
    const session = host.createSession('sess-wire-err', ws);
    const agent = { id: session.id, session };
    const u1 = { id: 'u1', role: 'user', content: [{ type: 'text', text: 'Run failing command' }], source: { kind: 'user' } };
    session.events.push({ seq: 0, type: 'user/message', data: u1 });
    await emitPreStep(host, agent, u1, 1);
    session.events.push({
      seq: 1,
      type: 'assistant/message',
      data: { message: { content: [{ type: 'text', text: 'Checking command now.' }] } },
    });
    session.events.push({
      seq: 2,
      type: 'tool/call',
      data: { callId: 'c-err', name: 'run_command', arguments: JSON.stringify({ cmd: 'npm test' }) },
    });
    session.events.push({
      seq: 3,
      type: 'tool/result',
      data: {
        message: {
          role: 'tool',
          toolCallId: 'c-err',
          content: [{ type: 'text', text: 'BOOM_REAL_FAILURE' }],
          isError: true,
        },
        error: { name: 'ExecError', code: 'EXIT_1', message: 'exit 1' },
      },
    });
    emitSessionEvent(host, session, { seq: 4, type: 'turn/end', data: { turn: 1, reason: { kind: 'completed' } } });
    assert.ok(capturedEnvelope);

    const { spawn } = await import('node:child_process');
    const exePath = path.join(process.cwd(), 'target', 'debug', 'cuenib.exe');
    const res = await new Promise((resolve, reject) => {
      const child = spawn(exePath, ['extract', '--host', 'dsh', '--flush', '--idle-ms', '50'], {
        env: { ...process.env, USERPROFILE: host.homeDir, HOME: host.homeDir },
        stdio: ['pipe', 'pipe', 'pipe'],
      });
      let stderr = '';
      child.stderr.on('data', (c) => { stderr += c; });
      child.on('error', reject);
      child.on('close', (status) => resolve({ status, stderr }));
      child.stdin.end(JSON.stringify(capturedEnvelope), 'utf8');
    });
    assert.equal(res.status, 0, res.stderr);
    assert.equal(requests.length, 2);
    assert.ok(requests[0].includes('Checking command now.'));
    assert.ok(requests[0].includes('BOOM_REAL_FAILURE'));
    assert.ok(requests[0].includes('ERROR'), `expected ERROR marker in Rust prompt, got: ${requests[0]}`);
  } finally {
    server.close();
    await host.close();
  }
});

test('DSH refuses a damaged generation without overwriting it', async () => {
  const host = await openHost({});
  try {
    writeEnabledConfig(host.homeDir);
    const root = path.join(host.homeDir, '.cuenib');
    const id = 'generation-check';
    assert.match(ensureOrReadGeneration(root, id), /^[0-9a-f]{32}$/);
    const file = path.join(root, 'runtime', 'dsh', 'extractor', `${sessionHash(id)}.generation`);
    for (const invalid of ['', '01234', 'z'.repeat(32)]) {
      fs.writeFileSync(file, invalid);
      assert.equal(ensureOrReadGeneration(root, id), null);
      assert.equal(fs.readFileSync(file, 'utf8'), invalid);
    }
  } finally {
    await host.close();
  }
});
