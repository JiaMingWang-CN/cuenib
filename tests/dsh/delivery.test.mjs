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

    const err2 = await runGuard('edit', { path: '~/.dsh/cuenib/global/hack.md' });
    assert.ok(err2, 'tilde write inside cuenib root must be denied');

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
