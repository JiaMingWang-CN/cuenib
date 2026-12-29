import { createHash, randomUUID } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnExtractor } from './bridge.mjs';

const MAX_PAYLOAD_BYTES = 512 * 1024;
const MAX_TOOL_CONTENT_BYTES = 16 * 1024;
const TURN_SCHEMA_VERSION = 2;
const REPARSE_POINT_ATTR = 0x400;
const CATALOG_SOURCE_KIND = 'cuenib-catalog';

function sha256Hex(value) {
  return createHash('sha256').update(String(value)).digest('hex');
}

export function sessionHash(sessionId) {
  return sha256Hex(sessionId).slice(0, 32);
}

function resolveHomeDir() {
  return process.env.USERPROFILE || process.env.HOME || os.homedir();
}

function ensureDirChainSafe(root, segments) {
  let cur = root;
  const rootStat = fs.lstatSync(cur);
  if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) return null;
  for (const seg of segments) {
    cur = path.join(cur, seg);
    if (!fs.existsSync(cur)) {
      fs.mkdirSync(cur);
    }
    const st = fs.lstatSync(cur);
    if (st.isSymbolicLink() || !st.isDirectory()) return null;
  }
  return cur;
}

function hasValidV2Marker(root) {
  try {
    const markerPath = path.join(root, 'cuenib.root.json');
    const st = fs.lstatSync(markerPath);
    if (st.isSymbolicLink() || !st.isFile() || st.nlink > 1) return false;
    const data = JSON.parse(fs.readFileSync(markerPath, 'utf8'));
    return data?.format === 'cuenib' && data?.version === 2;
  } catch {
    return false;
  }
}

function isSafeRegularFileChain(filePath) {
  try {
    const st = fs.lstatSync(filePath);
    if (st.isSymbolicLink() || !st.isFile() || st.nlink > 1) return false;
    if (typeof st.mode === 'number' && (st.mode & REPARSE_POINT_ATTR) !== 0 && !st.isFile()) {
      return false;
    }
    return true;
  } catch {
    return false;
  }
}

function normalizeEndpointForFingerprint(provider, rawUrl) {
  const effective = rawUrl && String(rawUrl).trim().length > 0
    ? String(rawUrl).trim()
    : provider === 'deepseek'
      ? 'https://api.deepseek.com'
      : '';
  if (!effective) return null;
  let parsed;
  try {
    parsed = new URL(effective);
  } catch {
    return null;
  }
  if (parsed.username || parsed.password || parsed.search || parsed.hash) return null;
  const host = parsed.hostname.toLowerCase();
  const isLoopback = host === '127.0.0.1' || host === 'localhost' || host === '[::1]' || host === '::1';
  if (parsed.protocol !== 'https:' && !(parsed.protocol === 'http:' && isLoopback)) return null;
  let p = parsed.pathname.replace(/\/+$/, '');
  if (provider === 'deepseek') {
    if (!p.endsWith('/chat/completions')) p = `${p}/chat/completions`;
  } else if (provider === 'openai-chat') {
    if (!p.endsWith('/chat/completions')) p = p === '' || p === '/' ? '/v1/chat/completions' : `${p}/chat/completions`;
  } else if (provider === 'openai-responses') {
    if (!p.endsWith('/responses')) p = p === '' || p === '/' ? '/v1/responses' : `${p}/responses`;
  } else {
    return null;
  }
  parsed.pathname = p.startsWith('/') ? p : `/${p}`;
  return parsed.toString();
}

export function preflightConfig() {
  try {
    const home = resolveHomeDir();
    const root = path.join(home, '.cuenib');
    if (!fs.existsSync(root) || !hasValidV2Marker(root)) return null;
    const cfgPath = path.join(root, 'config.json');
    if (!fs.existsSync(cfgPath) || !isSafeRegularFileChain(cfgPath)) return null;
    const parsed = JSON.parse(fs.readFileSync(cfgPath, 'utf8'));
    const ext = parsed?.extractor;
    if (!ext || typeof ext !== 'object' || ext.enabled !== true) return null;
    const provider = typeof ext.provider === 'string' ? ext.provider.trim() : '';
    const modelName = typeof ext.modelName === 'string' ? ext.modelName.trim() : '';
    const apiKeyRaw = typeof ext.apiKey === 'string' ? ext.apiKey.trim() : '';
    if (!provider || !modelName || !apiKeyRaw) return null;
    const endpoint = normalizeEndpointForFingerprint(provider, ext.url);
    if (!endpoint) return null;
    let apiKeyEnv = null;
    if (apiKeyRaw.startsWith('env:')) {
      const envName = apiKeyRaw.slice(4);
      if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(envName)) return null;
      apiKeyEnv = envName;
    }
    const targetFingerprint = sha256Hex(`${provider}\0${modelName}\0${endpoint}`);
    return { root, provider, modelName, endpoint, apiKeyEnv, targetFingerprint };
  } catch {
    return null;
  }
}

export function ensureOrReadGeneration(root, sessionId) {
  try {
    const dir = ensureDirChainSafe(root, ['runtime', 'dsh', 'extractor']);
    if (!dir) return null;
    const filePath = path.join(dir, `${sessionHash(sessionId)}.generation`);
    if (fs.existsSync(filePath)) {
      if (!isSafeRegularFileChain(filePath)) return null;
      const val = fs.readFileSync(filePath, 'utf8').trim();
      return /^[0-9a-f]{32}$/i.test(val) ? val : null;
    }
    const gen = randomUUID().replaceAll('-', '');
    fs.writeFileSync(filePath, gen, { encoding: 'utf8', flag: 'wx' });
    return gen;
  } catch {
    try {
      const filePath = path.join(root, 'runtime', 'dsh', 'extractor', `${sessionHash(sessionId)}.generation`);
      if (fs.existsSync(filePath) && isSafeRegularFileChain(filePath)) {
        const val = fs.readFileSync(filePath, 'utf8').trim();
        return /^[0-9a-f]{32}$/i.test(val) ? val : null;
      }
    } catch {
      // Fail closed.
    }
    return null;
  }
}

function collectorStatePath(root, sessionId) {
  return path.join(root, 'runtime', 'dsh', 'extractor', `${sessionHash(sessionId)}.collector.json`);
}

function loadCollectorState(root, sessionId) {
  try {
    const p = collectorStatePath(root, sessionId);
    if (!fs.existsSync(p) || !isSafeRegularFileChain(p)) return null;
    const parsed = JSON.parse(fs.readFileSync(p, 'utf8'));
    if (!parsed || typeof parsed !== 'object') return null;
    return parsed;
  } catch {
    return null;
  }
}

function saveCollectorState(root, sessionId, state) {
  try {
    const dir = ensureDirChainSafe(root, ['runtime', 'dsh', 'extractor']);
    if (!dir) return;
    const target = path.join(dir, `${sessionHash(sessionId)}.collector.json`);
    const tmp = path.join(dir, `${sessionHash(sessionId)}.collector.tmp-${process.pid}-${Date.now()}`);
    fs.writeFileSync(tmp, JSON.stringify(state), 'utf8');
    fs.renameSync(tmp, target);
  } catch {
    // Best-effort collector cursor persistence.
  }
}

function truncateUtf8Bytes(text, maxBytes) {
  const s = String(text ?? '');
  const buf = Buffer.from(s, 'utf8');
  if (buf.length <= maxBytes) return { content: s, truncated: false };
  let end = maxBytes;
  while (end > 0 && (buf[end] & 0xc0) === 0x80) end -= 1;
  return { content: buf.subarray(0, end).toString('utf8'), truncated: true };
}

function extractTextBlocks(content) {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content
    .filter((b) => b && b.type === 'text' && typeof b.text === 'string')
    .map((b) => b.text)
    .join('\n');
}

function parseMaybeJsonArgs(raw) {
  if (raw === undefined || raw === null) return null;
  if (typeof raw !== 'string') return raw;
  const trimmed = raw.trim();
  if (!trimmed) return raw;
  if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
    try {
      return JSON.parse(trimmed);
    } catch {
      return raw;
    }
  }
  return raw;
}

function formatErrorInfo(error) {
  if (!error || typeof error !== 'object') {
    return typeof error === 'string' ? error.trim() : '';
  }
  const parts = [];
  for (const k of ['name', 'code', 'message']) {
    if (typeof error[k] === 'string' && error[k].trim()) {
      parts.push(error[k].trim());
    }
  }
  return parts.join(': ');
}

function getAllEvents(session) {
  try {
    if (typeof session?.snapshotEvents === 'function') {
      return session.snapshotEvents() ?? [];
    }
    if (Array.isArray(session?.events)) {
      return session.events;
    }
  } catch {
    // Fail closed if host snapshot throws.
  }
  return [];
}

function getEventsFrom(session, fromSeq) {
  try {
    if (typeof session?.snapshotEvents === 'function') {
      // DSH fixture / host may treat the argument as an array slice index OR a seq value;
      // filter safely by seq >= fromSeq against the snapshot.
      const list = session.snapshotEvents() ?? [];
      return list.filter((ev) => typeof ev?.seq === 'number' && ev.seq >= fromSeq);
    }
    if (Array.isArray(session?.events)) {
      return session.events.filter((ev) => typeof ev?.seq === 'number' && ev.seq >= fromSeq);
    }
  } catch {
    // Fail closed if host snapshot throws.
  }
  return [];
}

function detectInheritedCut(session, events) {
  let cut = 0;
  for (const candidate of [session?.inheritedEventCount, session?.header?.inheritedEventCount]) {
    if (typeof candidate === 'number' && Number.isSafeInteger(candidate) && candidate > cut) {
      cut = candidate;
    }
  }
  for (const ev of events) {
    if (ev?.type === 'session/end-seed' && ev.data?.inherited === true && typeof ev.seq === 'number') {
      if (ev.seq + 1 > cut) cut = ev.seq + 1;
    }
  }
  return cut;
}

function mapEndStatus(reason) {
  const kind = String(reason?.kind ?? reason ?? '').toLowerCase();
  if (kind === 'completed') return 'completed';
  if (kind.includes('cancel') || kind.includes('abort') || kind.includes('interrupt')) return 'cancelled';
  if (kind.includes('error') || kind.includes('fail')) return 'error';
  return kind ? { other: kind } : { other: 'unknown' };
}

function stableTurnId(sessionId, historyVersion, inputAnchor) {
  return sha256Hex(`dsh\0${sessionId}\0${historyVersion}\0${inputAnchor}`).slice(0, 32);
}

/**
 * Pure DSH turn collector. Emits unified v2 `CollectedTurn` payloads to the
 * Rust background queue worker and keeps a lightweight persisted cursor.
 */
export function createDshExtractorTracker() {
  /** @type {WeakMap<object, object>} */
  const sessions = new WeakMap();

  const ensureSessionState = (session, cfg) => {
    let st = sessions.get(session);
    if (st && st.targetFingerprint === cfg.targetFingerprint) return st;

    const persisted = loadCollectorState(cfg.root, session.id);
    const inherited = detectInheritedCut(session, getAllEvents(session));
    const initialLastSeq = persisted && persisted.sessionId === session.id && typeof persisted.lastSeq === 'number'
      ? Math.max(persisted.lastSeq, inherited - 1)
      : inherited > 0
        ? inherited - 1
        : -1;
    const historyVersion = persisted && persisted.sessionId === session.id && typeof persisted.historyVersion === 'string'
      ? persisted.historyVersion
      : randomUUID().replaceAll('-', '').slice(0, 16);

    st = {
      sessionId: session.id,
      targetFingerprint: cfg.targetFingerprint,
      historyVersion,
      lastSeq: initialLastSeq,
      project: persisted?.project ?? session?.header?.cwd ?? null,
      pausedReason: persisted?.pausedReason ?? null,
      activeTurn: null,
      emittedTurnIds: new Set(),
    };
    sessions.set(session, st);
    return st;
  };

  const persist = (cfg, st) => {
    saveCollectorState(cfg.root, st.sessionId, {
      sessionId: st.sessionId,
      historyVersion: st.historyVersion,
      lastSeq: st.lastSeq,
      project: st.project,
      pausedReason: st.pausedReason,
    });
  };

  const finalizeTurn = (session, endEvent = null) => {
    const cfg = preflightConfig();
    if (!cfg || !session?.id) return false;
    const st = ensureSessionState(session, cfg);
    if (st.pausedReason) return false;

    const active = st.activeTurn;
    if (!active) return false;

    const allEvents = getAllEvents(session);
    if (allEvents.length === 0) return false;

    // Detect compaction/truncation against last persisted seq.
    const maxEventSeq = allEvents.reduce((m, ev) => (typeof ev?.seq === 'number' && ev.seq > m ? ev.seq : m), -1);
    if (st.lastSeq > maxEventSeq && maxEventSeq >= 0) {
      st.pausedReason = 'history_truncated';
      st.activeTurn = null;
      persist(cfg, st);
      return false;
    }

    const fromSeq = active.startSeq != null ? active.startSeq : st.lastSeq + 1;
    const slice = getEventsFrom(session, fromSeq);
    if (slice.length === 0) return false;

    // Require an actual turn/end event to confirm completion unless explicitly provided.
    const turnEndEv = endEvent ?? [...slice].reverse().find(
      (ev) => ev?.type === 'turn/end' && (active.turn == null || ev.data?.turn == null || ev.data.turn === active.turn),
    );
    if (!turnEndEv) return false;

    const endSeq = typeof turnEndEv.seq === 'number' ? turnEndEv.seq : maxEventSeq;
    const turnEvents = [];
    const seenToolCalls = new Map();

    for (const ev of slice) {
      if (typeof ev?.seq === 'number' && ev.seq > endSeq) break;
      if (ev?.type === 'user/message') {
        const kind = ev.data?.source?.kind;
        if (kind === CATALOG_SOURCE_KIND || (kind !== undefined && kind !== 'user')) continue;
        const text = extractTextBlocks(ev.data?.content);
        if (text) turnEvents.push({ kind: 'user', text });
      } else if (ev?.type === 'assistant/message') {
        if (ev.data?.interrupted === true) continue;
        // Real DSH 0.4.0-rc.1 nests blocks under data.message.content; keep flat fallback for legacy fixtures.
        const content = ev.data?.message?.content ?? ev.data?.content;
        const text = extractTextBlocks(content);
        if (text) turnEvents.push({ kind: 'assistant', text });
      } else if (ev?.type === 'tool/call') {
        const callId = typeof ev.data?.callId === 'string' && ev.data.callId ? ev.data.callId : null;
        const parentCallId = typeof (ev.data?.parentCallId ?? ev.data?.parentToolCallId) === 'string'
          ? (ev.data.parentCallId ?? ev.data.parentToolCallId)
          : null;
        const name = String(ev.data?.name ?? '').trim();
        if (!name) continue;
        if (callId) seenToolCalls.set(callId, name);
        turnEvents.push({
          kind: 'tool_call',
          callId,
          parentCallId,
          name,
          arguments: parseMaybeJsonArgs(ev.data?.arguments),
        });
      } else if (ev?.type === 'tool/result') {
        const msg = ev.data?.message;
        const callId = typeof (msg?.toolCallId ?? msg?.source?.callId ?? ev.data?.toolCallId ?? ev.data?.callId) === 'string'
          ? (msg?.toolCallId ?? msg?.source?.callId ?? ev.data?.toolCallId ?? ev.data?.callId)
          : null;
        const rawSource = msg?.content ?? ev.data?.content;
        let raw = typeof rawSource === 'string'
          ? rawSource
          : Array.isArray(rawSource)
            ? extractTextBlocks(rawSource)
            : ev.data?.result != null
              ? typeof ev.data.result === 'string'
                ? ev.data.result
                : JSON.stringify(ev.data.result)
              : '';
        const errText = formatErrorInfo(ev.data?.error);
        if (errText && !raw.includes(errText)) {
          raw = raw ? `${raw}\n${errText}` : errText;
        }
        const { content, truncated } = truncateUtf8Bytes(raw, MAX_TOOL_CONTENT_BYTES);
        const isError = msg?.isError === true || ev.data?.isError === true || ev.data?.error != null;
        const name = callId ? (seenToolCalls.get(callId) ?? null) : null;
        const unknownLink = !callId && seenToolCalls.size > 1;
        turnEvents.push({
          kind: 'tool_result',
          callId,
          name,
          content,
          isError,
          truncated,
          unknownLink,
        });
      } else if (ev?.type === 'tool/ptc-dispatch') {
        const subCallId = typeof ev.data?.subCallId === 'string' && ev.data.subCallId ? ev.data.subCallId : null;
        const parentCallId = typeof ev.data?.parentCallId === 'string' && ev.data.parentCallId ? ev.data.parentCallId : null;
        const name = String(ev.data?.name ?? '').trim();
        if (!name) continue;
        turnEvents.push({
          kind: 'tool_call',
          callId: subCallId,
          parentCallId,
          name,
          arguments: parseMaybeJsonArgs(ev.data?.arguments),
        });
        const rawSource = ev.data?.content;
        let raw = typeof rawSource === 'string'
          ? rawSource
          : Array.isArray(rawSource)
            ? extractTextBlocks(rawSource)
            : rawSource != null
              ? JSON.stringify(rawSource)
              : '';
        const errText = formatErrorInfo(ev.data?.error);
        if (errText && !raw.includes(errText)) {
          raw = raw ? `${raw}\n${errText}` : errText;
        }
        const { content, truncated } = truncateUtf8Bytes(raw, MAX_TOOL_CONTENT_BYTES);
        const isError = ev.data?.isError === true || ev.data?.error != null;
        turnEvents.push({
          kind: 'tool_result',
          callId: subCallId,
          name,
          content,
          isError,
          truncated,
          unknownLink: false,
        });
      }
    }

    if (active.suppressed) {
      st.lastSeq = Math.max(st.lastSeq, endSeq);
      st.activeTurn = null;
      persist(cfg, st);
      return false;
    }

    if (turnEvents.length === 0 && active.userText) {
      turnEvents.push({ kind: 'user', text: active.userText });
    }

    const generation = ensureOrReadGeneration(cfg.root, session.id);
    if (!generation) return false;

    const inputAnchor = `${active.userMsgId ?? fromSeq}:${fromSeq}:${sha256Hex(active.userText).slice(0, 12)}`;
    const turnId = stableTurnId(session.id, st.historyVersion, inputAnchor);
    if (st.emittedTurnIds.has(turnId)) {
      st.lastSeq = Math.max(st.lastSeq, endSeq);
      st.activeTurn = null;
      persist(cfg, st);
      return false;
    }

    const turn = {
      v: TURN_SCHEMA_VERSION,
      host: 'dsh',
      sessionId: session.id,
      project: active.project ?? null,
      historyVersion: st.historyVersion,
      turnId,
      inputAnchor,
      endStatus: mapEndStatus(turnEndEv.data?.reason),
      generation,
      targetFingerprint: cfg.targetFingerprint,
      explicitWrites: active.explicitWrites,
      events: turnEvents,
    };

    const envelope = { turn };
    if (Buffer.byteLength(JSON.stringify(envelope), 'utf8') > MAX_PAYLOAD_BYTES) {
      // Bound tool result sizes further if total envelope exceeds 512 KiB.
      for (const ev of turn.events) {
        if (ev.kind === 'tool_result' && ev.content.length > 1024) {
          const shrunk = truncateUtf8Bytes(ev.content, 1024);
          ev.content = shrunk.content;
          ev.truncated = true;
        }
      }
    }

    const spawned = spawnExtractor(envelope, cfg.apiKeyEnv);
    if (spawned) {
      st.emittedTurnIds.add(turnId);
      if (st.emittedTurnIds.size > 128) {
        const first = st.emittedTurnIds.values().next().value;
        st.emittedTurnIds.delete(first);
      }
      st.lastSeq = Math.max(st.lastSeq, endSeq);
      st.activeTurn = null;
      persist(cfg, st);
      return true;
    }
    return false;
  };

  return {
    bindTurnStart(session, { turn, project, userMsgId, userText, suppressed }) {
      const cfg = preflightConfig();
      if (!cfg || !session?.id) return;
      const st = ensureSessionState(session, cfg);
      if (st.pausedReason) return;

      // Flush any previous turn that already received turn/end before binding the new one.
      if (st.activeTurn) {
        finalizeTurn(session);
      }

      const events = getAllEvents(session);
      let startSeq = st.lastSeq + 1;
      if (userMsgId) {
        const idx = [...events].reverse().find((ev) => ev?.type === 'user/message' && ev.data?.id === userMsgId);
        if (idx && typeof idx.seq === 'number') {
          startSeq = idx.seq;
        }
      }

      st.project = project ?? null;
      st.activeTurn = {
        turn: turn ?? null,
        project: project ?? null,
        userMsgId: userMsgId ?? null,
        userText: String(userText ?? ''),
        suppressed: suppressed === true,
        startSeq,
        explicitWrites: [],
      };
    },

    noteExplicitWrite(session, result) {
      const st = sessions.get(session);
      if (!st?.activeTurn || !result || typeof result !== 'object') return;
      const { scope, id, revision } = result;
      if ((scope !== 'project' && scope !== 'global') || typeof id !== 'string' || typeof revision !== 'string') {
        return;
      }
      if (!st.activeTurn.explicitWrites.some((w) => w.scope === scope && w.id === id && w.revision === revision)) {
        st.activeTurn.explicitWrites.push({ scope, id, revision });
      }
    },

    onSessionEvent(session, event) {
      if (!session?.id || !event?.type) return;
      if (event.type === 'workspace-root/change') {
        const cfg = preflightConfig();
        if (!cfg) return;
        const st = ensureSessionState(session, cfg);
        if (st.activeTurn) {
          finalizeTurn(session);
          st.activeTurn = null;
        }
        st.project = typeof event.data?.cwd === 'string' && event.data.cwd.trim() ? event.data.cwd : null;
        if (typeof event.seq === 'number') st.lastSeq = Math.max(st.lastSeq, event.seq);
        persist(cfg, st);
        return;
      }
      if (String(event.type).startsWith('compaction/')) {
        const cfg = preflightConfig();
        if (!cfg) return;
        const st = ensureSessionState(session, cfg);
        st.pausedReason = 'compaction_detected';
        st.activeTurn = null;
        persist(cfg, st);
        return;
      }
      if (event.type === 'turn/end') {
        finalizeTurn(session, event);
      }
    },

    onTurnStopping(session) {
      finalizeTurn(session);
    },

    discardTurn(session) {
      const st = sessions.get(session);
      if (st) st.activeTurn = null;
    },
  };
}
