import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { openHost } from './fixture.mjs';

test('empty project gets one committed reminder, including through run_code', async () => {
  const host = await openHost();
  try {
    const cwd = path.join(host.baseDir, 'project');
    mkdirSync(cwd);
    const session = host.createSession('first', cwd);
    const agent = { id: session.id, session };
    const messages = [{ id: 'u', role: 'user', content: [{ type: 'text', text: 'go' }] }];
    const step = (n = 1) => host.runPreStep({ agent, messages, step: n },
      async () => ({ kind: 'proceed', messages }));
    const native = await step();
    assert.equal(native.messages.length, 2);
    const { tools } = host.ctx;
    tools.get = (name) => name === 'run_code' ? { name } : undefined;
    assert.equal((await step()).messages.length, 1);
    tools.getRegistration = () => undefined;
    assert.equal((await step()).messages.length, 1);
    tools.getRegistration = () => ({ name: 'memory_list', execute() {} });
    assert.equal((await step()).messages.length, 1);
    tools.getRegistration = (name) => host.tools.get(name);
    const retry = (await step()).messages[1];
    assert.notEqual(retry.id, native.messages[1].id);
    assert.match(retry.content[0].text, /<system-reminder>/);
    assert.match(retry.content[0].text, /await tools\.memory_list\(\{\}\)/);
    assert.match(retry.content[0].text, /await tools\.memory_write/);
    assert.ok(Buffer.byteLength(retry.content[0].text) < 768);
    session.commitUserMessage(retry);
    await new Promise((r) => setTimeout(r, 250));
    assert.equal((await step(2)).messages.length, 1);
    assert.equal((await step()).messages.length, 1);
    host.seedNote(path.join(host.root, 'global'), 'note', '后续摘要', 'PRIVATE_BODY');
    const update = (await step()).messages[1].content[0].text;
    assert.match(update, /后续摘要/);
    assert.doesNotMatch(update, /PRIVATE_BODY|memory_write/);
  } finally {
    await host.close();
  }
});

test('only_committed_message_counts', async () => {
  const host = await openHost();
  try {
    host.initRoot();
    host.seedNote(
      path.join(host.root, 'global'),
      '模板字面量',
      '保留 {{cwd}} 字面量',
      '绝不可出现在目录中的正文哨兵',
    );

    const session = host.createSession('sess-deliv', null);
    const agent = { id: session.id, session };
    const userMsg = {
      id: 'u-1',
      role: 'user',
      content: [{ type: 'text', text: 'hello' }],
      source: { kind: 'user' },
    };

    // 1. Rejected pre-step does NOT confirm delivery
    const rejected = await host.runPreStep(
      { agent, messages: [userMsg], step: 1, signal: new AbortController().signal },
      async () => ({ kind: 'reject', reason: 'blocked' }),
    );
    assert.equal(rejected.kind, 'reject');

    // 2. Empty first step does NOT confirm delivery
    const emptyFirst = await host.runPreStep(
      { agent, messages: [], step: 1, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [] }),
    );
    assert.equal(emptyFirst.messages.length, 0);

    // 3. Aborted pre-step does NOT confirm delivery
    const ac = new AbortController();
    ac.abort();
    const aborted = await host.runPreStep(
      { agent, messages: [userMsg], step: 1, signal: ac.signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(aborted.messages.length, 1);

    // 4. First valid step delivers catalog without body and keeps prior message & {{cwd}}
    const step1 = await host.runPreStep(
      { agent, messages: [userMsg], step: 1, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(step1.messages.length, 2);
    assert.equal(step1.messages[0].id, 'u-1');
    const catalogMsg = step1.messages[1];
    assert.equal(catalogMsg.source.kind, 'cuenib-catalog');
    const text = catalogMsg.content[0].text;
    assert.equal(text.includes('模板字面量'), true);
    assert.equal(text.includes('{{cwd}}'), true);
    assert.equal(text.includes('绝不可出现在目录中的正文哨兵'), false);

    // Commit the message and wait briefly for async confirm exchange
    session.commitUserMessage(catalogMsg);
    await new Promise((r) => setTimeout(r, 250));

    // Read while confirmed state settles; confirm must NOT erase last_read
    const rec = await host.call(
      'memory_read',
      { scope: 'global', id: '模板字面量' },
      { agent },
    );
    const updated = await host.call(
      'memory_write',
      {
        scope: 'global',
        id: '模板字面量',
        base: rec.revision,
        note: {
          name: '模板字面量',
          description: '保留 {{cwd}} 已更新',
          body: '确认不会覆盖并发已读状态',
        },
      },
      { agent },
    );
    assert.equal(updated.status, 'updated');

    // Step 1 with unchanged content after commit should deliver null (no duplicate)
    // First re-read / settle the updated catalog via a committed step
    const stepAfterWrite = await host.runPreStep(
      { agent, messages: [userMsg], step: 1, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(stepAfterWrite.messages.length, 2);
    session.commitUserMessage(stepAfterWrite.messages[1]);
    await new Promise((r) => setTimeout(r, 250));

    const stepUnchanged = await host.runPreStep(
      { agent, messages: [userMsg], step: 1, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(stepUnchanged.messages.length, 1);

    // Verify shared guidance comes from slimmed rules.md without AGY-specific fields/paths
    const listTool = host.tools.get('memory_list');
    assert.equal(typeof listTool?.guidance?.text, 'string');
    assert.equal(listTool.guidance.text.includes('Cuenib 记忆准则'), true);
    assert.equal(listTool.guidance.text.includes('await tools.memory_list({})'), true);
    assert.equal(listTool.guidance.text.includes('_cuenibBinding'), false);
    assert.equal(listTool.guidance.text.includes('~/.gemini/cuenib/'), false);

    // Simulate compaction removing the catalog message from surface -> re-delivers
    session.surface.nodes = [];
    const stepCompacted = await host.runPreStep(
      { agent, messages: [userMsg], step: 2, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(stepCompacted.messages.length, 2);
    assert.equal(stepCompacted.messages[1].content[0].text.includes('模板字面量'), true);

    // Simulate process restart: new Session object with same id and empty surface -> re-delivers
    const resumedSession = host.createSession('sess-deliv', null);
    const resumedAgent = { id: resumedSession.id, session: resumedSession };
    const stepResumed = await host.runPreStep(
      { agent: resumedAgent, messages: [userMsg], step: 1, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(stepResumed.messages.length, 2);
    assert.equal(stepResumed.messages[1].content[0].text.includes('模板字面量'), true);
  } finally {
    await host.close();
  }
});

test('changes_survive_resume', async () => {
  const host = await openHost();
  try {
    host.initRoot();
    const wsA = path.join(host.baseDir, 'ws-a');
    mkdirSync(wsA, { recursive: true });
    const session = host.createSession('sess-resume', wsA);
    const agent = { id: session.id, session };
    const userMsg = {
      id: 'u-r',
      role: 'user',
      content: [{ type: 'text', text: 'go' }],
      source: { kind: 'user' },
    };

    // Corrupt file should produce diagnostic without leaking content
    writeFileSync(
      path.join(host.root, 'global', '坏文件.md'),
      'NOT FRONTMATTER 绝不泄露正文',
      'utf8',
    );
    const s1 = await host.runPreStep(
      { agent, messages: [userMsg], step: 1, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(s1.messages.length, 2);
    assert.equal(s1.messages[1].content[0].text.includes('诊断提示'), true);
    assert.doesNotMatch(s1.messages[1].content[0].text, /memory_write/);
    assert.equal(s1.messages[1].content[0].text.includes('绝不泄露正文'), false);
    session.commitUserMessage(s1.messages[1]);
    await new Promise((r) => setTimeout(r, 250));

    // Agent without Cuenib tools gets no catalog delivery
    const noToolAgent = { id: session.id, session, __hideCuenibTools: true };
    const sNoTool = await host.runPreStep(
      { agent: noToolAgent, messages: [userMsg], step: 1, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(sNoTool.messages.length, 1);

    // Remote host session gets no catalog delivery
    const remoteSess = host.createSession('sess-rem', wsA);
    remoteSess.__remoteHost = { id: 'ssh-1', cwd: '/remote' };
    const sRemote = await host.runPreStep(
      {
        agent: { id: remoteSess.id, session: remoteSess },
        messages: [userMsg],
        step: 1,
        signal: new AbortController().signal,
      },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(sRemote.messages.length, 1);

    // Full lifecycle: create -> rename -> manual edit (summaryStale + needsRead per session) -> forget -> restore -> switch
    const wsB = path.join(host.baseDir, 'ws-b');
    mkdirSync(wsB, { recursive: true });
    const sessionB = host.createSession('sess-resume-b', wsA);
    const agentB = { id: sessionB.id, session: sessionB };

    const created = await host.call(
      'memory_write',
      {
        scope: 'project',
        id: 'lc-old',
        expectAbsent: true,
        note: { name: 'lc-old', description: '初始摘要', body: '初始正文' },
      },
      { agent },
    );
    const renamed = await host.call(
      'memory_write',
      {
        scope: 'project',
        id: 'lc-old',
        base: created.revision,
        note: { name: 'lc-new', description: '改名摘要', body: '改名正文' },
      },
      { agent },
    );
    assert.equal(renamed.id, 'lc-new');

    // Both sessions read lc-new before manual edit
    await host.call('memory_read', { scope: 'project', id: 'lc-new' }, { agent });
    await host.call('memory_read', { scope: 'project', id: 'lc-new' }, { agent: agentB });

    const projParent = path.join(host.root, 'projects');
    const projFolder = (await import('node:fs'))
      .readdirSync(projParent, { withFileTypes: true })
      .find((e) => e.isDirectory()).name;
    writeFileSync(
      path.join(projParent, projFolder, 'lc-new.md'),
      '---\nname: "lc-new"\ndescription: "改名摘要"\n---\n\n人工修改正文\n',
      'utf8',
    );

    const listA1 = await host.call('memory_list', {}, { agent });
    const itemA1 = listA1.items.find((i) => i.id === 'lc-new');
    assert.equal(itemA1.summaryStale, true);
    assert.equal(itemA1.needsRead, true);

    // Re-reading in session A clears only session A's needsRead; session B stays needsRead=true
    const rereadA = await host.call('memory_read', { scope: 'project', id: 'lc-new' }, { agent });
    const listA2 = await host.call('memory_list', {}, { agent });
    assert.equal(Boolean(listA2.items.find((i) => i.id === 'lc-new').needsRead), false);
    const listB1 = await host.call('memory_list', {}, { agent: agentB });
    assert.equal(listB1.items.find((i) => i.id === 'lc-new').needsRead, true);

    // Soft forget & restore
    const trashed = await host.call(
      'memory_forget',
      { scope: 'project', id: 'lc-new', base: rereadA.revision, reason: 'lifecycle forget' },
      { agent },
    );
    const readTrash = await host.call(
      'memory_read',
      { scope: 'project', id: trashed.trashId, trash: true },
      { agent },
    );
    const restored = await host.call(
      'memory_restore',
      { scope: 'project', id: trashed.trashId, base: readTrash.revision, reason: 'lifecycle restore' },
      { agent },
    );
    assert.equal(restored.id, 'lc-new');

    // Switch workspace A -> B: old project entry disappears from catalog
    session.switchWorkspace(wsB);
    const stepB = await host.runPreStep(
      { agent, messages: [userMsg], step: 2, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(stepB.messages.length, 2);
    assert.equal(stepB.messages[1].content[0].text.includes('lc-new'), false);
  } finally {
    await host.close();
  }
});

test('dsh_appends_at_tail_minimal_rules_fallback_and_adaptive_reminders', async () => {
  const host = await openHost();
  try {
    const cwd = path.join(host.baseDir, 'ws-modes');
    mkdirSync(cwd, { recursive: true });
    const session = host.createSession('sess-modes', cwd);
    const agent = { id: session.id, session };

    // Simulate minimal preset where persona has complete: true and strips cuenib:memory
    await host.runAssemble(
      { sections: [{ name: 'persona:prefix', complete: true, text: 'Minimal' }] },
      { agent },
    );

    // Register a downstream pre-step listener (simulates agent-instructions / skills)
    host.ctx.on('agent/pre-step', async (_input, next) => {
      const d = await next();
      return {
        ...d,
        messages: [
          ...d.messages,
          { id: 'skills-1', role: 'user', content: [{ type: 'text', text: '<available_skills/>' }] },
        ],
      };
    });

    const mkUser = (id, text) => ({
      id,
      role: 'user',
      content: [{ type: 'text', text }],
      source: { kind: 'user' },
    });

    const u1 = mkUser('u-1', '开始分析');
    const s1 = await host.runPreStep({ agent, messages: [u1], step: 1, turn: 1 }, async () => ({
      kind: 'proceed',
      messages: [u1],
    }));
    // Must be appended at the very tail (after downstream listener's message)
    assert.equal(s1.messages[s1.messages.length - 1].source.kind, 'cuenib-catalog');
    const catText = s1.messages[s1.messages.length - 1].content[0].text;
    assert.match(catText, /^<system-reminder>\n[\s\S]*\n<\/system-reminder>$/);
    assert.match(catText, /核心准则：/);
    assert.match(catText, /清单/);
    session.commitUserMessage(s1.messages[s1.messages.length - 1]);
    await new Promise((r) => setTimeout(r, 250));

    // Ordinary follow-up turns stay silent until turn 8 interval
    for (let t = 2; t <= 8; t += 1) {
      const ut = mkUser(`u-${t}`, `查看第 ${t} 个文件`);
      const res = await host.runPreStep({ agent, messages: [ut], step: 1, turn: t }, async () => ({
        kind: 'proceed',
        messages: [ut],
      }));
      const last = res.messages[res.messages.length - 1];
      assert.notEqual(last.source?.kind, 'cuenib-reminder', `unexpected reminder on turn ${t}`);
    }
    const u9 = mkUser('u-9', '继续看看');
    const s9 = await host.runPreStep({ agent, messages: [u9], step: 1, turn: 9 }, async () => ({
      kind: 'proceed',
      messages: [u9],
    }));
    const last9 = s9.messages[s9.messages.length - 1];
    assert.equal(last9.source?.kind, 'cuenib-reminder');
    session.commitUserMessage(last9);

    // Signal word triggers immediately on the next turn
    const uSig = mkUser('u-sig', '以后默认统一用 pnpm');
    const sSig = await host.runPreStep({ agent, messages: [uSig], step: 1, turn: 10 }, async () => ({
      kind: 'proceed',
      messages: [uSig],
    }));
    const lastSig = sSig.messages[sSig.messages.length - 1];
    assert.equal(lastSig.source?.kind, 'cuenib-reminder');
    assert.match(lastSig.content[0].text, /memory_list\(\{\}\)/);
    session.commitUserMessage(lastSig);

    // Long loop (step >= 12) triggers at most once per turn
    const sLoop1 = await host.runPreStep(
      { agent, messages: [uSig], step: 12, turn: 10 },
      async () => ({ kind: 'proceed', messages: [uSig] }),
    );
    const loopMsg = sLoop1.messages[sLoop1.messages.length - 1];
    assert.equal(loopMsg.source?.kind, 'cuenib-reminder');
    assert.match(loopMsg.content[0].text, /连续执行多步/);
    session.commitUserMessage(loopMsg);

    const sLoop2 = await host.runPreStep(
      { agent, messages: [uSig], step: 13, turn: 10 },
      async () => ({ kind: 'proceed', messages: [uSig] }),
    );
    assert.notEqual(sLoop2.messages[sLoop2.messages.length - 1].source?.kind, 'cuenib-reminder');

    // Read-only memory_list returns a just-in-time hint and resets the interval counter,
    // without muting the long-loop wrap-up reminder for this turn.
    const listRes = await host.call('memory_list', {}, { agent });
    assert.match(String(listRes.hint ?? ''), /memory_write.*expectAbsent/);
    const uAfter = mkUser('u-after', '顺便看一下日志');
    const sAfter = await host.runPreStep(
      { agent, messages: [uAfter], step: 1, turn: 11 },
      async () => ({ kind: 'proceed', messages: [uAfter] }),
    );
    assert.notEqual(sAfter.messages[sAfter.messages.length - 1].source?.kind, 'cuenib-reminder');

    const sLoopAfterRead = await host.runPreStep(
      { agent, messages: [uAfter], step: 12, turn: 11 },
      async () => ({ kind: 'proceed', messages: [uAfter] }),
    );
    assert.equal(
      sLoopAfterRead.messages[sLoopAfterRead.messages.length - 1].source?.kind,
      'cuenib-reminder',
      'read-only memory_list must not mute long-loop reminder',
    );

    // Next turn: a mutating memory_write DOES mute the long-loop reminder for that turn.
    const uWrite = mkUser('u-write', '继续排查');
    await host.runPreStep({ agent, messages: [uWrite], step: 1, turn: 12 }, async () => ({
      kind: 'proceed',
      messages: [uWrite],
    }));
    await host.call(
      'memory_write',
      {
        scope: 'project',
        id: 'conv-dsh',
        expectAbsent: true,
        note: { name: 'conv-dsh', description: 'desc', body: 'body' },
      },
      { agent },
    );
    const sLoopAfterWrite = await host.runPreStep(
      { agent, messages: [uWrite], step: 12, turn: 12 },
      async () => ({ kind: 'proceed', messages: [uWrite] }),
    );
    assert.notEqual(
      sLoopAfterWrite.messages[sLoopAfterWrite.messages.length - 1].source?.kind,
      'cuenib-reminder',
      'memory_write should mute long-loop reminder for current turn',
    );
  } finally {
    await host.close();
  }
});

test('dsh_blocks_direct_file_writes_to_cuenib_root', async () => {
  const host = await openHost();
  const prevUserProfile = process.env.USERPROFILE;
  const prevHome = process.env.HOME;
  process.env.USERPROFILE = host.homeDir;
  process.env.HOME = host.homeDir;
  try {
    const ws = path.join(host.baseDir, 'ws-guard');
    mkdirSync(ws, { recursive: true });
    const session = host.createSession('sess-guard', ws);
    const agent = { id: session.id, session };
    const targetInside = path.join(host.root, 'global', 'hack.md');

    const runGuard = async (name, args) => {
      const def = { name, execute: async () => ({ ok: true }) };
      let blocked = null;
      const unregister = host.ctx.tools.register(def);
      try {
        await host.call(name, args, { agent });
      } catch (err) {
        blocked = err;
      } finally {
        unregister();
      }
      return blocked;
    };

    const err1 = await runGuard('write', { file_path: targetInside, content: 'x' });
    assert.ok(err1, 'direct write inside cuenib root must be denied');
    assert.match(err1.message, /禁止直接修改 Cuenib 记忆库目录/);

    const err2 = await runGuard('edit', { path: '~/.cuenib/global/hack.md' });
    assert.ok(err2, 'tilde write inside cuenib root must be denied');

    for (const rt of ['agy', 'dsh']) {
      const rtTarget = path.join(host.root, 'runtime', rt, 'sessions', 's.json');
      const errRt = await runGuard('write', { file_path: rtTarget, content: 'x' });
      assert.ok(errRt, `direct write inside runtime/${rt} must be denied`);
    }

    const errMove = await runGuard('apply_patch', {
      input: `*** Begin Patch\n*** Update File: normal.md\n*** Move to: ${targetInside}\n*** End Patch`,
    });
    assert.ok(errMove, 'apply_patch Move to cuenib root must be denied');

    for (const allowed of [
      '~/.cuenib-other/global/ok.md',
      '~/.gemini/cuenib/global/legacy.md',
      '~/.dsh/cuenib/global/legacy.md',
    ]) {
      const okLegacy = await runGuard('edit', { path: allowed });
      assert.equal(okLegacy, null, `must not block ${allowed}`);
    }

    const relToRoot = path.relative(ws, targetInside);
    const err3 = await runGuard('write_file', { Path: relToRoot, Content: 'x' });
    assert.ok(err3, 'relative write inside cuenib root must be denied');

    const err4 = await runGuard('apply_patch', {
      input: `*** Begin Patch\n*** Update File: ${targetInside}\n@@\n-a\n+b\n*** End Patch`,
    });
    assert.ok(err4, 'apply_patch targeting cuenib root must be denied');

    // Workspace write and read/shell remain untouched
    const okWs = await runGuard('write', { file_path: path.join(ws, 'normal.md'), content: 'ok' });
    assert.equal(okWs, null, 'normal workspace write must not be blocked');
    const okRead = await runGuard('read', { file_path: targetInside });
    assert.equal(okRead, null, 'read-only tool must not be blocked');
    const okShell = await runGuard('pwsh', { command: `dir "${host.root}"` });
    assert.equal(okShell, null, 'shell tool must not be blocked');
  } finally {
    if (prevUserProfile === undefined) delete process.env.USERPROFILE;
    else process.env.USERPROFILE = prevUserProfile;
    if (prevHome === undefined) delete process.env.HOME;
    else process.env.HOME = prevHome;
    await host.close();
  }
});

test('dsh_task_memory_todo_boundaries_signals_suppression_and_edge_cases', async () => {
  let exchangeCount = 0;
  const host = await openHost({
    exchangeWrapper: async (req, signal, run) => {
      exchangeCount += 1;
      return run(req, signal);
    },
  });
  try {
    const cwd = path.join(host.baseDir, 'ws-task-dsh');
    mkdirSync(cwd, { recursive: true });
    const session = host.createSession('sess-task-dsh', cwd);
    const agent = { id: session.id, session };
    const mkUser = (id, text) => ({
      id,
      role: 'user',
      content: [{ type: 'text', text }],
      source: { kind: 'user' },
    });
    const runStep = (messages, step, turn, signal = new AbortController().signal) =>
      host.runPreStep({ agent, messages, step, turn, signal }, async () => ({
        kind: 'proceed',
        messages,
      }));
    const lastKind = (res) => res.messages[res.messages.length - 1]?.source?.kind;
    const lastText = (res) => res.messages[res.messages.length - 1]?.content?.[0]?.text ?? '';
    const emitTodo = (todos, { isError = false, name = 'todo_write', token = Symbol('todo'), targetAgent = agent } = {}) => {
      host.emitToolResult(
        { name, callId: 'call-1', token, agent: targetAgent, arguments: { todos }, signal: new AbortController().signal },
        { isError, content: [] },
      );
    };

    const todosInit = [
      { content: '实现功能', status: 'in_progress' },
      { content: '补充测试', status: 'pending' },
    ];
    const todosMid = [
      { content: '实现功能', status: 'completed' },
      { content: '补充测试', status: 'in_progress' },
    ];
    const todosDone = [
      { content: '实现功能', status: 'completed' },
      { content: '补充测试', status: 'completed' },
    ];

    // Turn 1: initial catalog delivery wins over correction signal (no stacking)
    const u1 = mkUser('u1', '以后默认统一用 pnpm');
    const s1 = await runStep([u1], 1, 1);
    assert.equal(lastKind(s1), 'cuenib-catalog');
    assert.doesNotMatch(lastText(s1), /偏好变更/);
    session.commitUserMessage(s1.messages[s1.messages.length - 1]);
    await new Promise((r) => setTimeout(r, 250));

    // Non-trigger words stay silent
    const uNeg = mkUser('u-neg', '这次不要破坏测试，必须通过编译并检查交付规范');
    const sNeg = await runStep([uNeg], 1, 2);
    assert.notEqual(lastKind(sNeg), 'cuenib-reminder');

    // Suppression mutes correction and autonomous reminders for the turn
    const uSup = mkUser('u-sup', '禁止记忆，只读分析一下，记住这个参数也别存');
    const sSup = await runStep([uSup], 1, 3);
    assert.notEqual(lastKind(sSup), 'cuenib-reminder');
    emitTodo(todosInit);
    emitTodo(todosDone);
    const sSupLoop = await runStep([uSup], 10, 3);
    assert.notEqual(lastKind(sSupLoop), 'cuenib-reminder');

    // Explicit correction triggers once on new input
    const uCor = mkUser('u-cor', '以后默认统一用 pnpm');
    const sCor = await runStep([uCor], 1, 4);
    assert.equal(lastKind(sCor), 'cuenib-reminder');
    assert.match(lastText(sCor), /偏好变更/);
    session.commitUserMessage(sCor.messages[sCor.messages.length - 1]);

    // Turn 5: stage at step 9 (callIndex 8), NOT at step 8 (callIndex 7); no extra bridge calls mid-turn
    const u5 = mkUser('u5', '执行两项任务');
    const s5_1 = await runStep([u5], 1, 5);
    assert.notEqual(lastKind(s5_1), 'cuenib-reminder');
    const exBeforeMid = exchangeCount;
    emitTodo(todosInit);
    emitTodo(todosMid);
    assert.notEqual(lastKind(await runStep([u5], 8, 5)), 'cuenib-reminder');
    // Outer run_code result must not be parsed as todo_write
    emitTodo(todosDone, { name: 'run_code' });
    assert.notEqual(lastKind(await runStep([u5], 9, 5)), 'cuenib-reminder');
    assert.equal(exchangeCount, exBeforeMid, 'mid-turn checklist checks must not spawn extra bridge calls');

    // Re-trigger stage at step 9 (callIndex 8) in turn 6
    const u6 = mkUser('u6', '继续两项任务');
    await runStep([u6], 1, 6);
    emitTodo(todosInit);
    // Error result must be ignored
    emitTodo(todosMid, { isError: true });
    // Duplicate token is ignored
    const tokDup = Symbol('dup');
    emitTodo(todosMid, { token: tokDup });
    emitTodo(todosMid, { token: tokDup });
    const stage6 = await runStep([u6], 9, 6);
    assert.equal(lastKind(stage6), 'cuenib-reminder');
    assert.match(lastText(stage6), /下次易重犯/);

    // Wrapup at step 18 (callIndex 17, distance 9 < 10) is skipped and discarded
    emitTodo(todosDone);
    assert.notEqual(lastKind(await runStep([u6], 18, 6)), 'cuenib-reminder');
    // Rebuild and finish at step 19 (callIndex 18, distance 10 >= 10) -> wrapup fires
    const bInit = [
      { content: '核对配置', status: 'in_progress' },
      { content: '运行验证', status: 'pending' },
    ];
    const bDone = [
      { content: '核对配置', status: 'completed' },
      { content: '运行验证', status: 'completed' },
    ];
    emitTodo(bInit);
    emitTodo(bDone);
    const wrap6 = await runStep([u6], 19, 6);
    assert.equal(lastKind(wrap6), 'cuenib-reminder');
    assert.match(lastText(wrap6), /全部完成/);
    // After wrapup, rebuilding checklist never re-opens autonomous reminders in turn 6
    emitTodo(todosInit);
    emitTodo(todosMid);
    assert.notEqual(lastKind(await runStep([u6], 35, 6)), 'cuenib-reminder');

    // Turn 7: mutation cooldown skips 5 calls after write, allows new change on 6th call
    const u7 = mkUser('u7', '维护记忆并继续');
    await runStep([u7], 1, 7);
    await runStep([u7], 8, 7); // activeCallIndex = 7
    await host.call(
      'memory_write',
      {
        scope: 'project',
        id: 'dsh-cd-note',
        expectAbsent: true,
        note: { name: 'dsh-cd-note', description: 'd', body: 'b' },
      },
      { agent },
    );
    // Cooldown skips callIndex 8..12 (steps 9..13); step 14 (callIndex 13) is the 6th call
    const cInit = [
      { id: '1', content: 'C1', status: 'in_progress' },
      { id: '2', content: 'C2', status: 'pending' },
    ];
    const cDone = [
      { id: '1', content: 'C1', status: 'completed' },
      { id: '2', content: 'C2', status: 'completed' },
    ];
    emitTodo(cInit);
    emitTodo(cDone);
    assert.notEqual(lastKind(await runStep([u7], 13, 7)), 'cuenib-reminder');
    emitTodo(bInit);
    emitTodo(bDone);
    const afterCd = await runStep([u7], 14, 7);
    assert.equal(lastKind(afterCd), 'cuenib-reminder');
    assert.match(lastText(afterCd), /全部完成/);

    // Turn 8: same-ID rename + complete simultaneously only rebuilds baseline; all-completed skips stall fallback
    const u8 = mkUser('u8', '改名并完成');
    await runStep([u8], 1, 8);
    emitTodo([
      { id: '1', content: '旧名字', status: 'in_progress' },
      { id: '2', content: '第二项', status: 'pending' },
    ]);
    emitTodo([
      { id: '1', content: '新名字', status: 'completed' },
      { id: '2', content: '第二项', status: 'completed' },
    ]);
    assert.notEqual(lastKind(await runStep([u8], 9, 8)), 'cuenib-reminder');
    assert.notEqual(lastKind(await runStep([u8], 22, 8)), 'cuenib-reminder');

    // Subagent session is ignored
    const subSess = host.createSession('sess-sub', cwd);
    subSess.header.origin = 'subagent';
    const subAgent = { id: subSess.id, session: subSess };
    const subStep = await host.runPreStep(
      { agent: subAgent, messages: [mkUser('su1', '以后默认统一用 pnpm')], step: 1, turn: 1 },
      async () => ({ kind: 'proceed', messages: [mkUser('su1', '以后默认统一用 pnpm')] }),
    );
    assert.notEqual(lastKind(subStep), 'cuenib-reminder');

    // Workspace switch clears pending candidate immediately
    emitTodo(todosInit);
    emitTodo(todosMid);
    const ws2 = path.join(host.baseDir, 'ws-task-dsh-2');
    mkdirSync(ws2, { recursive: true });
    session.switchWorkspace(ws2);
    const swRes = await runStep([u8], 9, 8);
    assert.equal(lastKind(swRes), 'cuenib-catalog');
    assert.doesNotMatch(lastText(swRes), /下次易重犯/);

    // Abort clears pending candidate
    emitTodo(todosInit);
    emitTodo(todosMid);
    const ac = new AbortController();
    ac.abort();
    await runStep([u8], 9, 8, ac.signal);
    assert.notEqual(lastKind(await runStep([u8], 9, 8)), 'cuenib-reminder');
  } finally {
    await host.close();
  }
});

test('dsh_clause_scoped_suppression_blocks_negated_saves_without_blocking_corrections', async () => {
  const host = await openHost();
  try {
    const cwd = path.join(host.baseDir, 'ws-cs-dsh');
    mkdirSync(cwd, { recursive: true });
    const session = host.createSession('sess-cs-dsh', cwd);
    const agent = { id: session.id, session };
    const mkUser = (id, text) => ({
      id,
      role: 'user',
      content: [{ type: 'text', text }],
      source: { kind: 'user' },
    });
    const runStep = (messages, step, turn) =>
      host.runPreStep({ agent, messages, step, turn }, async () => ({
        kind: 'proceed',
        messages,
      }));
    const lastKind = (res) => res.messages[res.messages.length - 1]?.source?.kind;
    const lastText = (res) => res.messages[res.messages.length - 1]?.content?.[0]?.text ?? '';
    const emitTodo = (todos) => {
      host.emitToolResult(
        { name: 'todo_write', callId: 'c', token: Symbol('t'), agent, arguments: { todos }, signal: new AbortController().signal },
        { isError: false, content: [] },
      );
    };

    const sInit = [
      { content: '步骤1', status: 'in_progress' },
      { content: '步骤2', status: 'pending' },
    ];
    const sMid = [
      { content: '步骤1', status: 'completed' },
      { content: '步骤2', status: 'in_progress' },
    ];
    const sDone = [
      { content: '步骤1', status: 'completed' },
      { content: '步骤2', status: 'completed' },
    ];

    const u0 = mkUser('u0', '初始化');
    const c0 = await runStep([u0], 1, 1);
    session.commitUserMessage(c0.messages[c0.messages.length - 1]);
    await new Promise((r) => setTimeout(r, 250));

    const negatives = [
      '不要把这次的结果写入记忆',
      '这次不需要记住',
      'Do not save this result to memory',
      '这次不存',
      '以后不要保存这条记忆',
    ];
    for (let i = 0; i < negatives.length; i += 1) {
      const turn = 2 + i;
      const u = mkUser(`neg-${i}`, negatives[i]);
      assert.notEqual(lastKind(await runStep([u], 1, turn)), 'cuenib-reminder', `turn start: ${negatives[i]}`);
      emitTodo(sInit);
      emitTodo(sMid);
      assert.notEqual(lastKind(await runStep([u], 9, turn)), 'cuenib-reminder', `stage: ${negatives[i]}`);
      emitTodo(sDone);
      assert.notEqual(lastKind(await runStep([u], 19, turn)), 'cuenib-reminder', `wrapup: ${negatives[i]}`);
      assert.notEqual(lastKind(await runStep([u], 21, turn)), 'cuenib-reminder', `stall: ${negatives[i]}`);
    }

    const rules = [
      '请记住，以后用户不存在时要返回404',
      '请记住，以后不要保存明文密码',
      '请记住，以后不要记录访问令牌',
    ];
    for (const [i, text] of rules.entries()) {
      const result = await runStep([mkUser(`rule-${i}`, text)], 1, 7 + i);
      assert.equal(lastKind(result), 'cuenib-reminder', text);
      assert.match(lastText(result), /偏好变更/);
    }
    const uPos = mkUser('u-pos', '记住以后不要用 npm，统一用 pnpm');
    const sPos = await runStep([uPos], 1, 10);
    assert.equal(lastKind(sPos), 'cuenib-reminder');
    assert.match(lastText(sPos), /偏好变更/);
    assert.notEqual(lastKind(await runStep([uPos], 2, 10)), 'cuenib-reminder');

    const uOrd = mkUser('u-ord', '这次必须通过测试');
    assert.notEqual(lastKind(await runStep([uOrd], 1, 11)), 'cuenib-reminder');
  } finally {
    await host.close();
  }
});

test('dsh_lost_reminder_confirm_abort_reject_and_late_catalog_confirm', async () => {
  let exchangeCount = 0;
  let delayConfirm = null;
  let failNextConfirm = false;
  const host = await openHost({
    exchangeWrapper: async (req, signal, run) => {
      exchangeCount += 1;
      if (req.op === 'confirm' && failNextConfirm) {
        failNextConfirm = false;
        return { accepted: false };
      }
      if (req.op === 'confirm' && delayConfirm) {
        const wait = delayConfirm;
        delayConfirm = null;
        await wait;
      }
      return run(req, signal);
    },
  });
  try {
    const cwd = path.join(host.baseDir, 'ws-task3-dsh');
    const cwd2 = path.join(host.baseDir, 'ws-task3-dsh-2');
    mkdirSync(cwd, { recursive: true });
    mkdirSync(cwd2, { recursive: true });
    const mkUser = (id, text) => ({
      id,
      role: 'user',
      content: [{ type: 'text', text }],
      source: { kind: 'user' },
    });
    const lastKind = (res) => res.messages[res.messages.length - 1]?.source?.kind;
    const lastText = (res) => res.messages[res.messages.length - 1]?.content?.[0]?.text ?? '';
    const emitTodo = (agent, todos) => {
      host.emitToolResult(
        { name: 'todo_write', callId: 'c', token: Symbol('t'), agent, arguments: { todos }, signal: new AbortController().signal },
        { isError: false, content: [] },
      );
    };
    const sInit = [
      { content: '任务一', status: 'in_progress' },
      { content: '任务二', status: 'pending' },
    ];
    const sMid = [
      { content: '任务一', status: 'completed' },
      { content: '任务二', status: 'in_progress' },
    ];
    const sDone = [
      { content: '任务一', status: 'completed' },
      { content: '任务二', status: 'completed' },
    ];

    // Session A: lost reminder confirmation must NOT block later turns or spawn extra mid-turn bridge calls
    const sessA = host.createSession('sess-a-lost', cwd);
    const agentA = { id: sessA.id, session: sessA };
    let nextCallsA = 0;
    const stepA = (messages, step, turn, signal = new AbortController().signal) =>
      host.runPreStep({ agent: agentA, messages, step, turn, signal }, async () => {
        nextCallsA += 1;
        return { kind: 'proceed', messages };
      });
    const a1 = await stepA([mkUser('a1', '开始')], 1, 1);
    assert.equal(lastKind(a1), 'cuenib-catalog');
    sessA.commitUserMessage(a1.messages[a1.messages.length - 1]);
    await new Promise((r) => setTimeout(r, 250));
    const aCor = await stepA([mkUser('a2', '以后默认统一用 pnpm')], 1, 2);
    assert.equal(lastKind(aCor), 'cuenib-reminder');
    assert.match(lastText(aCor), /偏好变更/);
    // Intentionally do NOT commit aCor!
    const a3User = mkUser('a3', '执行两项任务');
    await stepA([a3User], 1, 3);
    const exBeforeA = exchangeCount;
    emitTodo(agentA, sInit);
    emitTodo(agentA, sMid);
    const aStage = await stepA([a3User], 9, 3);
    assert.equal(exchangeCount, exBeforeA, 'lost reminder confirm must not trigger extra mid-turn bridge calls');
    assert.equal(lastKind(aStage), 'cuenib-reminder', 'session A stage reminder must still fire on turn 3');
    assert.match(lastText(aStage), /下次易重犯/);
    assert.equal(nextCallsA, 4, 'next() must be called exactly once per pre-step');

    // Session B: abort on step 9 discards pending stage candidate; step 10 must NOT emit stale candidate
    const sessB = host.createSession('sess-b-abort', cwd);
    const agentB = { id: sessB.id, session: sessB };
    const stepB = (messages, step, turn, signal = new AbortController().signal, decisionKind = 'proceed') =>
      host.runPreStep({ agent: agentB, messages, step, turn, signal }, async () => ({
        kind: decisionKind,
        messages,
      }));
    const b1 = await stepB([mkUser('b1', '开始')], 1, 1);
    sessB.commitUserMessage(b1.messages[b1.messages.length - 1]);
    await new Promise((r) => setTimeout(r, 250));
    const b2User = mkUser('b2', '排查任务');
    await stepB([b2User], 1, 2);
    emitTodo(agentB, sInit);
    emitTodo(agentB, sMid);
    const abortAc = new AbortController();
    abortAc.abort();
    await stepB([b2User], 9, 2, abortAc.signal);
    const b10 = await stepB([b2User], 10, 2);
    assert.notEqual(lastKind(b10), 'cuenib-reminder', 'aborted step 9 must discard stale stage candidate before step 10');
    // New progress later in same turn still fires within original budget
    emitTodo(agentB, sDone);
    const bWrap = await stepB([b2User], 11, 2);
    assert.equal(lastKind(bWrap), 'cuenib-reminder');
    assert.match(lastText(bWrap), /全部完成/);

    // Reject also discards pending candidate without resetting used budget
    const b3User = mkUser('b3', '拒绝测试');
    await stepB([b3User], 1, 3);
    emitTodo(agentB, sInit);
    emitTodo(agentB, sMid);
    await stepB([b3User], 9, 3, new AbortController().signal, 'reject');
    assert.notEqual(lastKind(await stepB([b3User], 10, 3)), 'cuenib-reminder');

    // Session C: failed catalog confirm re-delivers safely; late confirm after workspace switch does not overwrite new scope
    const sessC = host.createSession('sess-c-late', cwd);
    const agentC = { id: sessC.id, session: sessC };
    const stepC = (messages, step, turn) =>
      host.runPreStep({ agent: agentC, messages, step, turn }, async () => ({
        kind: 'proceed',
        messages,
      }));
    failNextConfirm = true;
    const c1 = await stepC([mkUser('c1', '首步')], 1, 1);
    assert.equal(lastKind(c1), 'cuenib-catalog');
    sessC.commitUserMessage(c1.messages[c1.messages.length - 1]);
    await new Promise((r) => setTimeout(r, 250));
    const cRetry = await stepC([mkUser('c1', '首步')], 2, 1);
    assert.equal(lastKind(cRetry), 'cuenib-catalog', 'failed catalog confirm must re-deliver');

    let resolveLate;
    delayConfirm = new Promise((r) => { resolveLate = r; });
    sessC.commitUserMessage(cRetry.messages[cRetry.messages.length - 1]);
    await new Promise((r) => setTimeout(r, 50));
    sessC.switchWorkspace(cwd2);
    const cSw = await stepC([mkUser('c2', '切换工作区')], 1, 2);
    assert.equal(lastKind(cSw), 'cuenib-catalog');
    sessC.commitUserMessage(cSw.messages[cSw.messages.length - 1]);
    resolveLate();
    await new Promise((r) => setTimeout(r, 250));
    const cAfterLate = await stepC([mkUser('c2', '切换工作区')], 2, 2);
    assert.notEqual(lastKind(cAfterLate), 'cuenib-catalog', 'late confirm from old workspace must not clobber new confirmed scope');
  } finally {
    await host.close();
  }
});

test('dsh_partial_correction_preserves_other_conventions_and_rules_stay_isolated', async () => {
  const host = await openHost();
  try {
    const cwd = path.join(host.baseDir, 'ws-partial');
    mkdirSync(cwd, { recursive: true });
    const session = host.createSession('sess-partial', cwd);
    const agent = { id: session.id, session };

    // Guidance must not leak AGY-specific fields/paths
    const guidanceText = host.tools.get('memory_list').guidance.text;
    assert.equal(guidanceText.includes('_cuenibBinding'), false);
    assert.equal(guidanceText.includes('~/.gemini/cuenib/'), false);
    assert.equal(guidanceText.includes('适用范围'), true);

    // Seed two lasting conventions: pnpm + Biome + Vitest
    const c1 = await host.call(
      'memory_write',
      {
        scope: 'project',
        id: 'tooling',
        expectAbsent: true,
        note: {
          name: 'tooling',
          description: '主工作区使用 pnpm 与 Biome',
          body: '安装使用 pnpm，格式化使用 Biome。',
        },
      },
      { agent },
    );
    const c2 = await host.call(
      'memory_write',
      {
        scope: 'project',
        id: 'testing',
        expectAbsent: true,
        note: {
          name: 'testing',
          description: '单元测试使用 Vitest（主工作区）',
          body: '默认运行 Vitest。',
        },
      },
      { agent },
    );
    assert.equal(c1.status, 'created');
    assert.equal(c2.status, 'created');

    // Partial correction updates only testing -> Jest after read; tooling remains untouched
    const readTest = await host.call('memory_read', { scope: 'project', id: 'testing' }, { agent });
    const upd = await host.call(
      'memory_write',
      {
        scope: 'project',
        id: 'testing',
        base: readTest.revision,
        note: {
          name: 'testing',
          description: '单元测试使用 Jest（主工作区）',
          body: '主工作区改用 Jest；其余约定不变。',
        },
      },
      { agent },
    );
    assert.equal(upd.status, 'updated');
    const readTool = await host.call('memory_read', { scope: 'project', id: 'tooling' }, { agent });
    assert.equal(readTool.revision, c1.revision);
    assert.match(readTool.body, /pnpm/);
    assert.match(readTool.body, /Biome/);
    const readTestAfter = await host.call('memory_read', { scope: 'project', id: 'testing' }, { agent });
    assert.match(readTestAfter.body, /Jest/);
  } finally {
    await host.close();
  }
});

test('dsh_plan_io_error_injects_notice_without_blocking_next_catalog', async () => {
  let failNextPlan = false;
  const host = await openHost({
    exchangeWrapper: (req, signal, run) => {
      if (req.op === 'plan' && failNextPlan) {
        failNextPlan = false;
        const err = new Error('session lock timed out; no changes were committed');
        err.code = 'IO_ERROR';
        return Promise.reject(err);
      }
      return run(req, signal);
    },
  });
  try {
    host.initRoot();
    host.seedNote(path.join(host.root, 'global'), '稳态项', '摘要', '正文哨兵');
    const session = host.createSession('sess-io-notice', null);
    const agent = { id: session.id, session };
    const userMsg = {
      id: 'u-1',
      role: 'user',
      content: [{ type: 'text', text: 'hi' }],
      source: { kind: 'user' },
    };

    failNextPlan = true;
    const step1 = await host.runPreStep(
      { agent, messages: [userMsg], step: 1, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(step1.messages.length, 2);
    const noticeMsg = step1.messages[1];
    assert.equal(noticeMsg.source.form, 'notice');
    assert.match(noticeMsg.content[0].text, /Cuenib 记忆目录暂不可用（IO_ERROR）/);
    assert.equal(noticeMsg.content[0].text.includes('"items":'), false);
    // Even after committing the notice message, next step must still deliver real catalog.
    session.commitUserMessage(noticeMsg);

    const step2 = await host.runPreStep(
      { agent, messages: [userMsg], step: 1, signal: new AbortController().signal },
      async () => ({ kind: 'proceed', messages: [userMsg] }),
    );
    assert.equal(step2.messages.length, 2);
    assert.equal(step2.messages[1].source.form, 'catalog');
    assert.match(step2.messages[1].content[0].text, /稳态项/);
  } finally {
    await host.close();
  }
});
