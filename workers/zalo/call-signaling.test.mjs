import { test } from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  attachCallSignaling,
  buildExtendData,
  DEFAULT_AUDIO_CODEC_JSON,
  negotiateAudioCodec,
  parseHostPort,
  parseServers,
  parseZrtcConfig,
  resolveEngineBinPath,
} from './call-signaling.mjs';

const SECRET_SRTP_KEY = '0123456789ABCDEF0123456789abcd'; // exact 30 ASCII bytes
const SECRET_SRTP_KEY_B64 = Buffer.from(SECRET_SRTP_KEY, 'utf8').toString('base64');
const SECRET_SESSION = 'zalo-secret-session-token-xyz';
const SECRET_IMEI = 'device-imei-secret-999';

function createMockChild({ autoReady = true, autoProbe = true, autoZrtp = true, exitOnShutdown = true } = {}) {
  const child = new EventEmitter();
  child.stdin = new PassThrough();
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.killed = false;
  child.commands = [];
  let exited = false;

  const emitLine = (obj) => {
    if (!exited) child.stdout.write(JSON.stringify(obj) + '\n');
  };
  child.emitEngineEvent = emitLine;
  child.crash = (code = 1) => {
    if (exited) return;
    exited = true;
    child.emit('exit', code, null);
    child.emit('close', code, null);
  };
  child.kill = () => {
    child.killed = true;
    if (!exited) {
      exited = true;
      child.emit('exit', null, 'SIGTERM');
      child.emit('close', null, 'SIGTERM');
    }
    return true;
  };

  let buf = '';
  child.stdin.on('data', (chunk) => {
    buf += chunk.toString('utf8');
    let idx;
    while ((idx = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, idx).trim();
      buf = buf.slice(idx + 1);
      if (!line) continue;
      const cmd = JSON.parse(line);
      child.commands.push(cmd);
      if (cmd.cmd === 'probe_relays' && autoProbe) {
        queueMicrotask(() => {
          const results = (cmd.servers || []).map((s, i) => ({
            ip: s.ip,
            port: s.port,
            rtt_ms: i === 1 ? 12 : 45 + i * 10,
            ok: true,
          }));
          emitLine({ event: 'relays_probed', req_id: cmd.req_id, results });
        });
      } else if (cmd.cmd === 'start_session' && autoZrtp) {
        queueMicrotask(() => {
          emitLine({
            event: 'zrtp_ready',
            req_id: cmd.req_id,
            call_id: cmd.call_id,
            res_code: 0,
            assigned_token: 424242,
            param: '',
            local_ssrc: 123456,
          });
        });
      } else if (cmd.cmd === 'shutdown' && exitOnShutdown) {
        queueMicrotask(() => {
          if (!exited) {
            exited = true;
            child.emit('exit', 0, null);
            child.emit('close', 0, null);
          }
        });
      }
    }
  });

  child.emitLine = emitLine;
  if (autoReady) {
    queueMicrotask(() => emitLine({ event: 'ready', version: 1 }));
  }
  return child;
}

function createFixture(t, { apiHandler, engineOptions = {}, signalingOptions = {}, nowValue = 1_700_000_000_000 } = {}) {
  const listener = new EventEmitter();
  listener.ws = new EventEmitter();
  listener.cipherKey = 'ws-cipher-key-secret';

  let currentNow = nowValue;
  const httpCalls = [];
  const emitted = [];
  const engines = [];
  const decodeKeys = [];

  const api = {
    listener,
    getOwnId: () => '10000000000000000001',
    getContext: () => ({ imei: SECRET_IMEI }),
    zpwServiceMap: { voice_call: ['https://voicecall.chat.zalo.me'] },
    custom(name, callback) {
      api[name] = (props) =>
        callback({
          ctx: api.getContext(),
          props,
          utils: {
            encodeAES: (s) => s,
            makeURL: (url, p) => {
              const u = new URL(url);
              for (const [k, v] of Object.entries(p || {})) u.searchParams.set(k, v);
              return u.toString();
            },
            request: async (url, options) => {
              const parsedUrl = new URL(url);
              const body = JSON.parse(parsedUrl.searchParams.get('params'));
              const entry = { path: parsedUrl.pathname, method: options?.method || 'GET', body };
              httpCalls.push(entry);
              if (apiHandler) return await apiHandler(entry);
              if (parsedUrl.pathname === '/api/voicecall/requestcall') {
                return {
                  fromId: 1111,
                  toId: 2222,
                  id: 987654,
                  protocol: 3,
                  status: 0,
                  sessId: SECRET_SESSION,
                  zrtc_config: JSON.stringify({ srtpMode: 2, srtpKey: SECRET_SRTP_KEY, srtcp: 0 }),
                  servers: [
                    { rtp: '10.0.0.1:8000', rtcp: '10.0.0.1:8001', tpType: 0 },
                    { rtp: '10.0.0.2:8000', rtcp: '10.0.0.2:8001', tpType: 0 },
                  ],
                };
              }
              return { status: 0 };
            },
            resolve: async (res) => res,
          },
        });
    },
  };

  const names = new Map([['20000000000000000002', 'Alice']]);
  const avatars = new Map([['20000000000000000002', 'https://s120-ava-talk.zadn.vn/a.jpg']]);
  const ensuredProfiles = [];

  const signaling = attachCallSignaling(api, (ev) => emitted.push(ev), {
    decodeEventData: async (parsed, cipherKey) => {
      decodeKeys.push(cipherKey);
      return JSON.parse(parsed.data);
    },
    names,
    avatars,
    ensureUserProfile: (uid) => ensuredProfiles.push(uid),
    engineBinPath: 'C:\\mock\\chathub-zcall.exe',
    spawnEngine: () => {
      const child = createMockChild(engineOptions);
      engines.push(child);
      return child;
    },
    now: () => currentNow,
    ringTimeoutMs: 5_000,
    readyTimeoutMs: 1_000,
    probeTimeoutMs: 500,
    zrtpTimeoutMs: 1_000,
    stopTimeoutMs: 60,
    ...signalingOptions,
  });
  t.after(() => signaling.close());

  const pushWsControl = async (content, { cmd = 601 } = {}) => {
    const hdr = Buffer.alloc(4);
    hdr[0] = 1;
    hdr.writeUInt16LE(cmd, 1);
    hdr[3] = 0;
    const body = Buffer.from(
      JSON.stringify({
        encrypt: 0,
        data: JSON.stringify({ data: { controls: [{ content }] } }),
      })
    );
    listener.ws.emit('message', Buffer.concat([hdr, body]));
    await signaling.idle();
  };

  return {
    api,
    listener,
    signaling,
    httpCalls,
    emitted,
    engines,
    decodeKeys,
    ensuredProfiles,
    pushWsControl,
    advanceNow: (deltaMs) => {
      currentNow += deltaMs;
    },
  };
}

function assertNoSecretLeak(emitted) {
  const serialized = JSON.stringify(emitted);
  assert.doesNotMatch(serialized, new RegExp(SECRET_SRTP_KEY));
  assert.doesNotMatch(serialized, new RegExp(SECRET_SRTP_KEY_B64.replace(/[+/=]/g, '\\$&')));
  assert.doesNotMatch(serialized, new RegExp(SECRET_SESSION));
  assert.doesNotMatch(serialized, new RegExp(SECRET_IMEI));
  assert.doesNotMatch(serialized, /ws-cipher-key-secret/);
}

test('pure helpers validate relays, codecs, SRTP key bytes, extendData, and engine binary path', () => {
  assert.deepEqual(parseHostPort('10.1.2.3:8080'), { ip: '10.1.2.3', port: 8080, address: '10.1.2.3:8080' });
  assert.deepEqual(parseHostPort('[2001:db8::1]:9000'), { ip: '2001:db8::1', port: 9000, address: '[2001:db8::1]:9000' });
  assert.equal(parseHostPort('not-an-ip:8080'), null);
  assert.equal(parseHostPort('10.1.2.3:70000'), null);

  const relays = parseServers(
    JSON.stringify([
      { rtp: '10.0.0.1:8000', rtcp: '10.0.0.1:8001', tpType: 1 }, // TCP skipped
      { rtpaddr: '10.0.0.2:8000', rtcpaddr: '10.0.0.2:8001', tpType: 0 },
      { rtp: '10.0.0.2:8000', rtcp: '10.0.0.2:8001' }, // duplicate skipped
    ]),
    '10.0.0.9:7000',
    '10.0.0.9:7001'
  );
  assert.deepEqual(relays, [
    { ip: '10.0.0.9', port: 7000, rtp: '10.0.0.9:7000', rtcp: '10.0.0.9:7001' },
    { ip: '10.0.0.2', port: 8000, rtp: '10.0.0.2:8000', rtcp: '10.0.0.2:8001' },
  ]);

  const zrtc = parseZrtcConfig(JSON.stringify({ srtpMode: 2, srtpKey: SECRET_SRTP_KEY, srtcp: 0 }));
  assert.deepEqual(zrtc, { srtpMode: 2, srtcp: false, srtpKeyBase64: SECRET_SRTP_KEY_B64 });
  assert.equal(parseZrtcConfig({ srtpMode: 2, srtpKey: SECRET_SRTP_KEY, srtcp: '0' }).srtcp, false);
  assert.equal(parseZrtcConfig({ srtpMode: 2, srtpKey: SECRET_SRTP_KEY, srtcp: '1' }).srtcp, true);
  assert.equal(parseZrtcConfig({ srtpMode: 2, srtpKey: SECRET_SRTP_KEY, srtcp: 1 }).srtcp, true);
  assert.deepEqual(parseZrtcConfig({ srtpMode: 0 }), { srtpMode: 0, srtcp: false, srtpKeyBase64: null });
  assert.throws(() => parseZrtcConfig({ srtpMode: 2, srtpKey: 'too-short' }), /Invalid SRTP key length/);
  assert.throws(() => parseZrtcConfig({ srtpMode: 9, srtpKey: SECRET_SRTP_KEY }), /Unsupported SRTP mode/);
  assert.throws(() => parseZrtcConfig({ srtpMode: false, srtpKey: SECRET_SRTP_KEY }), /Unsupported SRTP mode/);

  const codec = negotiateAudioCodec(JSON.stringify([{ name: 'PCMU/8000/1', payload: 0 }, { name: 'opus/48000/2', payload: 113 }]));
  assert.equal(codec.name, 'opus/48000/2');
  assert.equal(codec.payload, 113);
  assert.equal(codec.json, JSON.stringify([{ name: 'opus/48000/2', payload: 113, frmPtime: 20, dynamicFptime: 0 }]));

  assert.deepEqual(JSON.parse(buildExtendData({ srtpMode: 1, srtcp: false })), {
    callType: 0,
    newZrtc: 1,
    platform: 2,
    packetMode: 2,
    gccMode: 1,
    srtpMode: 1,
    sP2P: 0,
    srtcp: 0,
    gccAudio: 0,
    gccSVLR: 0,
    tpType: 0,
    spTcp: 0,
    gccEarlyCall: 0,
    supportCallBusy: 1,
    supportHevcDecode: 0,
  });

  assert.equal(resolveEngineBinPath({ CHATHUB_ZCALL_BIN: 'D:\\custom\\zcall.exe' }), 'D:\\custom\\zcall.exe');
  assert.match(resolveEngineBinPath({}), /[\\/]bin[\\/]chathub-zcall\.exe$/);
});

test('outbound 1:1 audio call flows through requestcall, relay probe, ZRTP, request, ring, answer, mute, and local hangup without leaking secrets', async (t) => {
  const f = createFixture(t);
  const ok = await f.signaling.startCall({
    cmd: 'start_call',
    thread_id: '20000000000000000002',
    thread_type: 0,
    mode: 'audio',
  });
  assert.equal(ok, true);
  assert.equal(f.engines.length, 1);

  // 11300 requestcall + 11301 request
  assert.deepEqual(
    f.httpCalls.map((c) => c.path),
    ['/api/voicecall/requestcall', '/api/voicecall/request']
  );
  assert.equal(f.httpCalls[0].body.calleeId, '20000000000000000002');
  assert.equal(f.httpCalls[0].body.callId, ((1_700_000_000_000 & 0x7fffffff) >>> 0) || 1);
  assert.ok(Number.isInteger(f.httpCalls[0].body.callId) && f.httpCalls[0].body.callId > 0);
  assert.equal(f.httpCalls[0].body.typeRequest, 1);
  assert.equal(f.httpCalls[0].body.imei, SECRET_IMEI);

  // Fastest relay from probe_relays (10.0.0.2:8000, rtt_ms=12) was chosen.
  assert.equal(f.httpCalls[1].body.rtpAddress, '10.0.0.2:8000');
  assert.equal(f.httpCalls[1].body.rtcpAddress, '10.0.0.2:8001');
  assert.equal(f.httpCalls[1].body.callId, 987654);
  assert.equal(typeof f.httpCalls[1].body.callId, 'number');
  assert.equal(f.httpCalls[1].body.subCommand, 3);
  assert.equal(f.httpCalls[1].body.session, SECRET_SESSION);
  assert.equal(JSON.parse(f.httpCalls[1].body.extendData).srtpMode, 2);

  // Engine received probe_relays then start_session with caller role & start_media=false.
  const engineCmds = f.engines[0].commands;
  assert.equal(engineCmds[0].cmd, 'probe_relays');
  assert.equal(engineCmds[1].cmd, 'start_session');
  assert.equal(engineCmds[1].role, 'caller');
  assert.equal(engineCmds[1].user_id, 1111);
  assert.equal(engineCmds[1].partner_id, 2222);
  assert.equal(engineCmds[1].local_srtp_key, SECRET_SRTP_KEY_B64);
  assert.equal(engineCmds[1].start_media, false);
  assert.equal(engineCmds[1].extra, '');

  // Before remote ring_ring arrives, state stays connecting ("Đang nối máy đến người nhận…") and does NOT falsely claim ringing.
  assert.equal(f.signaling.getActiveCall()?.state, 'connecting');
  assert.equal(f.emitted.some((e) => e.event === 'call_status' && e.state === 'ringing'), false);

  // Remote ring_ring event transitions to ringing
  await f.pushWsControl({ act_type: 'voip', act: 'ring_ring', data: { callId: 987654 } });
  assert.ok(f.emitted.some((e) => e.event === 'call_status' && e.state === 'ringing' && e.call_id === '987654'));
  assert.equal(f.signaling.getActiveCall()?.state, 'ringing');

  // Remote answer accepted -> sends 11304 answerack + set_remote(start_media=true)
  await f.pushWsControl({
    act_type: 'voip',
    act: 'answer',
    data: {
      callId: 987654,
      status: 0,
      params: JSON.stringify({ codec: DEFAULT_AUDIO_CODEC_JSON, extendData: buildExtendData({ srtpMode: 2 }), platform: 2 }),
    },
  });
  assert.equal(f.httpCalls.at(-1).path, '/api/voicecall/answerack');
  assert.equal(f.httpCalls.at(-1).body.calleeId, '20000000000000000002');
  const setRemote = engineCmds.find((c) => c.cmd === 'set_remote');
  assert.ok(setRemote);
  assert.equal(setRemote.start_media, true);
  assert.equal(setRemote.remote_srtp_key, SECRET_SRTP_KEY_B64);
  assert.ok(f.emitted.some((e) => e.event === 'call_status' && e.state === 'open' && e.ok === true));

  // Mute toggle forwards set_mute to engine and /api/voicecall/conf to server (isOnMic=1 means MUTED per ZaloCall.exe)
  await f.signaling.setCallMute({ cmd: 'set_call_mute', call_id: '987654', muted: true });
  assert.equal(engineCmds.at(-1).cmd, 'set_mute');
  assert.equal(engineCmds.at(-1).muted, true);
  assert.ok(f.httpCalls.some((c) => c.path === '/api/voicecall/conf' && c.body.isOnMic === 1 && c.body.isOnCam === -1));
  assert.ok(f.emitted.some((e) => e.event === 'call_status' && e.muted === true && e.state === 'open'));

  // Advance clock 12s and hang up -> sends 11306 endcall + 11311 logendcall + engine end_session & shutdown
  f.advanceNow(12_000);
  await f.signaling.endCall({ cmd: 'end_call', call_id: '987654' });
  const endCallReq = f.httpCalls.find((c) => c.path === '/api/voicecall/endcall');
  const logEndReq = f.httpCalls.find((c) => c.path === '/api/voicecall/logendcall');
  assert.equal(endCallReq.body.uidTo, '20000000000000000002');
  assert.equal(endCallReq.body.status, 3);
  assert.equal(logEndReq.body.duration, 12);
  assert.equal(logEndReq.body.role, 1);
  assert.ok(engineCmds.some((c) => c.cmd === 'end_session'));
  assert.ok(engineCmds.some((c) => c.cmd === 'shutdown'));
  assert.ok(f.emitted.some((e) => e.event === 'call_ended' && e.reason === 'local_ended'));
  assert.equal(f.signaling.getActiveCall(), null);
  assertNoSecretLeak(f.emitted);
});

test('outbound cancel before answer sends /api/voicecall/cancel, and remote reject/busy tear down cleanly', async (t) => {
  // 1. Local cancel while ringing
  const f1 = createFixture(t);
  await f1.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' });
  await f1.signaling.endCall({ call_id: '987654' });
  const cancelReq = f1.httpCalls.find((c) => c.path === '/api/voicecall/cancel');
  assert.ok(cancelReq);
  assert.equal(cancelReq.body.callerId, '20000000000000000002');
  assert.equal(cancelReq.body.callType, 1);
  assert.equal(cancelReq.body.status, 0);
  assert.equal(f1.httpCalls.some((c) => c.path === '/api/voicecall/endcall'), false);
  assert.equal(f1.httpCalls.some((c) => c.path === '/api/voicecall/logendcall'), false);

  // 2. Remote reject (status=3)
  const f2 = createFixture(t);
  await f2.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' });
  await f2.pushWsControl({ act_type: 'voip', act: 'answer', data: { callId: 987654, status: 3 } });
  assert.ok(f2.emitted.some((e) => e.event === 'call_ended' && e.reason === 'rejected'));
  assert.equal(f2.signaling.getActiveCall(), null);
  assert.ok(f2.engines[0].commands.some((c) => c.cmd === 'shutdown'));

  // 3. Remote busy (status=1)
  const f3 = createFixture(t);
  await f3.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' });
  await f3.pushWsControl({ act_type: 'voip', act: 'answer', data: { callId: 987654, status: 1 } });
  assert.ok(f3.emitted.some((e) => e.event === 'call_ended' && e.reason === 'busy'));
  assert.equal(f3.signaling.getActiveCall(), null);
});

test('incoming 1:1 call handles ringring, answer (no imei, session_id), answer_ack, and remote end_call', async (t) => {
  const f = createFixture(t);
  const incomingParams = {
    id: 555001,
    sessId: SECRET_SESSION,
    protocol: 3,
    codec: DEFAULT_AUDIO_CODEC_JSON,
    extendData: buildExtendData({ srtpMode: 1 }),
    rtpIP: '10.9.9.9:8100',
    rtcpIP: '10.9.9.9:8101',
    Dname: 'Bob Zalo',
    avatar: 'https://s120-ava-talk.zadn.vn/bob.jpg',
    zrtc_config: { srtpMode: 1, srtpKey: SECRET_SRTP_KEY, srtcp: 0 },
    servers: [{ rtp: '10.9.9.8:8100', rtcp: '10.9.9.8:8101', tpType: 0 }],
  };

  // Deliver via cmd=603 (CTRL_PULL_CTRL) to verify both 601 and 603 work.
  await f.pushWsControl(
    {
      act_type: 'voip',
      act: 'request',
      data: {
        uidFrom: 3333,
        uidTo: 1111,
        uidN: '30000000000000000003',
        ts: 1_700_000_000_000,
        params: JSON.stringify(incomingParams),
      },
    },
    { cmd: 603 }
  );

  assert.equal(f.httpCalls[0].path, '/api/voicecall/ringring');
  assert.equal(f.httpCalls[0].body.callerId, '30000000000000000003');
  assert.equal(f.httpCalls[0].body.callId, 555001);
  const incEv = f.emitted.find((e) => e.event === 'incoming_call');
  assert.ok(incEv);
  assert.equal(incEv.call_id, '555001');
  assert.equal(incEv.thread_id, '30000000000000000003');
  assert.equal(incEv.caller, 'Bob Zalo');
  assert.equal(incEv.mode, 'audio');

  // Answer call -> connects directly to caller's pinned rtpIP (10.9.9.9:8100), sends 11303 without imei.
  assert.equal(await f.signaling.answerCall({ call_id: '555001', thread_id: '30000000000000000003' }), true);
  assert.equal(f.engines.length, 1);
  const startCmd = f.engines[0].commands.find((c) => c.cmd === 'start_session');
  assert.equal(startCmd.role, 'callee');
  assert.equal(startCmd.user_id, 1111);
  assert.equal(startCmd.partner_id, 3333);
  assert.deepEqual(startCmd.server, { ip: '10.9.9.9', port: 8100 });
  assert.equal(startCmd.start_media, true);
  assert.equal(startCmd.srtp_mode, 1);

  const ansReq = f.httpCalls.find((c) => c.path === '/api/voicecall/answer');
  assert.ok(ansReq);
  assert.equal(ansReq.body.status, 0);
  assert.equal(ansReq.body.session_id, SECRET_SESSION);
  assert.equal(ansReq.body.subCommand, 3);
  assert.equal('imei' in ansReq.body, false, '/api/voicecall/answer must omit imei per spec');

  // answer_ack is idempotent once already open; remote end_call cleans up & logs role=0
  await f.pushWsControl({ act_type: 'voip', act: 'answer_ack', data: { callId: 555001 } });
  f.advanceNow(7_000);
  await f.pushWsControl({ act_type: 'voip', act: 'end_call', data: { callId: 555001, status: 3 } });
  assert.ok(f.emitted.some((e) => e.event === 'call_ended' && e.reason === 'remote_ended'));
  const logReq = f.httpCalls.find((c) => c.path === '/api/voicecall/logendcall');
  assert.equal(logReq.body.role, 0);
  assert.equal(logReq.body.duration, 7);
  assert.equal(f.signaling.getActiveCall(), null);
  assertNoSecretLeak(f.emitted);
});

test('incoming reject, remote cancel, stale incoming drop (>60s), and busy auto-reject work properly', async (t) => {
  const makeIncoming = (id, ts) => ({
    act_type: 'voip',
    act: 'request',
    data: {
      uidFrom: 4444,
      uidTo: 1111,
      uidN: '40000000000000000004',
      ts,
      params: JSON.stringify({
        id,
        sessId: SECRET_SESSION,
        codec: DEFAULT_AUDIO_CODEC_JSON,
        rtpIP: '10.2.2.2:8000',
        zrtc_config: { srtpMode: 2, srtpKey: SECRET_SRTP_KEY },
      }),
    },
  });

  // 1. Stale (>60s old) is ignored completely.
  const f = createFixture(t);
  await f.pushWsControl(makeIncoming(7001, 1_700_000_000_000 - 65_000));
  assert.equal(f.httpCalls.length, 0);
  assert.equal(f.emitted.length, 0);

  // 2. Fresh incoming + second concurrent call -> busy (status=1) auto-sent; then reject_call -> status=3.
  await f.pushWsControl(makeIncoming(7002, 1_700_000_000_000));
  await f.pushWsControl(makeIncoming(7003, 1_700_000_000_000));
  const busyReq = f.httpCalls.find((c) => c.path === '/api/voicecall/answer' && c.body.callId === 7003);
  assert.ok(busyReq);
  assert.equal(busyReq.body.status, 1);

  assert.equal(await f.signaling.rejectCall({ call_id: '7002' }), true);
  const rejectReq = f.httpCalls.find((c) => c.path === '/api/voicecall/answer' && c.body.callId === 7002);
  assert.ok(rejectReq);
  assert.equal(rejectReq.body.status, 3);
  assert.ok(f.emitted.some((e) => e.event === 'call_ended' && e.call_id === '7002' && e.reason === 'rejected'));
  assert.equal(f.signaling.getActiveCall(), null);

  // 3. Remote cancel before answer
  await f.pushWsControl(makeIncoming(7004, 1_700_000_000_000));
  await f.pushWsControl({ act_type: 'voip', act: 'cancel', data: { callId: 7004 } });
  assert.ok(f.emitted.some((e) => e.event === 'call_ended' && e.call_id === '7004' && e.reason === 'cancelled'));
  assert.equal(f.signaling.getActiveCall(), null);
});

test('guards invalid/group calls, handles engine crash mid-call cleanly, and force-kills hung engine on close', async (t) => {
  const f = createFixture(t, { engineOptions: { exitOnShutdown: false } });

  // Invalid mode and group calls rejected before network/engine.
  assert.equal(await f.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'unknown' }), false);
  assert.equal(await f.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 1, mode: 'audio' }), false);
  assert.equal(f.httpCalls.length, 0);
  assert.equal(f.emitted.filter((e) => e.event === 'call_status' && e.ok === false && e.state === 'failed').length, 2);

  // Start call, accept, then crash engine mid-call.
  assert.equal(await f.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' }), true);
  await f.pushWsControl({ act_type: 'voip', act: 'answer', data: { callId: 987654, status: 0, params: '{}' } });
  f.engines[0].crash(139);
  await new Promise((r) => setTimeout(r, 30));
  assert.ok(f.emitted.some((e) => e.event === 'call_ended' && e.reason === 'engine_crashed'));
  assert.ok(f.httpCalls.some((c) => c.path === '/api/voicecall/endcall'));
  assert.equal(f.signaling.getActiveCall(), null);

  // Can start a fresh call after crash, and close() force-kills non-exiting child promptly.
  assert.equal(await f.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' }), true);
  const secondEngine = f.engines[1];
  await f.signaling.close();
  assert.equal(secondEngine.killed, true);
  assertNoSecretLeak(f.emitted);
});

test('outbound answer never downgrades SRTP to plaintext on null/empty/false/missing extendData.srtpMode and honors explicit mode', async (t) => {
  for (const badExtendData of [
    JSON.stringify({ srtpMode: null }),
    JSON.stringify({ srtpMode: '' }),
    JSON.stringify({ srtpMode: false }),
    JSON.stringify({}),
  ]) {
    const f = createFixture(t);
    await f.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' });
    await f.pushWsControl({
      act_type: 'voip',
      act: 'answer',
      data: { callId: 987654, status: 0, params: JSON.stringify({ codec: DEFAULT_AUDIO_CODEC_JSON, extendData: badExtendData }) },
    });
    const setRemote = f.engines[0].commands.find((c) => c.cmd === 'set_remote');
    assert.ok(setRemote);
    assert.equal(setRemote.srtp_mode, 2, `must keep srtp_mode=2 for extendData=${badExtendData}`);
    await f.signaling.close();
  }

  // Explicit srtpMode=1 renegotiation is respected.
  const fExplicit = createFixture(t);
  await fExplicit.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' });
  await fExplicit.pushWsControl({
    act_type: 'voip',
    act: 'answer',
    data: {
      callId: 987654,
      status: 0,
      params: JSON.stringify({ codec: DEFAULT_AUDIO_CODEC_JSON, extendData: JSON.stringify({ srtpMode: 1 }) }),
    },
  });
  const setRemoteExplicit = fExplicit.engines[0].commands.find((c) => c.cmd === 'set_remote');
  assert.equal(setRemoteExplicit.srtp_mode, 1);
});

test('outbound ring timeout cancels call and frees state', async (t) => {
  const f = createFixture(t, { signalingOptions: { ringTimeoutMs: 30 } });
  assert.equal(await f.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' }), true);
  await new Promise((r) => setTimeout(r, 90));
  assert.ok(f.httpCalls.some((c) => c.path === '/api/voicecall/cancel'));
  assert.ok(f.emitted.some((e) => e.event === 'call_ended' && e.reason === 'timeout'));
  assert.equal(f.signaling.getActiveCall(), null);
});

test('engine startup failure, WS reconnect with rotated cipherKey, and cancel racing requestcall are handled cleanly', async (t) => {
  // 1. Engine exits before emitting ready -> cancels allocated call & reports startup failure cleanly
  const f1 = createFixture(t, { engineOptions: { autoReady: false } });
  const startPromise = f1.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' });
  await new Promise((r) => setTimeout(r, 15));
  f1.engines[0].crash(1);
  assert.equal(await startPromise, false);
  assert.ok(f1.httpCalls.some((c) => c.path === '/api/voicecall/cancel'));
  assert.ok(f1.emitted.some((e) => e.event === 'call_status' && e.ok === false && /chathub-zcall\.exe/.test(e.message)));
  assert.equal(f1.signaling.getActiveCall(), null);

  // 2. WS reconnect rotates socket + cipherKey and still receives incoming calls
  const f2 = createFixture(t);
  f2.listener.ws = new EventEmitter();
  f2.listener.cipherKey = 'rotated-cipher-key';
  f2.listener.emit('connected');
  f2.listener.emit('cipher_key', 'rotated-cipher-key');
  await f2.pushWsControl({
    act_type: 'voip',
    act: 'request',
    data: {
      uidFrom: 5555,
      uidTo: 1111,
      uidN: '50000000000000000005',
      ts: 1_700_000_000_000,
      params: JSON.stringify({
        id: 888001,
        sessId: SECRET_SESSION,
        codec: DEFAULT_AUDIO_CODEC_JSON,
        rtpIP: '10.3.3.3:8000',
        zrtc_config: { srtpMode: 2, srtpKey: SECRET_SRTP_KEY },
      }),
    },
  });
  assert.deepEqual(f2.decodeKeys, ['rotated-cipher-key']);
  assert.ok(f2.emitted.some((e) => e.event === 'incoming_call' && e.call_id === '888001'));

  // 3. endCall while 11300 requestcall is still in flight cancels the orphaned server callId
  let releaseReq;
  const gate = new Promise((r) => {
    releaseReq = r;
  });
  const f3 = createFixture(t, {
    apiHandler: async (entry) => {
      if (entry.path === '/api/voicecall/requestcall') {
        await gate;
        return {
          fromId: 1111,
          toId: 2222,
          id: 777999,
          sessId: SECRET_SESSION,
          zrtc_config: { srtpMode: 2, srtpKey: SECRET_SRTP_KEY },
          servers: [{ rtp: '10.0.0.1:8000', rtcp: '10.0.0.1:8001' }],
        };
      }
      return { status: 0 };
    },
  });
  const pendingStart = f3.signaling.startCall({ thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' });
  await new Promise((r) => setTimeout(r, 10));
  await f3.signaling.endCall({ call_id: 'inapp-123' });
  releaseReq();
  assert.equal(await pendingStart, false);
  assert.ok(f3.httpCalls.some((c) => c.path === '/api/voicecall/cancel' && c.body.callId === 777999));
  assert.equal(f3.engines.length, 0);
});

test('worker.mjs subprocess handles offline call commands strictly as NDJSON and exits cleanly on shutdown', async (t) => {
  const workerPath = fileURLToPath(new URL('./worker.mjs', import.meta.url));
  const child = spawn(process.execPath, [workerPath], {
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  });
  t.after(() => {
    try {
      child.kill();
    } catch {}
  });

  const events = [];
  let buf = '';
  const waitForEvent = (pred, timeoutMs = 4000) =>
    new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('worker event timeout')), timeoutMs);
      const check = () => {
        const found = events.find(pred);
        if (found) {
          clearTimeout(timer);
          resolve(found);
        }
      };
      child.stdout.on('data', (chunk) => {
        buf += chunk.toString('utf8');
        let idx;
        while ((idx = buf.indexOf('\n')) >= 0) {
          const line = buf.slice(0, idx).trim();
          buf = buf.slice(idx + 1);
          if (!line) continue;
          events.push(JSON.parse(line));
        }
        check();
      });
      check();
    });

  await waitForEvent((e) => e.event === 'ready');
  child.stdin.write(JSON.stringify({ cmd: 'start_call', thread_id: '20000000000000000002', thread_type: 0, mode: 'audio' }) + '\n');
  const statusEv = await waitForEvent((e) => e.event === 'call_status' && e.ok === false);
  assert.equal(statusEv.state, 'failed');
  assert.equal(statusEv.thread_id, '20000000000000000002');

  child.stdin.write(JSON.stringify({ cmd: 'end_call', call_id: 'inapp-1', thread_id: '20000000000000000002' }) + '\n');
  const endEv = await waitForEvent((e) => e.event === 'call_ended' && e.reason === 'offline');
  assert.equal(endEv.call_id, 'inapp-1');

  const exitPromise = new Promise((res) => child.once('exit', (code) => res(code)));
  child.stdin.write(JSON.stringify({ cmd: 'shutdown' }) + '\n');
  assert.equal(await exitPromise, 0);
});

test('incoming mobile call without params.servers falls back to data.rtpAddress/data.session and sends KEEP_ACTIVE on cipher_key', async (t) => {
  const f = createFixture(t);
  const sentWs = [];
  f.listener.sendWs = (payload, requireId) => sentWs.push({ payload, requireId });
  f.listener.emit('cipher_key');
  assert.ok(sentWs.some((x) => x.payload.cmd === 2 && x.payload.subCmd === 2 && x.payload.data.status === 1));

  // Real Zalo mobile incoming request shape (captured on zpw_type=24): no params.servers, bare params.rtpIP, host:port in data.rtpAddress.
  await f.pushWsControl({
    act_type: 'voip',
    act: 'request',
    data: JSON.stringify({
      uidFrom: '313120077',
      uidN: '4217422403501174267',
      uidTo: '468435839',
      callId: '1169449888',
      status: '0',
      ts: '1700000000000',
      codec: DEFAULT_AUDIO_CODEC_JSON,
      session: SECRET_SESSION,
      rtpAddress: '58.187.8.26:4200',
      rtcpAddress: '58.187.8.26:4200',
      params: JSON.stringify({
        id: '1169449888',
        sessId: SECRET_SESSION,
        rtpIP: '58.187.8.26',
        rtcpIP: '58.187.8.26',
        video: 0,
        Dname: 'Đình Quyền',
        zrtc_config: JSON.stringify({ srtpMode: 2, srtcp: false, srtpKey: SECRET_SRTP_KEY }),
        extendData: buildExtendData({ srtpMode: 2 }),
      }),
    }),
  });

  const incomingEv = f.emitted.find((e) => e.event === 'incoming_call');
  assert.ok(incomingEv, 'incoming_call event must be emitted even when params.servers is absent and params.rtpIP lacks port');
  assert.equal(incomingEv.call_id, '1169449888');
  assert.equal(incomingEv.thread_id, '4217422403501174267');
  assert.equal(incomingEv.caller, 'Đình Quyền');
  assert.equal(incomingEv.mode, 'audio');
  assert.ok(f.httpCalls.some((c) => c.path === '/api/voicecall/ringring' && c.body.callId === 1169449888));

  const answered = await f.signaling.answerCall({ cmd: 'answer_call', call_id: '1169449888' });
  assert.equal(answered, true);
  assert.equal(f.engines[0].commands[0].server.ip, '58.187.8.26');
  assert.equal(f.engines[0].commands[0].server.port, 4200);
  assertNoSecretLeak(f.emitted);
});

test('Phase 2 video 1:1 call negotiates H.264 PT=97, forwards video_stream_ready, camera toggle, and screen share', async (t) => {
  const f = createFixture(t);
  const ok = await f.signaling.startCall({
    cmd: 'start_call',
    thread_id: '20000000000000000002',
    thread_type: 0,
    mode: 'video',
  });
  assert.equal(ok, true);
  assert.equal(f.httpCalls[0].body.typeRequest, 3);
  const reqExt = JSON.parse(f.httpCalls[1].body.extendData);
  assert.equal(reqExt.callType, 1);
  assert.deepEqual(reqExt.video, { codec: [{ name: 'h264', payload: 97 }] });

  const startCmd = f.engines[0].commands.find((c) => c.cmd === 'start_session');
  assert.equal(startCmd.video, true);
  assert.equal(startCmd.video_codec, 'h264');
  assert.equal(startCmd.video_payload_type, 97);
  assert.equal(startCmd.camera_enabled, true);

  // Engine publishes loopback MJPEG stream URLs (non-loopback URLs must be rejected).
  f.engines[0].emitLine({
    event: 'video_stream_ready',
    call_id: '987654',
    remote_video_url: 'http://127.0.0.1:44123/remote?token=abc',
    local_video_url: 'https://evil.example/local',
    screen_video_url: 'http://127.0.0.1:44123/screen?token=abc',
    camera_enabled: true,
    screen_sharing: false,
  });
  const streamEv = f.emitted.find((e) => e.event === 'call_status' && e.remote_video_url === 'http://127.0.0.1:44123/remote?token=abc');
  assert.ok(streamEv);
  assert.equal(streamEv.local_video_url, '');
  assert.equal(streamEv.screen_video_url, 'http://127.0.0.1:44123/screen?token=abc');

  // Camera toggle and screen share forward to engine and Zalo HTTP signaling.
  assert.equal(await f.signaling.setCallCamera({ call_id: '987654', enabled: false }), true);
  assert.ok(f.engines[0].commands.some((c) => c.cmd === 'set_camera' && c.enabled === false));
  assert.ok(f.httpCalls.some((c) => c.path === '/api/voicecall/conf' && c.body.isOnCam === 0 && c.body.isOnMic === -1));

  assert.equal(await f.signaling.setCallScreenShare({ call_id: '987654', enabled: true }), true);
  assert.ok(f.engines[0].commands.some((c) => c.cmd === 'set_screen_share' && c.enabled === true));
  assert.ok(f.httpCalls.some((c) => c.path === '/api/voicecall/requestsharescreen' && c.body.status === 1));
  await f.signaling.setCallCamera({ call_id: '987654', enabled: true });
  const both = f.emitted.filter(e => e.event === 'call_status').at(-1);
  assert.ok(both.screen_sharing && both.camera_enabled);
  assert.equal(both.screen_video_url, streamEv.screen_video_url);
  await f.signaling.setCallScreenShare({ call_id: '987654', enabled: false });
  const stopped = f.emitted.filter(e => e.event === 'call_status').at(-1);
  assert.ok(!stopped.screen_sharing && stopped.camera_enabled);
  assert.ok(f.engines[0].commands.some((c) => c.cmd === 'start_session' && c.local_ssrc === 1111));
  assertNoSecretLeak(f.emitted);
});
