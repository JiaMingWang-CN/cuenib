import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { openHost } from './fixture.mjs';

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

    // Verify shared guidance comes from rules.md without AGY-specific fields/paths
    const listTool = host.tools.get('memory_list');
    assert.equal(typeof listTool?.guidance?.text, 'string');
    assert.equal(listTool.guidance.text.includes('~/.dsh/cuenib/'), true);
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
