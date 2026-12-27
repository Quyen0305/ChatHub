import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { appendFileSync } from 'node:fs';
import { isIP } from 'node:net';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

function appendCallDiag(entry) {
  if (process.env.CHATHUB_DISABLE_DIAG === '1' || process.execArgv.some((a) => a.includes('--test'))) {
    return;
  }
  try {
    const dir = (process.env.CHATHUB_DATA || '').trim() ||
      (process.env.LOCALAPPDATA ? join(process.env.LOCALAPPDATA, 'ChatHub') : '');
    if (!dir) return;
    appendFileSync(
      join(dir, 'zcall-diag.log'),
      `${JSON.stringify({ ts: new Date().toISOString(), src: 'sig', ...entry })}\n`,
      'utf8'
    );
  } catch {
    // Best-effort diagnostics only.
  }
}

const DEFAULT_AUDIO_CODEC = Object.freeze({
  name: 'opus/48000/2',
  payload: 113,
  frmPtime: 20,
  dynamicFptime: 0,
});
const FALLBACK_AUDIO_CODEC = Object.freeze({
  name: 'opus/16000/1',
  payload: 112,
  frmPtime: 20,
  dynamicFptime: 0,
});
export const DEFAULT_AUDIO_CODEC_JSON = JSON.stringify([DEFAULT_AUDIO_CODEC, FALLBACK_AUDIO_CODEC]);
export const DEFAULT_VIDEO_CODEC = Object.freeze({
  name: 'h264',
  payload: 97,
});

const MAX_WS_FRAME_BYTES = 8 * 1024 * 1024;
const MAX_ENGINE_LINE_BYTES = 256 * 1024;
const STALE_VOIP_EVENT_MS = 60_000;
const MAX_RELAYS = 16;

const AUDIO_CODEC_PRIORITY = [
  { match: /^opus\/48000/i, name: 'opus/48000/2', payload: 113, frmPtime: 20, dynamicFptime: 0 },
  { match: /^opus\/16000/i, name: 'opus/16000/1', payload: 112, frmPtime: 20, dynamicFptime: 0 },
  { match: /^pcmu\b/i, name: 'PCMU/8000/1', payload: 0, frmPtime: 20, dynamicFptime: 0 },
  { match: /^pcma\b/i, name: 'PCMA/8000/1', payload: 8, frmPtime: 20, dynamicFptime: 0 },
];

export function resolveEngineBinPath(env = process.env, moduleUrl = import.meta.url) {
  const fromEnv = typeof env?.CHATHUB_ZCALL_BIN === 'string' ? env.CHATHUB_ZCALL_BIN.trim() : '';
  if (fromEnv) return fromEnv;
  const here = dirname(fileURLToPath(moduleUrl));
  return resolve(here, '..', '..', 'bin', 'chathub-zcall.exe');
}

export function parseHostPort(raw) {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 128) return null;
  let ip = '';
  let portStr = '';
  if (trimmed.startsWith('[')) {
    const endBracket = trimmed.indexOf(']');
    if (endBracket < 2 || trimmed[endBracket + 1] !== ':') return null;
    ip = trimmed.slice(1, endBracket);
    portStr = trimmed.slice(endBracket + 2);
  } else {
    const colon = trimmed.lastIndexOf(':');
    if (colon <= 0) return null;
    ip = trimmed.slice(0, colon);
    portStr = trimmed.slice(colon + 1);
  }
  if (!isIP(ip) || !/^\d{1,5}$/.test(portStr)) return null;
  const port = Number(portStr);
  if (!Number.isSafeInteger(port) || port < 1 || port > 65535) return null;
  const formatted = ip.includes(':') ? `[${ip}]:${port}` : `${ip}:${port}`;
  return { ip, port, address: formatted };
}

function parseJsonMaybe(value) {
  if (typeof value !== 'string') return value;
  const trimmed = value.trim();
  if (!trimmed || (!trimmed.startsWith('{') && !trimmed.startsWith('['))) return value;
  try {
    return JSON.parse(trimmed);
  } catch {
    return null;
  }
}

export function parseServers(serversInput, fallbackRtp = '', fallbackRtcp = '') {
  const parsed = parseJsonMaybe(serversInput);
  const rawList = [];
  if (Array.isArray(parsed)) {
    rawList.push(...parsed);
  } else if (parsed && typeof parsed === 'object') {
    if (Array.isArray(parsed.servers)) rawList.push(...parsed.servers);
    else if (Array.isArray(parsed.udp)) rawList.push(...parsed.udp);
    else if (parsed.rtp || parsed.rtpaddr) rawList.push(parsed);
  }

  const results = [];
  const seen = new Set();
  const pushRelay = (rtpRaw, rtcpRaw) => {
    if (results.length >= MAX_RELAYS) return;
    const rtp = parseHostPort(rtpRaw);
    if (!rtp) return;
    const key = `${rtp.ip}:${rtp.port}`;
    if (seen.has(key)) return;
    seen.add(key);
    const rtcp = parseHostPort(rtcpRaw);
    results.push({
      ip: rtp.ip,
      port: rtp.port,
      rtp: rtp.address,
      rtcp: rtcp ? rtcp.address : rtp.address,
    });
  };

  // Prefer explicit caller-pinned relay (incoming params.rtpIP) when supplied.
  if (fallbackRtp) pushRelay(fallbackRtp, fallbackRtcp);

  for (const item of rawList) {
    if (!item || typeof item !== 'object') continue;
    if (item.tpType === 1) continue; // Phase 1 uses UDP relay only.
    let rtpRaw = typeof item.rtp === 'string' ? item.rtp : typeof item.rtpaddr === 'string' ? item.rtpaddr : '';
    const rtcpRaw = typeof item.rtcp === 'string' ? item.rtcp : typeof item.rtcpaddr === 'string' ? item.rtcpaddr : '';
    if (!rtpRaw && typeof item.ip === 'string' && Number.isSafeInteger(Number(item.port))) {
      rtpRaw = item.ip.includes(':') ? `[${item.ip}]:${item.port}` : `${item.ip}:${item.port}`;
    }
    pushRelay(rtpRaw, rtcpRaw);
  }
  return results;
}

export function negotiateAudioCodec(rawCodec) {
  const parsed = parseJsonMaybe(rawCodec);
  const items = Array.isArray(parsed) ? parsed : [];
  for (const pref of AUDIO_CODEC_PRIORITY) {
    const found = items.find((c) => c && typeof c === 'object' && typeof c.name === 'string' && pref.match.test(c.name.trim()));
    if (found) {
      const payload = Number.isSafeInteger(Number(found.payload)) ? Number(found.payload) : pref.payload;
      const frmPtime = Number.isSafeInteger(Number(found.frmPtime)) && Number(found.frmPtime) > 0 ? Number(found.frmPtime) : pref.frmPtime;
      const dynamicFptime = Number.isSafeInteger(Number(found.dynamicFptime)) ? Number(found.dynamicFptime) : pref.dynamicFptime;
      const entry = { name: found.name.trim(), payload, frmPtime, dynamicFptime };
      return { ...entry, json: JSON.stringify([entry]) };
    }
  }
  return { ...DEFAULT_AUDIO_CODEC, json: DEFAULT_AUDIO_CODEC_JSON };
}

function parseOptionalSrtpMode(raw) {
  if (raw === undefined || raw === null || raw === '' || typeof raw === 'boolean') return null;
  if (typeof raw === 'string' && !/^\s*[0-3]\s*$/.test(raw)) return null;
  const n = Number(raw);
  return Number.isInteger(n) && n >= 0 && n <= 3 ? n : null;
}

export function parseZrtcConfig(rawConfig) {
  const cfg = parseJsonMaybe(rawConfig);
  const obj = cfg && typeof cfg === 'object' && !Array.isArray(cfg) ? cfg : {};
  const rawMode = obj.srtpMode;
  let srtpMode;
  if (rawMode === undefined || rawMode === null || rawMode === '') {
    srtpMode = typeof obj.srtpKey === 'string' && obj.srtpKey.length > 0 ? 2 : 0;
  } else if (typeof rawMode === 'boolean') {
    throw Object.assign(new Error('Unsupported SRTP mode'), { code: 'INVALID_SRTP_MODE' });
  } else {
    const n = Number(rawMode);
    if (!Number.isInteger(n) || n < 0 || n > 3) {
      throw Object.assign(new Error('Unsupported SRTP mode'), { code: 'INVALID_SRTP_MODE' });
    }
    srtpMode = n;
  }
  const srtcp = obj.srtcp === true || obj.srtcp === 1 || obj.srtcp === '1';
  let srtpKeyBase64 = null;
  if (srtpMode > 0) {
    if (typeof obj.srtpKey !== 'string') {
      throw Object.assign(new Error('Missing SRTP key'), { code: 'INVALID_SRTP_KEY' });
    }
    const rawKey = Buffer.from(obj.srtpKey, 'utf8');
    if (rawKey.length !== 30) {
      throw Object.assign(new Error('Invalid SRTP key length'), { code: 'INVALID_SRTP_KEY' });
    }
    srtpKeyBase64 = rawKey.toString('base64');
  }
  return { srtpMode, srtcp, srtpKeyBase64 };
}

export function negotiateVideoCodec(rawCodec) {
  const parsed = parseJsonMaybe(rawCodec);
  const items = Array.isArray(parsed)
    ? parsed
    : Array.isArray(parsed?.codec)
      ? parsed.codec
      : [];
  const found = items.find((c) => c && typeof c === 'object' && typeof c.name === 'string' && /^h264$/i.test(c.name.trim()));
  if (found) {
    const payload = Number.isSafeInteger(Number(found.payload)) && Number(found.payload) >= 96 && Number(found.payload) <= 127
      ? Number(found.payload)
      : DEFAULT_VIDEO_CODEC.payload;
    return { name: 'h264', payload };
  }
  return { ...DEFAULT_VIDEO_CODEC };
}

export function buildExtendData({ srtpMode = 2, srtcp = false, video = false, videoPayload = 97 } = {}) {
  const mode = Number.isInteger(srtpMode) && srtpMode >= 0 && srtpMode <= 3 ? srtpMode : 2;
  const pt = Number.isSafeInteger(videoPayload) && videoPayload >= 96 && videoPayload <= 127 ? videoPayload : 97;
  // Verified against ZaloCall.exe (0xced14c..0xced60a & 0xce0045 / 0xcedf49):
  // audio-only omits `video` and sets callType=0; video adds `video: { codec: [{ name: "h264", payload: 97 }] }` and callType=1.
  const payload = {
    callType: video ? 1 : 0,
    newZrtc: 1,
    platform: 2,
    packetMode: 2,
    // Video uses classic REMB congestion control (gccMode=0) paired with our 500ms compound
    // RTCP SR+RR+SDES+REMB (2.5 Mbps) feedback so mobile encoders ramp up to HD instead of
    // throttling while waiting for transport-cc feedback.
    gccMode: video ? 0 : 1,
    srtpMode: mode,
    sP2P: 0,
    srtcp: srtcp ? 1 : 0,
    gccAudio: 0,
    gccSVLR: 0,
    tpType: 0,
    spTcp: 0,
    gccEarlyCall: 0,
    supportCallBusy: 1,
    supportHevcDecode: 0,
  };
  if (video) {
    payload.video = { codec: [{ name: 'h264', payload: pt }] };
  }
  return JSON.stringify(payload);
}

function toCallIdParam(value) {
  if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) return value;
  const s = String(value ?? '').trim();
  if (/^\d{1,15}$/.test(s)) {
    const n = Number(s);
    if (Number.isSafeInteger(n)) return n;
  }
  return s;
}

function toU32(value) {
  if (typeof value === 'number' && Number.isFinite(value) && value >= 0) return value >>> 0;
  if (typeof value === 'string' && /^\d{1,10}$/.test(value.trim())) {
    const n = Number(value.trim());
    if (Number.isFinite(n) && n >= 0 && n <= 0xffffffff) return n >>> 0;
  }
  return 0;
}

function resolveVoiceCallDomain(api, ctx) {
  const candidates = [
    api?.zpwServiceMap?.voice_call?.[0],
    ctx?.zpwServiceMap?.voice_call?.[0],
    ctx?.loginInfo?.zpw_service_map_v3?.voice_call?.[0],
  ];
  for (const raw of candidates) {
    if (typeof raw !== 'string' || !raw.trim()) continue;
    try {
      const parsed = new URL(raw.trim());
      if (parsed.protocol === 'https:') return parsed.origin + parsed.pathname.replace(/\/+$/, '');
    } catch {
      // Try next candidate.
    }
  }
  throw Object.assign(new Error('Voice call domain unavailable'), { code: 'VOICE_DOMAIN_UNAVAILABLE' });
}

function sanitizeDisplayText(raw, fallback = '', maxLen = 120) {
  if (typeof raw !== 'string') return fallback;
  const clean = raw.replace(/[\r\n\t]+/g, ' ').trim();
  if (!clean) return fallback;
  return clean.slice(0, maxLen);
}

function sanitizeAvatarUrl(raw) {
  if (typeof raw !== 'string') return '';
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 2048) return '';
  try {
    const u = new URL(trimmed);
    if (u.protocol === 'https:' || u.protocol === 'http:') return u.toString();
  } catch {
    return '';
  }
  return '';
}

export function sanitizeLocalVideoUrl(raw) {
  if (typeof raw !== 'string') return '';
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 512 || /[\s"'<>\\]/.test(trimmed)) return '';
  try {
    const u = new URL(trimmed);
    if (u.protocol === 'http:' && u.hostname === '127.0.0.1' && u.port) {
      return u.toString();
    }
  } catch {
    return '';
  }
  return '';
}

function publicCallState(internalState) {
  switch (internalState) {
    case 'requesting':
    case 'connecting':
    case 'calling':
    case 'answering':
      return 'connecting';
    case 'ringing':
    case 'incoming_ringing':
      return 'ringing';
    case 'open':
      return 'open';
    default:
      return 'ended';
  }
}

function defaultSpawnEngine(binPath) {
  return spawn(binPath, [], {
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  });
}

function createEngineBridge(child, { onEvent, onUnexpectedExit, stopTimeoutMs = 400 } = {}) {
  let stdoutBuf = '';
  let exited = false;
  let stopping = false;
  let readyReceived = false;
  let exitWaiters = [];
  const pending = new Map();

  function settlePending(err) {
    for (const entry of pending.values()) {
      clearTimeout(entry.timer);
      entry.reject(err);
    }
    pending.clear();
  }

  function finishExit(code, signal) {
    if (exited) return;
    exited = true;
    settlePending(Object.assign(new Error('Voice engine exited'), { code: 'ENGINE_EXITED' }));
    const waiters = exitWaiters;
    exitWaiters = [];
    for (const done of waiters) done();
    if (!stopping && readyReceived) {
      onUnexpectedExit?.({ code, signal });
    }
  }

  child.stderr?.resume?.();
  child.stdin?.on?.('error', () => {});
  child.stdout?.on?.('error', () => {});

  child.stdout?.on?.('data', (chunk) => {
    stdoutBuf += typeof chunk === 'string' ? chunk : chunk.toString('utf8');
    if (stdoutBuf.length > MAX_ENGINE_LINE_BYTES * 2) {
      stdoutBuf = '';
      return;
    }
    let idx;
    while ((idx = stdoutBuf.indexOf('\n')) >= 0) {
      const line = stdoutBuf.slice(0, idx).trim();
      stdoutBuf = stdoutBuf.slice(idx + 1);
      if (!line || Buffer.byteLength(line) > MAX_ENGINE_LINE_BYTES) continue;
      let msg;
      try {
        msg = JSON.parse(line);
      } catch {
        continue;
      }
      if (!msg || typeof msg !== 'object' || typeof msg.event !== 'string') continue;

      if (msg.event === 'ready') {
        readyReceived = true;
        const readyEntry = pending.get('__ready__');
        if (readyEntry) {
          clearTimeout(readyEntry.timer);
          pending.delete('__ready__');
          readyEntry.resolve(msg);
        }
      } else if (typeof msg.req_id === 'string' && pending.has(msg.req_id)) {
        const entry = pending.get(msg.req_id);
        if (msg.event === entry.expectEvent) {
          clearTimeout(entry.timer);
          pending.delete(msg.req_id);
          entry.resolve(msg);
        } else if (msg.event === 'error') {
          clearTimeout(entry.timer);
          pending.delete(msg.req_id);
          entry.reject(Object.assign(new Error('Engine command failed'), { code: String(msg.code || 'ENGINE_ERROR') }));
        }
      } else if (msg.event === 'zrtp_ready' && pending.has('__zrtp_ready__')) {
        const entry = pending.get('__zrtp_ready__');
        clearTimeout(entry.timer);
        pending.delete('__zrtp_ready__');
        entry.resolve(msg);
      } else if (msg.event === 'relays_probed' && pending.has('__relays_probed__')) {
        const entry = pending.get('__relays_probed__');
        clearTimeout(entry.timer);
        pending.delete('__relays_probed__');
        entry.resolve(msg);
      }

      onEvent?.(msg);
    }
  });

  child.on('error', () => finishExit(-1, null));
  child.on('exit', (code, signal) => finishExit(code, signal));
  child.on('close', (code, signal) => finishExit(code, signal));

  function send(payload) {
    if (exited || !child.stdin || child.stdin.destroyed || !child.stdin.writable) {
      throw Object.assign(new Error('Voice engine stdin closed'), { code: 'ENGINE_STDIN_CLOSED' });
    }
    child.stdin.write(JSON.stringify(payload) + '\n');
  }

  function waitFor(key, expectEvent, timeoutMs) {
    if (exited) return Promise.reject(Object.assign(new Error('Voice engine exited'), { code: 'ENGINE_EXITED' }));
    return new Promise((resolvePromise, rejectPromise) => {
      const timer = setTimeout(() => {
        pending.delete(key);
        rejectPromise(Object.assign(new Error('Voice engine timeout'), { code: 'ENGINE_TIMEOUT' }));
      }, Math.max(10, timeoutMs));
      timer.unref?.();
      pending.set(key, { expectEvent, resolve: resolvePromise, reject: rejectPromise, timer });
    });
  }

  function request(payload, expectEvent, timeoutMs) {
    const req_id = payload.req_id || randomUUID();
    const waitPromise = waitFor(req_id, expectEvent, timeoutMs);
    try {
      send({ ...payload, req_id });
    } catch (err) {
      const entry = pending.get(req_id);
      if (entry) {
        clearTimeout(entry.timer);
        pending.delete(req_id);
      }
      return Promise.reject(err);
    }
    return waitPromise;
  }

  async function stop({ callId = '', reason = 'hangup' } = {}) {
    stopping = true;
    settlePending(Object.assign(new Error('Voice engine stopping'), { code: 'ENGINE_STOPPING' }));
    if (exited) return;
    const waitExit = () =>
      exited
        ? Promise.resolve()
        : new Promise((res) => {
            const timer = setTimeout(res, Math.max(20, stopTimeoutMs));
            timer.unref?.();
            exitWaiters.push(() => {
              clearTimeout(timer);
              res();
            });
          });

    try {
      if (callId) {
        send({ cmd: 'end_session', req_id: randomUUID(), call_id: callId, reason });
      }
    } catch {}
    try {
      send({ cmd: 'shutdown', req_id: randomUUID() });
    } catch {}
    try {
      child.stdin?.end?.();
    } catch {}

    await waitExit();
    if (!exited) {
      try {
        child.kill();
      } catch {}
      await waitExit();
    }
  }

  return {
    waitReady: (timeoutMs = 5_000) => waitFor('__ready__', 'ready', timeoutMs),
    send,
    request,
    stop,
    isAlive: () => !exited,
  };
}

export function attachCallSignaling(
  api,
  emit,
  {
    decodeEventData,
    names = new Map(),
    avatars = new Map(),
    ensureUserProfile,
    engineBinPath = resolveEngineBinPath(),
    spawnEngine = defaultSpawnEngine,
    now = () => Date.now(),
    ringTimeoutMs = 60_000,
    readyTimeoutMs = 5_000,
    probeTimeoutMs = 1_500,
    zrtpTimeoutMs = 8_000,
    stopTimeoutMs = 400,
  } = {}
) {
  const listener = api.listener;
  let closed = false;
  let socket = null;
  let wsChain = Promise.resolve();
  let callGeneration = 0;
  let activeCall = null;

  api.custom('chatHubVoiceCall', async ({ ctx, utils, props }) => {
    const domain = resolveVoiceCallDomain(api, ctx);
    const body = { ...props.body };
    if (props.includeImei !== false) body.imei = ctx.imei;
    const params = utils.encodeAES(JSON.stringify(body));
    if (!params) throw Object.assign(new Error('Voice call encryption failed'), { code: 'ENCRYPT_FAILED' });
    const url = utils.makeURL(domain + props.path, { params });
    return utils.resolve(await utils.request(url, { method: 'GET' }));
  });

  function callApi(path, body, { includeImei = true } = {}) {
    return api.chatHubVoiceCall({ path, body, includeImei });
  }

  function safeEmit(event) {
    if (closed) return;
    emit(event);
  }

  function emitCallStatus({
    callId = '',
    threadId = '',
    ok = true,
    state,
    muted,
    cameraEnabled,
    screenSharing,
    remoteVideoUrl,
    localVideoUrl,
    screenVideoUrl,
    detail = '',
    message = '',
  }) {
    const payload = {
      event: 'call_status',
      call_id: String(callId || ''),
      thread_id: String(threadId || ''),
      ok: Boolean(ok),
      detail: sanitizeDisplayText(detail, '', 240),
      message: sanitizeDisplayText(message, '', 240),
    };
    if (typeof state === 'string' && state) payload.state = state;
    if (typeof muted === 'boolean') payload.muted = muted;
    if (typeof cameraEnabled === 'boolean') payload.camera_enabled = cameraEnabled;
    if (typeof screenSharing === 'boolean') payload.screen_sharing = screenSharing;
    if (typeof remoteVideoUrl === 'string') payload.remote_video_url = sanitizeLocalVideoUrl(remoteVideoUrl);
    if (typeof localVideoUrl === 'string') payload.local_video_url = sanitizeLocalVideoUrl(localVideoUrl);
    if (typeof screenVideoUrl === 'string') payload.screen_video_url = sanitizeLocalVideoUrl(screenVideoUrl);
    safeEmit(payload);
  }

  function emitCallEnded({ callId = '', threadId = '', reason = 'ended', detail = '', message = '' }) {
    safeEmit({
      event: 'call_ended',
      call_id: String(callId || ''),
      thread_id: String(threadId || ''),
      reason: sanitizeDisplayText(reason, 'ended', 64),
      detail: sanitizeDisplayText(detail, '', 240),
      message: sanitizeDisplayText(message, '', 240),
    });
  }

  function isCurrent(gen) {
    return !closed && activeCall !== null && activeCall.gen === gen;
  }

  function clearCallTimer(call) {
    if (call?.ringTimer) {
      clearTimeout(call.ringTimer);
      call.ringTimer = null;
    }
  }

  async function releaseCall(call, { stopReason = 'hangup' } = {}) {
    if (!call) return;
    clearCallTimer(call);
    if (activeCall === call) activeCall = null;
    const engine = call.engine;
    call.engine = null;
    if (engine) {
      await engine.stop({ callId: call.callId, reason: stopReason }).catch(() => {});
    }
  }

  function armRingTimer(call, onTimeout) {
    clearCallTimer(call);
    const gen = call.gen;
    call.ringTimer = setTimeout(() => {
      if (!isCurrent(gen)) return;
      void onTimeout().catch(() => {});
    }, Math.max(10, ringTimeoutMs));
    call.ringTimer.unref?.();
  }

  async function sendLogEndCallBestEffort(call, status = 0) {
    if (!call?.callId || !call?.peerId) return;
    const duration = call.connectedAt > 0 ? Math.max(0, Math.floor((now() - call.connectedAt) / 1000)) : 0;
    try {
      await callApi('/api/voicecall/logendcall', {
        call_id: toCallIdParam(call.callId),
        partner_id: call.peerId,
        status,
        logdata: '{}',
        duration,
        role: call.direction === 'outbound' ? 1 : 0,
      });
    } catch {
      // Best-effort call log reporting; never fail teardown.
    }
  }

  async function handleEngineUnexpectedExit(call) {
    if (!isCurrent(call.gen)) return;
    const wasAnswered = call.state === 'open' || call.state === 'answering';
    await releaseCall(call, { stopReason: 'engine_crashed' });
    if (call.callId && call.peerId) {
      if (wasAnswered) {
        await callApi('/api/voicecall/endcall', { uidTo: call.peerId, callId: toCallIdParam(call.callId), status: 3 }).catch(() => {});
        await sendLogEndCallBestEffort(call, 1);
      } else if (call.direction === 'outbound') {
        await callApi('/api/voicecall/cancel', { callerId: call.peerId, callId: toCallIdParam(call.callId), callType: 1, status: 0 }).catch(() => {});
      } else {
        await callApi(
          '/api/voicecall/answer',
          {
            callerId: call.peerId,
            callId: toCallIdParam(call.callId),
            status: 3,
            codec: '',
            rtcpAddress: '',
            rtpAddress: '',
            session_id: call.sessId || '',
          },
          { includeImei: false }
        ).catch(() => {});
      }
    }
    const msg = 'Bộ xử lý âm thanh cuộc gọi Zalo đã dừng đột ngột.';
    emitCallStatus({
      callId: call.callId,
      threadId: call.threadId,
      ok: false,
      state: 'failed',
      muted: call.muted,
      detail: msg,
      message: msg,
    });
    emitCallEnded({
      callId: call.callId,
      threadId: call.threadId,
      reason: 'engine_crashed',
      detail: msg,
      message: msg,
    });
  }

  function handleEngineEvent(call, ev) {
    if (!isCurrent(call.gen)) return;
    if (ev.event === 'error') {
      if (ev.code === 'screen_capture_failed' && call.screenSharing) {
        void setCallScreenShare({call_id:call.callId, enabled:false});
        emitCallStatus({callId:call.callId, threadId:call.threadId, state:publicCallState(call.state),
          screenSharing:false, detail:'Đã dừng chia sẻ vì không còn lấy được hình từ nguồn đã chọn.'});
      }
      appendCallDiag({
        ev: 'engine_error',
        callId: call.callId,
        code: String(ev.code || ''),
        message: String(ev.message || '').slice(0, 160),
      });
      return;
    }
    if (ev.event === 'video_stream_ready') {
      const remoteUrl = sanitizeLocalVideoUrl(ev.remote_video_url || '');
      const localUrl = sanitizeLocalVideoUrl(ev.local_video_url || '');
      if (remoteUrl) call.remoteVideoUrl = remoteUrl;
      if (localUrl) call.localVideoUrl = localUrl;
      call.screenVideoUrl = sanitizeLocalVideoUrl(ev.screen_video_url || '');
      if (typeof ev.camera_enabled === 'boolean') call.cameraEnabled = ev.camera_enabled;
      if (typeof ev.screen_sharing === 'boolean') call.screenSharing = ev.screen_sharing;
      emitCallStatus({
        callId: call.callId,
        threadId: call.threadId,
        ok: true,
        state: publicCallState(call.state),
        muted: call.muted,
        cameraEnabled: call.cameraEnabled,
        screenSharing: call.screenSharing,
        remoteVideoUrl: call.remoteVideoUrl,
        localVideoUrl: call.localVideoUrl,
        screenVideoUrl: call.screenVideoUrl,
      });
      return;
    }
    if (ev.event === 'state') {
      if (typeof ev.muted === 'boolean') call.muted = ev.muted;
      if (typeof ev.camera_enabled === 'boolean') call.cameraEnabled = ev.camera_enabled;
      if (typeof ev.screen_sharing === 'boolean') call.screenSharing = ev.screen_sharing;
      if (ev.state === 'open' && call.state !== 'open') {
        call.state = 'open';
        if (!call.connectedAt) call.connectedAt = now();
        clearCallTimer(call);
        emitCallStatus({
          callId: call.callId,
          threadId: call.threadId,
          ok: true,
          state: 'open',
          muted: call.muted,
          cameraEnabled: call.cameraEnabled,
          screenSharing: call.screenSharing,
          remoteVideoUrl: call.remoteVideoUrl,
          localVideoUrl: call.localVideoUrl,
          screenVideoUrl: call.screenVideoUrl,
          detail: call.mode === 'video' ? 'Đã kết nối cuộc gọi video.' : 'Đã kết nối cuộc gọi thoại.',
        });
      } else if (ev.state === 'failed') {
        void handleEngineUnexpectedExit(call);
      } else if (typeof ev.camera_enabled === 'boolean' || typeof ev.screen_sharing === 'boolean') {
        emitCallStatus({
          callId: call.callId,
          threadId: call.threadId,
          ok: true,
          state: publicCallState(call.state),
          muted: call.muted,
          cameraEnabled: call.cameraEnabled,
          screenSharing: call.screenSharing,
          remoteVideoUrl: call.remoteVideoUrl,
          localVideoUrl: call.localVideoUrl,
          screenVideoUrl: call.screenVideoUrl,
          detail: typeof ev.detail === 'string' ? ev.detail : '',
        });
      }
    } else if (ev.event === 'ended' && call.state === 'open') {
      void (async () => {
        if (!isCurrent(call.gen)) return;
        await releaseCall(call, { stopReason: 'engine_ended' });
        emitCallEnded({
          callId: call.callId,
          threadId: call.threadId,
          reason: sanitizeDisplayText(ev.reason, 'ended', 64),
          detail: 'Cuộc gọi đã kết thúc.',
          message: 'Cuộc gọi đã kết thúc.',
        });
      })();
    }
  }

  async function spawnAndReadyEngine(call) {
    const child = spawnEngine(engineBinPath);
    const engine = createEngineBridge(child, {
      stopTimeoutMs,
      onEvent: (ev) => handleEngineEvent(call, ev),
      onUnexpectedExit: () => {
        void handleEngineUnexpectedExit(call);
      },
    });
    call.engine = engine;
    await engine.waitReady(readyTimeoutMs);
    if (!isCurrent(call.gen)) {
      await engine.stop({ reason: 'superseded' });
      throw Object.assign(new Error('Call cancelled'), { code: 'CALL_CANCELLED' });
    }
    return engine;
  }

  async function selectRelay(call, engine, relays) {
    if (!relays.length) {
      throw Object.assign(new Error('No relay servers available'), { code: 'NO_RELAY' });
    }
    if (relays.length === 1) return relays[0];
    try {
      const resp = await engine.request(
        {
          cmd: 'probe_relays',
          servers: relays.map((r) => ({ ip: r.ip, port: r.port })),
          timeout_ms: probeTimeoutMs,
        },
        'relays_probed',
        probeTimeoutMs + 1_000
      );
      if (!isCurrent(call.gen)) {
        throw Object.assign(new Error('Call cancelled'), { code: 'CALL_CANCELLED' });
      }
      const results = Array.isArray(resp?.results) ? resp.results : [];
      const best = results
        .filter((r) => r && r.ok === true && typeof r.ip === 'string' && Number.isSafeInteger(r.port))
        .sort((a, b) => (Number(a.rtt_ms) || 999_999) - (Number(b.rtt_ms) || 999_999))[0];
      if (best) {
        const matched = relays.find((r) => r.ip === best.ip && r.port === best.port);
        if (matched) return matched;
      }
    } catch (err) {
      if (err?.code === 'CALL_CANCELLED') throw err;
      // Fallback to first relay server when probe times out or fails.
    }
    return relays[0];
  }

  async function startCall(command) {
    const threadId = String(command?.thread_id || '').trim();
    const threadType = Number(command?.thread_type ?? 0);
    const mode = String(command?.mode || 'audio').trim().toLowerCase();

    if (closed) return false;
    if (!/^\d{1,40}$/.test(threadId)) {
      emitCallStatus({
        threadId,
        ok: false,
        state: 'failed',
        message: 'Mã người nhận Zalo không hợp lệ để gọi thoại.',
      });
      return false;
    }
    if (threadType !== 0) {
      emitCallStatus({
        threadId,
        ok: false,
        state: 'failed',
        message: 'ChatHub hiện chỉ hỗ trợ gọi thoại Zalo 1-1.',
      });
      return false;
    }
    if (mode !== 'audio' && mode !== 'video') {
      emitCallStatus({
        threadId,
        ok: false,
        state: 'failed',
        message: 'Chế độ cuộc gọi Zalo không hợp lệ.',
      });
      return false;
    }
    const isVideo = mode === 'video';
    if (activeCall) {
      emitCallStatus({
        callId: activeCall.callId,
        threadId,
        ok: false,
        state: 'failed',
        message: 'Đang có một cuộc gọi Zalo khác đang diễn ra.',
      });
      return false;
    }

    const gen = ++callGeneration;
    const call = {
      gen,
      direction: 'outbound',
      mode,
      state: 'requesting',
      threadId,
      peerId: threadId,
      callId: '',
      sessId: '',
      userId: 0,
      partnerId: 0,
      srtpMode: 2,
      srtcp: false,
      srtpKeyBase64: null,
      codec: negotiateAudioCodec(DEFAULT_AUDIO_CODEC_JSON),
      videoCodec: { ...DEFAULT_VIDEO_CODEC },
      selectedRelay: null,
      muted: false,
      cameraEnabled: isVideo,
      screenSharing: false,
      remoteVideoUrl: '',
      localVideoUrl: '',
      screenVideoUrl: '',
      connectedAt: 0,
      engine: null,
      ringTimer: null,
    };
    activeCall = call;

    try {
      // Verified against ZaloCall.exe (0xc00ae0 / 0xbf161d / 0xbda388):
      // client generates a positive 31-bit callId from epoch ms; audio uses typeRequest=1, video uses typeRequest=3.
      const clientCallId = ((now() & 0x7fffffff) >>> 0) || 1;
      const reqResp = await callApi('/api/voicecall/requestcall', {
        calleeId: threadId,
        callId: clientCallId,
        codec: DEFAULT_AUDIO_CODEC_JSON,
        typeRequest: isVideo ? 3 : 1,
      });
      if (!isCurrent(gen)) {
        const orphanId =
          reqResp?.id !== undefined && reqResp?.id !== null && String(reqResp.id) !== '0'
            ? String(reqResp.id)
            : String(clientCallId);
        if (orphanId) {
          await callApi('/api/voicecall/cancel', { callerId: threadId, callId: toCallIdParam(orphanId), callType: isVideo ? 3 : 1, status: 0 }).catch(() => {});
        }
        return false;
      }

      const callId =
        reqResp?.id !== undefined && reqResp?.id !== null && String(reqResp.id) !== '0'
          ? String(reqResp.id)
          : String(clientCallId);
      const sessId = typeof reqResp?.sessId === 'string' ? reqResp.sessId.trim() : '';
      if (!callId || !sessId) {
        throw Object.assign(new Error('Server did not allocate voice call session'), { code: 'ALLOC_FAILED' });
      }

      const zrtc = parseZrtcConfig(reqResp?.zrtc_config);
      const relays = parseServers(reqResp?.servers);
      if (!relays.length) {
        throw Object.assign(new Error('No UDP relay returned'), { code: 'NO_RELAY' });
      }

      call.callId = callId;
      call.sessId = sessId;
      call.userId = toU32(reqResp?.fromId);
      call.partnerId = toU32(reqResp?.toId);
      call.srtpMode = zrtc.srtpMode;
      call.srtcp = zrtc.srtcp;
      call.srtpKeyBase64 = zrtc.srtpKeyBase64;
      call.state = 'connecting';

      emitCallStatus({
        callId,
        threadId,
        ok: true,
        state: 'connecting',
        muted: false,
        detail: 'Đang thiết lập kênh âm thanh Zalo…',
      });

      const engine = await spawnAndReadyEngine(call);
      if (!isCurrent(gen)) return false;

      const selected = await selectRelay(call, engine, relays);
      if (!isCurrent(gen)) return false;
      call.selectedRelay = selected;

      const zrtpResp = await engine.request(
        {
          cmd: 'start_session',
          role: 'caller',
          call_id: callId,
          user_id: call.userId,
          partner_id: call.partnerId,
          ...(call.userId > 0 ? { local_ssrc: call.userId } : {}),
          session: sessId,
          server: { ip: selected.ip, port: selected.port },
          codec: call.codec.name,
          payload_type: call.codec.payload,
          video: isVideo,
          video_codec: call.videoCodec.name,
          video_payload_type: call.videoCodec.payload,
          camera_enabled: call.cameraEnabled,
          screen_share: call.screenSharing,
          srtp_mode: call.srtpMode,
          srtcp: call.srtcp,
          local_srtp_key: call.srtpKeyBase64,
          remote_srtp_key: call.srtpKeyBase64,
          extra: '',
          muted: call.muted,
          start_media: false,
        },
        'zrtp_ready',
        zrtpTimeoutMs
      );
      if (!isCurrent(gen)) return false;
      if (Number(zrtpResp?.res_code ?? 0) !== 0) {
        throw Object.assign(new Error('ZRTP init rejected'), { code: 'ZRTP_REJECTED' });
      }

      const extendData = buildExtendData({
        srtpMode: call.srtpMode,
        srtcp: call.srtcp,
        video: isVideo,
        videoPayload: call.videoCodec.payload,
      });
      await callApi('/api/voicecall/request', {
        calleeId: threadId,
        rtcpAddress: selected.rtcp,
        rtpAddress: selected.rtp,
        codec: DEFAULT_AUDIO_CODEC_JSON,
        session: sessId,
        callId: toCallIdParam(callId),
        extendData,
        subCommand: 3,
      });
      if (!isCurrent(gen)) return false;

      if (call.state !== 'open') {
        if (call.state !== 'ringing') {
          call.state = 'calling';
          emitCallStatus({
            callId,
            threadId,
            ok: true,
            state: 'connecting',
            muted: call.muted,
            cameraEnabled: call.cameraEnabled,
            screenSharing: call.screenSharing,
            remoteVideoUrl: call.remoteVideoUrl,
            localVideoUrl: call.localVideoUrl,
            screenVideoUrl: call.screenVideoUrl,
            detail: 'Đang nối máy đến người nhận…',
          });
        }
        armRingTimer(call, async () => {
          if (!isCurrent(gen) || call.state === 'open') return;
          await releaseCall(call, { stopReason: 'timeout' });
          await callApi('/api/voicecall/cancel', { callerId: call.peerId, callId: toCallIdParam(call.callId), callType: isVideo ? 3 : 1, status: 0 }).catch(() => {});
          await sendLogEndCallBestEffort(call, 2);
          emitCallEnded({
            callId: call.callId,
            threadId: call.threadId,
            reason: 'timeout',
            detail: 'Không có phản hồi từ người nhận.',
            message: 'Không có phản hồi từ người nhận.',
          });
        });
      }
      return true;
    } catch (err) {
      if (!isCurrent(gen)) return false;
      const savedCallId = call.callId;
      await releaseCall(call, { stopReason: 'failed' });
      if (savedCallId) {
        await callApi('/api/voicecall/cancel', { callerId: threadId, callId: toCallIdParam(savedCallId), callType: isVideo ? 3 : 1, status: 0 }).catch(() => {});
      }
      const message = mapSignalingError(err);
      emitCallStatus({
        callId: savedCallId,
        threadId,
        ok: false,
        state: 'failed',
        detail: message,
        message,
      });
      if (savedCallId) {
        emitCallEnded({ callId: savedCallId, threadId, reason: 'failed', detail: message, message });
      }
      return false;
    }
  }

  async function answerCall(command) {
    if (closed) return false;
    const reqCallId = String(command?.call_id || '').trim();
    const call = activeCall;
    if (!call || call.direction !== 'inbound' || call.state !== 'incoming_ringing') {
      emitCallStatus({
        callId: reqCallId,
        threadId: String(command?.thread_id || ''),
        ok: false,
        state: 'failed',
        message: 'Không có cuộc gọi Zalo đến để trả lời.',
      });
      return false;
    }
    if (reqCallId && call.callId && reqCallId !== call.callId) {
      emitCallStatus({
        callId: reqCallId,
        threadId: call.threadId,
        ok: false,
        state: 'failed',
        message: 'Cuộc gọi đến đã thay đổi hoặc đã kết thúc.',
      });
      return false;
    }

    const gen = call.gen;
    clearCallTimer(call);
    call.state = 'answering';
    emitCallStatus({
      callId: call.callId,
      threadId: call.threadId,
      ok: true,
      state: 'connecting',
      muted: call.muted,
      detail: 'Đang kết nối cuộc gọi thoại…',
    });

    try {
      const engine = await spawnAndReadyEngine(call);
      if (!isCurrent(gen)) return false;

      // Callee uses caller's pinned relay (params.rtpIP) when available, else probes servers.
      const selected = call.preferredRelay || (await selectRelay(call, engine, call.relays));
      if (!isCurrent(gen)) return false;
      call.selectedRelay = selected;

      const isVideo = call.mode === 'video';
      const zrtpResp = await engine.request(
        {
          cmd: 'start_session',
          role: 'callee',
          call_id: call.callId,
          user_id: call.userId,
          partner_id: call.partnerId,
          ...(call.userId > 0 ? { local_ssrc: call.userId } : {}),
          session: call.sessId,
          server: { ip: selected.ip, port: selected.port },
          codec: call.codec.name,
          payload_type: call.codec.payload,
          video: isVideo,
          video_codec: call.videoCodec.name,
          video_payload_type: call.videoCodec.payload,
          camera_enabled: call.cameraEnabled,
          screen_share: call.screenSharing,
          srtp_mode: call.srtpMode,
          srtcp: call.srtcp,
          local_srtp_key: call.srtpKeyBase64,
          remote_srtp_key: call.srtpKeyBase64,
          extra: '',
          muted: call.muted,
          start_media: true,
        },
        'zrtp_ready',
        zrtpTimeoutMs
      );
      if (!isCurrent(gen)) return false;
      if (Number(zrtpResp?.res_code ?? 0) !== 0) {
        throw Object.assign(new Error('ZRTP callee init rejected'), { code: 'ZRTP_REJECTED' });
      }

      const extendData = buildExtendData({
        srtpMode: call.srtpMode,
        srtcp: call.srtcp,
        video: isVideo,
        videoPayload: call.videoCodec.payload,
      });
      await callApi(
        '/api/voicecall/answer',
        {
          callerId: call.peerId,
          callId: toCallIdParam(call.callId),
          status: 0,
          codec: call.codec.json,
          rtcpAddress: selected.rtcp,
          rtpAddress: selected.rtp,
          session_id: call.sessId,
          extendData,
          subCommand: 3,
        },
        { includeImei: false }
      );
      if (!isCurrent(gen)) return false;

      if (call.state !== 'open') {
        call.state = 'open';
        if (!call.connectedAt) call.connectedAt = now();
        if (isVideo && call.callId && call.peerId) {
          // Verified against ZaloCall.exe (0x7e57e0 UiMuteEvent / 0x7e58e0 UiOnOffCameraEvent):
          // isOnCam: 1=ON, 0=OFF, -1=unchanged; isOnMic: 1=MUTED, 0=UNMUTED, -1=unchanged.
          void callApi(
            '/api/voicecall/conf',
            {
              calleeId: call.peerId,
              callId: toCallIdParam(call.callId),
              isOnCam: call.cameraEnabled || call.screenSharing ? 1 : 0,
              isOnMic: call.muted ? 1 : 0,
              data: '',
            },
            { includeImei: false }
          ).catch(() => {});
        }
        emitCallStatus({
          callId: call.callId,
          threadId: call.threadId,
          ok: true,
          state: 'open',
          muted: call.muted,
          cameraEnabled: call.cameraEnabled,
          screenSharing: call.screenSharing,
          remoteVideoUrl: call.remoteVideoUrl,
          localVideoUrl: call.localVideoUrl,
          screenVideoUrl: call.screenVideoUrl,
          detail: isVideo ? 'Đã kết nối cuộc gọi video.' : 'Đã kết nối cuộc gọi thoại.',
        });
      }
      return true;
    } catch (err) {
      if (!isCurrent(gen)) return false;
      await releaseCall(call, { stopReason: 'answer_failed' });
      await callApi(
        '/api/voicecall/answer',
        {
          callerId: call.peerId,
          callId: toCallIdParam(call.callId),
          status: 3,
          codec: '',
          rtcpAddress: '',
          rtpAddress: '',
          session_id: call.sessId || '',
        },
        { includeImei: false }
      ).catch(() => {});
      const message = mapSignalingError(err);
      emitCallStatus({
        callId: call.callId,
        threadId: call.threadId,
        ok: false,
        state: 'failed',
        detail: message,
        message,
      });
      emitCallEnded({
        callId: call.callId,
        threadId: call.threadId,
        reason: 'failed',
        detail: message,
        message,
      });
      return false;
    }
  }

  async function rejectCall(command) {
    if (closed) return false;
    const reqCallId = String(command?.call_id || '').trim();
    const call = activeCall;
    if (!call || call.direction !== 'inbound' || call.state !== 'incoming_ringing') {
      return false;
    }
    if (reqCallId && call.callId && reqCallId !== call.callId) return false;

    await releaseCall(call, { stopReason: 'rejected' });
    await callApi(
      '/api/voicecall/answer',
      {
        callerId: call.peerId,
        callId: toCallIdParam(call.callId),
        status: 3,
        codec: '',
        rtcpAddress: '',
        rtpAddress: '',
        session_id: call.sessId || '',
      },
      { includeImei: false }
    ).catch(() => {});

    emitCallEnded({
      callId: call.callId,
      threadId: call.threadId,
      reason: 'rejected',
      detail: 'Đã từ chối cuộc gọi.',
      message: '',
    });
    return true;
  }

  async function endCall(command) {
    if (closed) return false;
    const reqCallId = String(command?.call_id || '').trim();
    const call = activeCall;
    if (!call) return false;
    if (reqCallId && call.callId && reqCallId !== call.callId && !reqCallId.startsWith('inapp-')) {
      return false;
    }

    const prevState = call.state;
    await releaseCall(call, { stopReason: 'hangup' });

    if (call.callId && call.peerId) {
      if (prevState === 'incoming_ringing') {
        await callApi(
          '/api/voicecall/answer',
          {
            callerId: call.peerId,
            callId: toCallIdParam(call.callId),
            status: 3,
            codec: '',
            rtcpAddress: '',
            rtpAddress: '',
            session_id: call.sessId || '',
          },
          { includeImei: false }
        ).catch(() => {});
      } else if (call.direction === 'outbound' && ['requesting', 'connecting', 'calling', 'ringing'].includes(prevState)) {
        await callApi('/api/voicecall/cancel', { callerId: call.peerId, callId: toCallIdParam(call.callId), callType: call.mode === 'video' ? 3 : 1, status: 0 }).catch(() => {});
      } else {
        await callApi('/api/voicecall/endcall', { uidTo: call.peerId, callId: toCallIdParam(call.callId), status: 3 }).catch(() => {});
        await sendLogEndCallBestEffort(call, 0);
      }
    }

    emitCallEnded({
      callId: call.callId,
      threadId: call.threadId,
      reason: 'local_ended',
      detail: 'Đã kết thúc cuộc gọi.',
      message: '',
    });
    return true;
  }

  async function setCallMute(command) {
    if (closed) return false;
    const reqCallId = String(command?.call_id || '').trim();
    const call = activeCall;
    if (!call) return false;
    if (reqCallId && call.callId && reqCallId !== call.callId && !reqCallId.startsWith('inapp-')) {
      return false;
    }

    call.muted = Boolean(command?.muted);
    if (call.engine?.isAlive()) {
      try {
        call.engine.send({ cmd: 'set_mute', req_id: randomUUID(), muted: call.muted });
      } catch {
        // Ignore transient write error if engine is exiting.
      }
    }
    if (call.state === 'open' && call.callId && call.peerId) {
      // Verified against ZaloCall.exe (0x7e57e0 UiMuteEvent): isOnMic=1 means MUTED, 0=UNMUTED, isOnCam=-1 unchanged.
      void callApi(
        '/api/voicecall/conf',
        {
          calleeId: call.peerId,
          callId: toCallIdParam(call.callId),
          isOnCam: -1,
          isOnMic: call.muted ? 1 : 0,
          data: '',
        },
        { includeImei: false }
      ).catch(() => {});
    }

    emitCallStatus({
      callId: call.callId,
      threadId: call.threadId,
      ok: true,
      state: publicCallState(call.state),
      muted: call.muted,
      cameraEnabled: call.cameraEnabled,
      screenSharing: call.screenSharing,
      remoteVideoUrl: call.remoteVideoUrl,
      localVideoUrl: call.localVideoUrl,
      screenVideoUrl: call.screenVideoUrl,
      detail: call.muted ? 'Đã tắt micro.' : 'Đã bật micro.',
    });
    return true;
  }

  async function setCallCamera(command) {
    if (closed) return false;
    const reqCallId = String(command?.call_id || '').trim();
    const call = activeCall;
    if (!call) return false;
    if (reqCallId && call.callId && reqCallId !== call.callId && !reqCallId.startsWith('inapp-')) {
      return false;
    }

    call.cameraEnabled = Boolean(command?.enabled);
    if (call.cameraEnabled) call.mode = 'video';
    if (call.engine?.isAlive()) {
      try {
        call.engine.send({ cmd: 'set_camera', req_id: randomUUID(), enabled: call.cameraEnabled });
      } catch {}
    }
    if (call.callId && call.peerId) {
      // Verified against ZaloCall.exe (0x7e58e0 UiOnOffCameraEvent): isOnCam=1 ON / 0 OFF, isOnMic=-1 unchanged.
      void callApi(
        '/api/voicecall/conf',
        {
          calleeId: call.peerId,
          callId: toCallIdParam(call.callId),
          isOnCam: call.cameraEnabled || call.screenSharing ? 1 : 0,
          isOnMic: -1,
          data: '',
        },
        { includeImei: false }
      ).catch(() => {});
    }
    emitCallStatus({
      callId: call.callId,
      threadId: call.threadId,
      ok: true,
      state: publicCallState(call.state),
      muted: call.muted,
      cameraEnabled: call.cameraEnabled,
      screenSharing: call.screenSharing,
      remoteVideoUrl: call.remoteVideoUrl,
      localVideoUrl: call.localVideoUrl,
      screenVideoUrl: call.screenVideoUrl,
      detail: call.cameraEnabled ? 'Đã bật camera.' : 'Đã tắt camera.',
    });
    return true;
  }

  async function setCallScreenShare(command) {
    if (closed) return false;
    const reqCallId = String(command?.call_id || '').trim();
    const call = activeCall;
    if (!call) return false;
    if (reqCallId && call.callId && reqCallId !== call.callId && !reqCallId.startsWith('inapp-')) {
      return false;
    }

    call.screenSharing = Boolean(command?.enabled);
    if (typeof command?.source === 'string') {
      call.screenSource = command.source.trim().slice(0, 48);
    } else if (!call.screenSharing) {
      call.screenSource = '';
    }
    if (call.screenSharing) call.mode = 'video';
    if (call.engine?.isAlive()) {
      try {
        call.engine.send({
          cmd: 'set_screen_share',
          req_id: randomUUID(),
          enabled: call.screenSharing,
          ...(call.screenSource ? { screen_source: call.screenSource } : {}),
        });
      } catch {}
    }
    if (call.callId && call.peerId) {
      void callApi(
        '/api/voicecall/requestsharescreen',
        {
          uidTo: call.peerId,
          callId: toCallIdParam(call.callId),
          status: call.screenSharing ? 1 : 0,
        },
        { includeImei: false }
      )
        .then(() => appendCallDiag({ ev: 'sharescreen_api_ok', callId: call.callId, enabled: call.screenSharing, source: call.screenSource }))
        .catch((e) => appendCallDiag({ ev: 'sharescreen_api_err', callId: call.callId, msg: String(e?.message || '').slice(0, 120) }));
      void callApi(
        '/api/voicecall/conf',
        {
          calleeId: call.peerId,
          callId: toCallIdParam(call.callId),
          isOnCam: call.cameraEnabled || call.screenSharing ? 1 : 0,
          isOnMic: -1,
          data: '',
        },
        { includeImei: false }
      ).catch(() => {});
    }
    emitCallStatus({
      callId: call.callId,
      threadId: call.threadId,
      ok: true,
      state: publicCallState(call.state),
      muted: call.muted,
      cameraEnabled: call.cameraEnabled,
      screenSharing: call.screenSharing,
      remoteVideoUrl: call.remoteVideoUrl,
      localVideoUrl: call.localVideoUrl,
      screenVideoUrl: call.screenVideoUrl,
      detail: call.screenSharing ? 'Đang chia sẻ màn hình…' : 'Đã dừng chia sẻ màn hình.',
    });
    return true;
  }

  async function handleVoipControl(content) {
    if (closed || !content || content.act_type !== 'voip') return;
    const data = parseJsonMaybe(content.data);
    if (!data || typeof data !== 'object') return;

    if (data.ts !== undefined && data.ts !== null && data.ts !== '') {
      const ts = Number.parseInt(String(data.ts), 10);
      if (Number.isFinite(ts) && ts > 0 && now() - ts > STALE_VOIP_EVENT_MS) {
        return;
      }
    }

    const act = String(content.act || '');
    if (act === 'request') {
      const params = parseJsonMaybe(data.params);
      if (!params || typeof params !== 'object') return;
      const callId = params.id !== undefined && params.id !== null ? String(params.id) : String(data.callId || '');
      const sessId =
        (typeof params.sessId === 'string' && params.sessId.trim()) ||
        (typeof data.session === 'string' && data.session.trim()) ||
        '';
      const callerUidN = String(data.uidN || data.uidFrom || '').trim();
      if (!callId || !sessId || !callerUidN) return;

      if (activeCall) {
        if (activeCall.callId === callId) return; // Idempotent duplicate.
        await callApi(
          '/api/voicecall/answer',
          {
            callerId: callerUidN,
            callId: toCallIdParam(callId),
            status: 1, // busy
            codec: '',
            rtcpAddress: '',
            rtpAddress: '',
            session_id: sessId,
          },
          { includeImei: false }
        ).catch(() => {});
        return;
      }

      let zrtc;
      try {
        zrtc = parseZrtcConfig(params.zrtc_config);
      } catch {
        return;
      }

      const ext = parseJsonMaybe(params.extendData);
      const mode =
        (ext && typeof ext === 'object' && Number(ext.callType) === 1) || Number(params.video) === 1
          ? 'video'
          : 'audio';
      const rtpCandidates = [params.rtpIP, data.rtpAddress, params.rtpSerIp];
      const rtcpCandidates = [params.rtcpIP, data.rtcpAddress, ...rtpCandidates];
      const validRtp = rtpCandidates.find((raw) => parseHostPort(raw) !== null) || '';
      const validRtcp = rtcpCandidates.find((raw) => parseHostPort(raw) !== null) || validRtp;
      const relays = parseServers(params.servers, validRtp, validRtcp);
      if (!relays.length) return;
      const preferredRelay = validRtp ? relays[0] : null;

      const gen = ++callGeneration;
      const call = {
        gen,
        direction: 'inbound',
        mode,
        state: 'incoming_ringing',
        threadId: callerUidN,
        peerId: callerUidN,
        callId,
        sessId,
        userId: toU32(data.uidTo),
        partnerId: toU32(data.uidFrom),
        srtpMode: zrtc.srtpMode,
        srtcp: zrtc.srtcp,
        srtpKeyBase64: zrtc.srtpKeyBase64,
        codec: negotiateAudioCodec(params.codec ?? data.codec),
        videoCodec: negotiateVideoCodec(ext?.video?.codec),
        relays,
        preferredRelay,
        selectedRelay: null,
        muted: false,
        cameraEnabled: mode === 'video',
        screenSharing: false,
        remoteVideoUrl: '',
        localVideoUrl: '',
        screenVideoUrl: '',
        connectedAt: 0,
        engine: null,
        ringTimer: null,
      };
      activeCall = call;

      armRingTimer(call, async () => {
        if (!isCurrent(gen) || call.state !== 'incoming_ringing') return;
        await releaseCall(call, { stopReason: 'missed' });
        emitCallEnded({
          callId: call.callId,
          threadId: call.threadId,
          reason: 'missed',
          detail: 'Cuộc gọi nhỡ.',
          message: '',
        });
      });

      await callApi('/api/voicecall/ringring', { callerId: callerUidN, callId: toCallIdParam(callId), status: 0 }).catch(() => {});
      if (!isCurrent(gen)) return;

      ensureUserProfile?.(callerUidN);
      const caller = sanitizeDisplayText(params.Dname || names.get(callerUidN) || callerUidN, callerUidN);
      const callerAvatar = sanitizeAvatarUrl(params.avatar || avatars.get(callerUidN) || '');
      const timestamp = Number.isFinite(Number(data.ts)) && Number(data.ts) > 0 ? Number(data.ts) : now();

      safeEmit({
        event: 'incoming_call',
        call_id: callId,
        thread_id: callerUidN,
        caller,
        caller_avatar: callerAvatar,
        mode,
        timestamp,
      });
      return;
    }

    const eventCallId = data.callId !== undefined && data.callId !== null ? String(data.callId) : '';
    const call = activeCall;
    if (!call || (eventCallId && call.callId && eventCallId !== call.callId)) return;

    if (act === 'ring_ring') {
      if (call.direction === 'outbound' && ['requesting', 'connecting', 'calling', 'ringing'].includes(call.state)) {
        call.state = 'ringing';
        emitCallStatus({
          callId: call.callId,
          threadId: call.threadId,
          ok: true,
          state: 'ringing',
          muted: call.muted,
          detail: 'Đang đổ chuông…',
        });
      }
    } else if (act === 'answer') {
      if (call.direction !== 'outbound') return;
      const status = Number(data.status ?? 0);
      if (status === 0) {
        const params = parseJsonMaybe(data.params);
        const remoteCodec = params?.codec ? negotiateAudioCodec(params.codec) : call.codec;
        const remoteExt = parseJsonMaybe(params?.extendData);
        const parsedRemoteMode =
          remoteExt && typeof remoteExt === 'object' ? parseOptionalSrtpMode(remoteExt.srtpMode) : null;
        const negotiatedSrtpMode = parsedRemoteMode !== null ? parsedRemoteMode : call.srtpMode;
        call.codec = remoteCodec;
        if (remoteExt?.video?.codec) {
          call.videoCodec = negotiateVideoCodec(remoteExt.video.codec);
        }
        call.srtpMode = negotiatedSrtpMode;
        appendCallDiag({
          ev: 'answer_rx',
          callId: call.callId,
          mode: call.mode,
          audioCodec: call.codec.name,
          audioPt: call.codec.payload,
          videoCodec: call.videoCodec.name,
          videoPt: call.videoCodec.payload,
          srtpMode: call.srtpMode,
          srtcp: call.srtcp,
          remoteExtMeta: remoteExt && typeof remoteExt === 'object'
            ? {
                callType: remoteExt.callType,
                packetMode: remoteExt.packetMode,
                platform: remoteExt.platform,
                srtpMode: remoteExt.srtpMode,
                srtcp: remoteExt.srtcp,
                supportHevcDecode: remoteExt.supportHevcDecode,
                video: remoteExt.video ?? null,
                keys: Object.keys(remoteExt).slice(0, 24),
              }
            : null,
        });

        const gen = call.gen;
        await callApi('/api/voicecall/answerack', { calleeId: call.peerId, callId: toCallIdParam(call.callId), status: 0 }).catch(() => {});
        if (!isCurrent(gen)) return;

        if (call.engine?.isAlive()) {
          try {
            call.engine.send({
              cmd: 'set_remote',
              req_id: randomUUID(),
              call_id: call.callId,
              codec: call.codec.name,
              payload_type: call.codec.payload,
              video: call.mode === 'video',
              video_codec: call.videoCodec.name,
              video_payload_type: call.videoCodec.payload,
              srtp_mode: call.srtpMode,
              srtcp: call.srtcp,
              remote_srtp_key: call.srtpKeyBase64,
              server: call.selectedRelay ? { ip: call.selectedRelay.ip, port: call.selectedRelay.port } : undefined,
              extra: '',
              start_media: true,
            });
          } catch {
            void handleEngineUnexpectedExit(call);
            return;
          }
        }

        clearCallTimer(call);
        call.state = 'open';
        if (!call.connectedAt) call.connectedAt = now();
        if (call.mode === 'video' && call.callId && call.peerId) {
          void callApi(
            '/api/voicecall/conf',
            {
              calleeId: call.peerId,
              callId: toCallIdParam(call.callId),
              isOnCam: call.cameraEnabled || call.screenSharing ? 1 : 0,
              isOnMic: call.muted ? 1 : 0,
              data: '',
            },
            { includeImei: false }
          ).catch(() => {});
        }
        emitCallStatus({
          callId: call.callId,
          threadId: call.threadId,
          ok: true,
          state: 'open',
          muted: call.muted,
          cameraEnabled: call.cameraEnabled,
          screenSharing: call.screenSharing,
          remoteVideoUrl: call.remoteVideoUrl,
          localVideoUrl: call.localVideoUrl,
          screenVideoUrl: call.screenVideoUrl,
          detail: call.mode === 'video' ? 'Đã kết nối cuộc gọi video.' : 'Đã kết nối cuộc gọi thoại.',
        });
      } else {
        const reason = status === 1 ? 'busy' : 'rejected';
        const message = status === 1 ? 'Người nhận đang bận.' : 'Người nhận đã từ chối cuộc gọi.';
        await releaseCall(call, { stopReason: reason });
        await sendLogEndCallBestEffort(call, status);
        emitCallEnded({
          callId: call.callId,
          threadId: call.threadId,
          reason,
          detail: message,
          message,
        });
      }
    } else if (act === 'answer_ack') {
      if (call.direction === 'inbound' && call.state !== 'open') {
        clearCallTimer(call);
        call.state = 'open';
        if (!call.connectedAt) call.connectedAt = now();
        if (call.mode === 'video' && call.callId && call.peerId) {
          void callApi(
            '/api/voicecall/conf',
            {
              calleeId: call.peerId,
              callId: toCallIdParam(call.callId),
              isOnCam: call.cameraEnabled || call.screenSharing ? 1 : 0,
              isOnMic: call.muted ? 1 : 0,
              data: '',
            },
            { includeImei: false }
          ).catch(() => {});
        }
        emitCallStatus({
          callId: call.callId,
          threadId: call.threadId,
          ok: true,
          state: 'open',
          muted: call.muted,
          detail: 'Đã kết nối cuộc gọi thoại.',
        });
      }
    } else if (act === 'cancel') {
      await releaseCall(call, { stopReason: 'cancelled' });
      emitCallEnded({
        callId: call.callId,
        threadId: call.threadId,
        reason: 'cancelled',
        detail: 'Cuộc gọi đã bị hủy.',
        message: 'Cuộc gọi đã bị hủy.',
      });
    } else if (act === 'end_call') {
      await releaseCall(call, { stopReason: 'remote_ended' });
      await sendLogEndCallBestEffort(call, Number(data.status ?? 0));
      emitCallEnded({
        callId: call.callId,
        threadId: call.threadId,
        reason: 'remote_ended',
        detail: 'Đầu kia đã kết thúc cuộc gọi.',
        message: 'Đầu kia đã kết thúc cuộc gọi.',
      });
    }
  }

  async function processWsFrame(buffer, cipherKey) {
    if (
      closed ||
      !Buffer.isBuffer(buffer) ||
      buffer.length < 5 ||
      buffer.length > MAX_WS_FRAME_BYTES ||
      buffer[0] !== 1 ||
      ![601, 602, 603, 604].includes(buffer.readUInt16LE(1)) ||
      (buffer[3] !== 0 && buffer[3] !== 1)
    ) {
      return;
    }
    try {
      const parsed = JSON.parse(buffer.subarray(4).toString('utf8'));
      const decoded = await decodeEventData(parsed, cipherKey);
      for (const item of decoded?.data?.controls || []) {
        if (closed) return;
        await handleVoipControl(item?.content);
      }
      for (const action of decoded?.data?.actions || []) {
        if (closed) return;
        await handleVoipControl(action?.content || action);
      }
    } catch {
      // Ignore undecodable or non-voip control frames.
    }
  }

  function enqueueWs(buffer) {
    if (
      closed ||
      !Buffer.isBuffer(buffer) ||
      buffer.length < 5 ||
      buffer.length > MAX_WS_FRAME_BYTES ||
      buffer[0] !== 1 ||
      ![601, 602, 603, 604].includes(buffer.readUInt16LE(1)) ||
      (buffer[3] !== 0 && buffer[3] !== 1)
    ) {
      return;
    }
    const capturedKey = listener.cipherKey;
    wsChain = wsChain.then(() => processWsFrame(buffer, capturedKey)).catch(() => {});
  }

  function sendKeepActiveBestEffort() {
    if (closed || typeof listener.sendWs !== 'function') return;
    try {
      listener.sendWs({ version: 1, cmd: 2, subCmd: 2, data: { eventId: now(), status: 1 } }, false);
    } catch {
      // Best-effort Zalo PC keep-active ping.
    }
  }

  function observe() {
    if (closed || socket === listener.ws) return;
    socket?.off?.('message', enqueueWs);
    socket = listener.ws;
    socket?.on?.('message', enqueueWs);
  }

  function onCipherKey() {
    observe();
    sendKeepActiveBestEffort();
  }

  listener.on('connected', observe);
  listener.on('cipher_key', onCipherKey);
  observe();

  return {
    startCall,
    answerCall,
    rejectCall,
    endCall,
    setCallMute,
    setCallCamera,
    setCallScreenShare,
    getActiveCall: () =>
      activeCall
        ? {
            call_id: activeCall.callId,
            thread_id: activeCall.threadId,
            direction: activeCall.direction,
            mode: activeCall.mode,
            state: publicCallState(activeCall.state),
            muted: activeCall.muted,
            camera_enabled: activeCall.cameraEnabled,
            screen_sharing: activeCall.screenSharing,
            remote_video_url: activeCall.remoteVideoUrl,
            local_video_url: activeCall.localVideoUrl,
            screen_video_url: activeCall.screenVideoUrl,
          }
        : null,
    idle: async () => {
      for (;;) {
        const cur = wsChain;
        await cur;
        if (cur === wsChain) break;
      }
    },
    async close() {
      if (closed) return;
      closed = true;
      listener.off?.('connected', observe);
      listener.off?.('cipher_key', onCipherKey);
      socket?.off?.('message', enqueueWs);
      socket = null;
      const call = activeCall;
      activeCall = null;
      if (call) {
        await releaseCall(call, { stopReason: 'shutdown' });
      }
    },
  };
}

function mapSignalingError(err) {
  const code = err?.code;
  if (code === 'VOICE_DOMAIN_UNAVAILABLE') return 'Phiên Zalo chưa có máy chủ gọi thoại. Hãy kết nối lại.';
  if (code === 'NO_RELAY') return 'Máy chủ Zalo không trả về máy chủ âm thanh hợp lệ.';
  if (code === 'INVALID_SRTP_MODE' || code === 'INVALID_SRTP_KEY') return 'Cấu hình mã hóa âm thanh cuộc gọi không hợp lệ.';
  if (code === 'ENGINE_EXITED' || code === 'ENGINE_STDIN_CLOSED' || code === 'ENOENT') {
    return 'Không khởi động được bộ xử lý âm thanh cuộc gọi Zalo (chathub-zcall.exe).';
  }
  if (code === 'ENGINE_TIMEOUT' || code === 'ZRTP_REJECTED') {
    return 'Không kết nối được máy chủ âm thanh Zalo. Hãy kiểm tra mạng và thử lại.';
  }
  return 'Không thể thực hiện cuộc gọi thoại Zalo. Vui lòng thử lại.';
}
