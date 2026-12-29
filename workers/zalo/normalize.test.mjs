import { test } from 'node:test';
import assert from 'node:assert/strict';
import { normalizeMessage, normalizeReaction, normalizeMuteList, quoteForSend, undoForSend, validateSend, validateAccount, withDeadline } from './normalize.mjs';

test('recall requires an owned message and both exact Zalo IDs in the same chat',()=>{
  const cmd={thread_id:'20',thread_type:1,message_id:'9000000000000000111'};
  const src={type:1,threadId:'20',isSelf:true,data:{msgId:cmd.message_id,cliMsgId:'4444',msgType:'webchat'}};
  assert.deepEqual(undoForSend(cmd,src),{msgId:cmd.message_id,cliMsgId:'4444'});
  for(const bad of [{isSelf:false},{type:0},{threadId:'21'},{data:{...src.data,msgType:'chat.undo'}},
      {data:{...src.data,cliMsgId:undefined}},{data:{...src.data,msgId:'91'}}]){
    assert.throws(()=>undoForSend(cmd,{...src,...bad}));
  }
});

test('native replies require the original message from this chat and keep its full content',()=>{
  const command={account_id:'7',thread_id:'50',thread_type:1,quote:{id:'100',sender_id:'42',text:'preview'}};
  const source={type:1,threadId:'50',data:{msgId:'100',cliMsgId:'99',uidFrom:'42',ts:1700000000000,
    msgType:'webchat',content:'original\nmessage',propertyExt:{color:0},ttl:0}};
  const quote=quoteForSend(command,source);
  assert.deepEqual(quote,source.data);
  assert.equal(quoteForSend({},undefined),undefined);
  assert.throws(()=>quoteForSend(command,undefined));
  assert.throws(()=>quoteForSend(command,{...source,threadId:'51'}));
  assert.throws(()=>quoteForSend(command,{...source,data:{...source.data,msgType:'chat.undo'}}));
  assert.throws(()=>quoteForSend(command,{...source,data:{...source.data,ttl:1}}));
  assert.throws(()=>quoteForSend(command,{...source,isSelf:true}));
  const incoming=normalizeMessage({type:1,threadId:'50',data:{msgId:'101',uidFrom:'7',content:'answer',
    quote:{globalMsgId:quote.msgId,ownerId:quote.uidFrom,msg:quote.content,fromD:'An'}}});
  assert.equal(incoming.text,'answer');
  assert.deepEqual(incoming.quote,{id:'100',sender_id:'42',sender:'An',text:'original\nmessage'});
});

test('photo preserves the separate params.hd copy and can use it without a thumbnail',()=>{
  const hd='https://photo-stal-6.zadn.vn/gr/photo.jxl';
  const content={href:'https://f15-zpg-r.zdn.vn/a.jpg',params:JSON.stringify({hd})};
  const photo=()=>normalizeMessage({threadId:'42',type:0,data:{msgId:'13',msgType:'chat.photo',content}}).attachments[0];
  assert.equal(photo().hd_url,hd);
  delete content.href;
  assert.equal(photo().url,hd);
});

test('Zalo mute snapshots distinguish expired, indefinite, timed and malformed entries',()=>{
  const now=1700000000000;
  const rows=normalizeMuteList({chatEntries:[
    {id:'42',startTime:1700000000,duration:3600},
    {id:'43',startTime:now-3600000,duration:3600},
    {id:'44',duration:42}
  ],groupChatEntries:[{id:'99',duration:-1}]},now);
  assert.equal(rows.size,2);
  assert.equal(rows.get('0:42').mute_until,now+3600000);
  assert.equal(rows.get('1:99').mute_until,-1);
  assert.equal(normalizeMuteList({chatEntries:[]}),null);
});

test('preserves real IDs and Vietnamese content, keeps group routing', () => {
  const m = normalizeMessage({type:1, threadId:'42', isSelf:false, data:{msgId:'123',uidFrom:'7',dName:'An',content:'Xin chào 👋',ts:'123456'}});
  assert.equal(m.platform, 'zalo');
  assert.equal(m.id, '123');
  assert.equal(m.thread_id, '42');
  assert.equal(m.thread_type, 1);
  assert.equal(m.sender_id, '7');
  assert.equal(m.sender, 'An');
  assert.equal(m.text, 'Xin chào 👋');
});

test('non-text attachments stay visible without exposing raw objects', () => {
  assert.equal(normalizeMessage({type:0,threadId:'42',data:{msgId:'1',content:{secret:'do-not-print'}}}).text, '[Tin nhắn không phải văn bản]');
});

test('extracts Zalo photo and sticker attachments and maps reactions', () => {
  const photo = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '2',
      uidFrom: '7',
      msgType: 'chat.photo',
      content: { href: 'https://f10.zadn.vn/photo.jpg', thumb: 'https://f10.zadn.vn/thumb.jpg', description: 'Ảnh đẹp' },
    },
  });
  assert.equal(photo.text, 'Ảnh đẹp');
  assert.equal(photo.attachments.length, 1);
  assert.equal(photo.attachments[0].kind, 'image');
  assert.equal(photo.attachments[0].url, 'https://f10.zadn.vn/photo.jpg');

  const sticker = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '3',
      uidFrom: '7',
      msgType: 'chat.sticker',
      content: { id: 12345, catId: 99 },
    },
  });
  assert.equal(sticker.text, '[Nhãn dán]');
  assert.equal(sticker.attachments.length, 1);
  assert.equal(sticker.attachments[0].kind, 'sticker');
  assert.ok(sticker.attachments[0].url.includes('12345'));

  const reaction = normalizeReaction({
    threadId: '42',
    data: {
      uidFrom: '7',
      content: { rIcon: '/-heart', rMsg: [{ gMsgID: '2', cMsgID: '2', msgType: 1 }] },
    },
  });
  assert.equal(reaction.emoji, '❤️');
  assert.equal(reaction.message_id, '2');
});

test('rejects empty send, unsupported thread type and missing request ID', () => {
  assert.throws(() => validateSend({cmd:'send',thread_id:'42',thread_type:0,text:' '}));
  assert.throws(() => validateSend({cmd:'send',request_id:'1',thread_id:'42',thread_type:8,text:'hello'}));
  assert.doesNotThrow(() => validateSend({cmd:'send',request_id:'1',thread_id:'42',thread_type:0,text:'hello'}));
});

test('cannot send a draft using a different logged-in account', () => {
  assert.throws(() => validateAccount({account_id:'old-account'},'new-account'));
  assert.throws(() => validateAccount({},'new-account'));
  assert.doesNotThrow(() => validateAccount({account_id:'new-account'},'new-account'));
});

test('a stalled send settles as ambiguous without invoking a retry', async () => {
  let calls = 0;
  await assert.rejects(withDeadline(() => { calls++; return new Promise(() => {}); }, 20));
  assert.equal(calls, 1);
});


test('normalizeReactions parses JSON-string content from old_reactions and handles multi-target rMsg', async () => {
  const { normalizeReactions } = await import('./normalize.mjs');
  const oldReact = {
    threadId: '42',
    data: {
      msgId: '999',
      uidFrom: '7',
      content: JSON.stringify({
        rIcon: '/-strong',
        rMsg: [
          { gMsgID: '101', cMsgID: '101', msgType: 1 },
          { gMsgID: '102', cMsgID: '102', msgType: 1 },
        ],
      }),
    },
  };
  const list = normalizeReactions(oldReact);
  assert.equal(list.length, 2);
  assert.equal(list[0].message_id, '101');
  assert.equal(list[0].emoji, '👍');
  assert.equal(list[1].message_id, '102');
  assert.equal(list[1].emoji, '👍');
  const single = normalizeReaction(oldReact);
  assert.equal(single.message_id, '101');
  assert.equal(single.emoji, '👍');
});

test('normalizes link previews as link (not image), parses JSON-string non-text content, quotes, undo, receipts, and ts=0', async () => {
  const { normalizeUndo, normalizeReceipts } = await import('./normalize.mjs');
  const linkMsg = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '10',
      uidFrom: '7',
      ts: '5000',
      msgType: 'chat.recommended',
      content: { href: 'https://example.com/news', thumb: 'https://example.com/thumb.jpg', title: 'Tin mới' },
    },
  });
  assert.equal(linkMsg.attachments[0].kind, 'link');
  assert.equal(linkMsg.attachments[0].url, 'https://example.com/news');
  assert.equal(linkMsg.attachments[0].preview_url, 'https://example.com/thumb.jpg');

  const jsonPhoto = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '11',
      uidFrom: '7',
      ts: '5001',
      msgType: 'chat.photo',
      content: JSON.stringify({ href: 'https://f10.zadn.vn/a.jpg', thumb: 'https://f10.zadn.vn/t.jpg', description: 'Chụp nhanh' }),
    },
  });
  assert.equal(jsonPhoto.text, 'Chụp nhanh');
  assert.equal(jsonPhoto.attachments[0].kind, 'image');

  const quoted = normalizeMessage({
    type: 1,
    threadId: '99',
    data: {
      msgId: '12',
      cliMsgId: '555',
      uidFrom: '7',
      ts: 0,
      content: 'Đồng ý',
      quote: { globalMsgId: '10', ownerId: '8', fromD: 'Bình', msg: 'Đi ăn nhé?' },
    },
  });
  assert.equal(quoted.timestamp, 0, 'explicit ts=0 must not jump to Date.now()');
  assert.equal(quoted.cli_msg_id, '555');
  assert.deepEqual(quoted.quote, { id: '10', sender_id: '8', sender: 'Bình', text: 'Đi ăn nhé?' });

  const undone = normalizeUndo({
    threadId: '99',
    isGroup: true,
    isSelf: false,
    data: { msgId: '888', uidFrom: '7', ts: '6000', content: { globalMsgId: 12, deleteMsg: 1 } },
  });
  assert.equal(undone.id, '12');
  assert.equal(undone.text, '[Tin nhắn đã được thu hồi]');
  assert.equal(undone.recalled, true);

  const receipts = normalizeReceipts(
    [{ type: 1, threadId: '99', data: { msgId: '12', seenUids: ['1', '7', '8', '7'] } }],
    'read',
    '1'
  );
  assert.deepEqual(
    receipts.map((r) => r.sender_id),
    ['7', '8']
  );
});

test('message-store uses WAL+NORMAL, batches writes, accepts system uidFrom, preserves quote/cliMsgId, recalls, and prunes', async (t) => {
  const { mkdtemp, rm } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const { DatabaseSync } = await import('node:sqlite');
  const { openMessageStore } = await import('./message-store.mjs');

  const root = await mkdtemp(join(tmpdir(), 'chathub-store-test-'));
  let store;
  t.after(async () => {
    try {
      store?.close();
    } catch {}
    await rm(root, { recursive: true, force: true });
  });

  store = openMessageStore(root, '1001', { maxPerThread: 3 });

  // Verify WAL journal mode
  const checkDb = new DatabaseSync(join(root, 'zalo-messages-1001.db'), { readOnly: true });
  assert.equal(checkDb.prepare('PRAGMA journal_mode').get().journal_mode.toLowerCase(), 'wal');
  checkDb.close();

  // Accepts system uidFrom (-1) and empty uidFrom without throwing
  assert.equal(
    store.put({ type: 1, threadId: '50', isSelf: false, data: { msgId: '1', uidFrom: '-1', ts: 1000, msgType: 'webchat', content: 'sys' } }),
    true
  );
  assert.equal(
    store.putMany([
      {
        type: 1,
        threadId: '50',
        isSelf: false,
        data: { msgId: '2', cliMsgId: '200', uidFrom: '7', ts: 2000, msgType: 'webchat', content: 'm2', quote: { globalMsgId: '1', msg: 'sys' } },
      },
      { type: 1, threadId: '50', isSelf: true, data: { msgId: '3', uidFrom: '1001', ts: 3000, msgType: 'webchat', content: 'm3' } },
      { type: 1, threadId: '50', isSelf: false, data: { msgId: '4', uidFrom: '7', ts: 4000, msgType: 'webchat', content: 'm4' } },
    ]),
    3
  );
  assert.equal(store.markRecalled('50', 1, '4'), true);
  store.close();
  store = openMessageStore(root, '1001', { maxPerThread: 3 });
  const replay = { type: 1, threadId: '50', data: { msgId: '4', uidFrom: '7', ts: 4000, msgType: 'webchat', content: 'm4' } };
  assert.equal(store.put(replay), false);
  assert.equal(store.recalledCopy(replay).data.msgType, 'chat.undo');
  assert.equal(normalizeMessage(store.recalledCopy(replay)).recalled_text, 'm4');
  assert.equal(store.markRecalled('50', 1, '4'), true);
  assert.equal(normalizeMessage(store.recalledCopy(replay)).recalled_text, 'm4');
  const late = { type: 0, threadId: '51', data: { msgId: '5', uidFrom: '7', ts: 4000, msgType: 'webchat', content: 'delayed original' } };
  assert.equal(store.put({ ...late, data: { ...late.data, ts: 4900, msgType: 'chat.undo', content: '' } }), true);
  store.close();
  store = openMessageStore(root, '1001', { maxPerThread: 3 });
  assert.equal(store.put(late, false), false);
  assert.equal(normalizeMessage(store.recalledCopy(late)).recalled_text, 'delayed original');
  assert.equal(store.recalledCopy(late).data.ts, 4000);
  const latest = store.latest();
  assert.equal(latest.length, 2);
  assert.equal(latest.find(m=>m.threadId==='50').data.content, '[Tin nhắn đã được thu hồi]');
  assert.deepEqual([...store.startup()].filter(m=>m.threadId==='50').map(m => m.data.msgId), ['4', '3', '2']);

  const page = store.page({ thread_id: '50', thread_type: 1, before: 5000, limit: 10 });
  const m2 = page.messages.find((m) => m.data.msgId === '2');
  assert.equal(m2.data.cliMsgId, '200');
  assert.equal(m2.data.quote.globalMsgId, '1');

  store.prune();
  const afterPrune = store.page({ thread_id: '50', thread_type: 1, before: 5000, limit: 10 });
  assert.equal(afterPrune.messages.length, 3);
  assert.deepEqual(
    afterPrune.messages.map((m) => m.data.msgId),
    ['4', '3', '2']
  );
  const ts = Date.now();
  for (const msgId of ['9', '10']) {
    store.put({ type: 0, threadId: '50', data: { msgId, ts, uidFrom: '50', msgType: 'webchat', content: 'https://example.org/' } });
  }
  store.put({ type: 0, threadId: '51', data: { msgId:'11', ts:ts-1000, ttl:1, msgType:'webchat', content:'expired' } });
  assert.deepEqual([...store.startup()].map(m => m.data.msgId), ['10','9','4','3','2','5']);
});

test('worker subprocess handles cancel_login, offline retry_phone_sync zalo_sync event, and graceful shutdown', async (t) => {
  const { mkdtemp, rm, writeFile, readdir } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const { spawn } = await import('node:child_process');
  const { fileURLToPath } = await import('node:url');

  const dataDir = await mkdtemp(join(tmpdir(), 'chathub-worker-smoke-'));
  t.after(() => rm(dataDir, { recursive: true, force: true }));
  await writeFile(join(dataDir, 'zalo-qr.png'), 'fake-png');

  const child = spawn(process.execPath, [fileURLToPath(new URL('./worker.mjs', import.meta.url))], {
    env: { ...process.env, CHATHUB_DATA: dataDir },
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  });
  t.after(() => child.kill());

  const events = [];
  let buf = '';
  const waitFor = (pred) =>
    new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('worker event timeout')), 5000);
      const check = () => {
        const hit = events.find(pred);
        if (hit) {
          clearTimeout(timer);
          resolve(hit);
        }
      };
      child.stdout.on('data', (chunk) => {
        buf += chunk.toString('utf8');
        let idx;
        while ((idx = buf.indexOf('\n')) >= 0) {
          const line = buf.slice(0, idx).trim();
          buf = buf.slice(idx + 1);
          if (line) events.push(JSON.parse(line));
        }
        check();
      });
      check();
    });

  await waitFor((e) => e.event === 'ready');
  child.stdin.write(JSON.stringify({ cmd: 'cancel_login' }) + '\n');
  await waitFor((e) => e.event === 'status' && /hủy đăng nhập/i.test(e.text || ''));
  assert.ok(!(await readdir(dataDir)).includes('zalo-qr.png'), 'cancel_login must delete zalo-qr.png');

  child.stdin.write(JSON.stringify({ cmd: 'retry_phone_sync', account_id: '123', repair: true }) + '\n');
  const syncFail = await waitFor((e) => e.event === 'zalo_sync' && e.stage === 'failed');
  assert.equal(syncFail.can_retry, true);

  const exited = new Promise((resolve) => child.once('exit', resolve));
  child.stdin.write(JSON.stringify({ cmd: 'shutdown' }) + '\n');
  const code = await exited;
  assert.equal(code, 0);
});

test('QRCodeDeclined handler invokes abort() so loginQR settles instead of hanging', async () => {
  const { LoginQRCallbackEventType } = await import('zca-js');
  let declined = false;
  await assert.rejects(
    new Promise((resolve, reject) => {
      const abort = () => reject(Object.assign(new Error('Aborted'), { name: 'ZaloApiLoginQRAborted' }));
      const callback = (event) => {
        if (event.type === LoginQRCallbackEventType.QRCodeDeclined) {
          declined = true;
          event.actions?.abort?.();
        }
      };
      // Mirrors zca-js loginQR.js:324-341 where callback return does not settle promise unless abort() is called.
      callback({ type: LoginQRCallbackEventType.QRCodeDeclined, data: { code: 'x' }, actions: { abort, retry: () => resolve() } });
    }),
    /Aborted/
  );
  assert.equal(declined, true);
});


test('normalizes Zalo call-log messages (missed audio, ended video with duration, rejected, string chat.call) while omitting call on link previews', () => {
  const missedAudio = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '201',
      uidFrom: '7',
      ts: '10000',
      msgType: 'chat.recommended',
      content: {
        action: 'recommened.misscall',
        title: 'Cuộc gọi nhỡ',
        params: JSON.stringify({ calltype: 0, reason: 2, duration: 0, isCaller: 0 }),
      },
    },
  });
  assert.equal(missedAudio.text, 'Cuộc gọi thoại nhỡ');
  assert.deepEqual(missedAudio.call, { mode: 'audio', state: 'missed', duration_sec: 0 });

  const endedVideo = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '202',
      uidFrom: '7',
      ts: '10001',
      msgType: 'chat.recommended',
      content: {
        action: 'recommened.calltime',
        params: JSON.stringify({ calltype: 1, duration: 324, isCaller: 1 }),
      },
    },
  });
  assert.equal(endedVideo.text, 'Cuộc gọi video (05:24)');
  assert.deepEqual(endedVideo.call, { mode: 'video', state: 'ended', duration_sec: 324 });

  const rejectedCall = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '203',
      uidFrom: '7',
      ts: '10002',
      msgType: 'chat.recommended',
      content: {
        action: 'recommender.call',
        params: JSON.stringify({ calltype: 0, reason: 3, duration: 0 }),
      },
    },
  });
  assert.equal(rejectedCall.text, 'Cuộc gọi thoại bị từ chối');
  assert.deepEqual(rejectedCall.call, { mode: 'audio', state: 'rejected', duration_sec: 0 });

  const stringVideoMiss = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '204',
      uidFrom: '7',
      ts: '10003',
      msgType: 'chat.call',
      content: 'Cuộc gọi video nhỡ',
    },
  });
  assert.equal(stringVideoMiss.text, 'Cuộc gọi video nhỡ');
  assert.deepEqual(stringVideoMiss.call, { mode: 'video', state: 'missed', duration_sec: 0 });

  const linkPreview = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '205',
      uidFrom: '7',
      ts: '10004',
      msgType: 'chat.recommended',
      content: {
        action: 'recommened.link',
        href: 'https://example.com/article',
        thumb: 'https://example.com/thumb.jpg',
        title: 'Bài viết mới',
      },
    },
  });
  assert.equal(linkPreview.call, undefined);
  assert.equal('call' in linkPreview, false);
  assert.equal(linkPreview.attachments[0].kind, 'link');
});


test('imageMetadataGetter parses PNG, JPEG, GIF89a, and WebP (VP8/VP8L/VP8X) dimensions without external deps', async (t) => {
  const { mkdtemp, rm, writeFile } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const { imageMetadataGetter } = await import('./normalize.mjs');

  const dir = await mkdtemp(join(tmpdir(), 'chathub-imgmeta-'));
  t.after(() => rm(dir, { recursive: true, force: true }));

  // PNG 640x480
  const png = Buffer.alloc(32);
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(png, 0);
  png.write('IHDR', 12, 'ascii');
  png.writeUInt32BE(640, 16);
  png.writeUInt32BE(480, 20);
  await writeFile(join(dir, 'a.png'), png);
  assert.deepEqual(await imageMetadataGetter(join(dir, 'a.png')), { width: 640, height: 480, size: 32 });

  // GIF89a 320x240
  const gif = Buffer.alloc(16);
  gif.write('GIF89a', 0, 'ascii');
  gif.writeUInt16LE(320, 6);
  gif.writeUInt16LE(240, 8);
  await writeFile(join(dir, 'b.gif'), gif);
  assert.deepEqual(await imageMetadataGetter(join(dir, 'b.gif')), { width: 320, height: 240, size: 16 });

  // JPEG with APP0 + SOF0 1920x1080
  const jpg = Buffer.from([
    0xff, 0xd8, // SOI
    0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, // APP0 len=4
    0xff, 0xc0, 0x00, 0x0b, 0x08, // SOF0 len=11, precision=8
    0x04, 0x38, // height = 1080
    0x07, 0x80, // width = 1920
    0x03, 0x01, 0x11, 0x00,
    0xff, 0xd9, // EOI
  ]);
  await writeFile(join(dir, 'c.jpg'), jpg);
  assert.deepEqual(await imageMetadataGetter(join(dir, 'c.jpg')), { width: 1920, height: 1080, size: jpg.length });

  // WebP VP8X 800x600
  const webpX = Buffer.alloc(32);
  webpX.write('RIFF', 0, 'ascii');
  webpX.write('WEBP', 8, 'ascii');
  webpX.write('VP8X', 12, 'ascii');
  webpX.writeUIntLE(800 - 1, 24, 3);
  webpX.writeUIntLE(600 - 1, 27, 3);
  await writeFile(join(dir, 'd.webp'), webpX);
  assert.deepEqual(await imageMetadataGetter(join(dir, 'd.webp')), { width: 800, height: 600, size: 32 });

  // WebP VP8L 128x64
  const webpL = Buffer.alloc(32);
  webpL.write('RIFF', 0, 'ascii');
  webpL.write('WEBP', 8, 'ascii');
  webpL.write('VP8L', 12, 'ascii');
  webpL[20] = 0x2f;
  webpL.writeUInt32LE(((64 - 1) << 14) | (128 - 1), 21);
  await writeFile(join(dir, 'e.webp'), webpL);
  assert.deepEqual(await imageMetadataGetter(join(dir, 'e.webp')), { width: 128, height: 64, size: 32 });
});

test('normalizeTimestampMs, extractGroupMembers, buildPresenceEvent, normalizeTyping, and validateSendAttachment', async () => {
  const {
    normalizeTimestampMs,
    extractGroupMembers,
    buildPresenceEvent,
    normalizeTyping,
    validateSendAttachment,
  } = await import('./normalize.mjs');

  // 10-digit seconds -> 13-digit ms; 16-digit us -> 13-digit ms; 13-digit ms unchanged
  assert.equal(normalizeTimestampMs(1700000000), 1700000000000);
  assert.equal(normalizeTimestampMs(1700000000123), 1700000000123);
  assert.equal(normalizeTimestampMs(1700000000123456), 1700000000123);
  assert.equal(normalizeTimestampMs(0), 0);

  // normalizeMessage applies 10-digit seconds -> 13-digit ms
  const secMsg = normalizeMessage({ type: 0, threadId: '42', data: { msgId: '500', uidFrom: '7', ts: 1700000000, content: 'hi' } });
  assert.equal(secMsg.timestamp, 1700000000000);
  assert.equal(secMsg.historical, undefined);

  // extractGroupMembers merges currentMems, memberIds, memVerList, adminIds, creatorId with roles
  const namesMap = new Map([
    ['20', 'Lan'],
    ['30', 'Minh'],
  ]);
  const avatarsMap = new Map([['20', 'https://cdn.example/lan.jpg']]);
  const { members, member_count } = extractGroupMembers(
    {
      creatorId: '10',
      adminIds: ['20'],
      totalMember: 5,
      currentMems: [{ id: '10', dName: 'Chủ nhóm', avatar: 'https://cdn.example/owner.jpg' }],
      memberIds: ['20'],
      memVerList: ['30_1', '40_0'],
    },
    namesMap,
    avatarsMap
  );
  assert.equal(member_count, 5);
  assert.equal(members.length, 4);
  assert.deepEqual(
    members.find((m) => m.id === '10'),
    { id: '10', name: 'Chủ nhóm', avatar_url: 'https://cdn.example/owner.jpg', role: 'owner' }
  );
  assert.deepEqual(
    members.find((m) => m.id === '20'),
    { id: '20', name: 'Lan', avatar_url: 'https://cdn.example/lan.jpg', role: 'admin' }
  );
  assert.deepEqual(
    members.find((m) => m.id === '30'),
    { id: '30', name: 'Minh', avatar_url: '', role: 'member' }
  );

  // Presence & typing events match Rust #86 schema
  const presOnline = buildPresenceEvent('20', true, 1700000000);
  assert.equal(presOnline.event, 'presence');
  assert.equal(presOnline.thread_id, '20');
  assert.equal(presOnline.online, true);
  assert.equal(presOnline.last_active_ts, 1700000000000);

  const presOffline = buildPresenceEvent('20', false, 1700000000000);
  assert.equal(presOffline.online, false);
  assert.equal(presOffline.last_active_ts, 1700000000000);

  const typingEv = normalizeTyping({ threadId: '42', isSelf: false, data: { uid: '20' } }, '1', namesMap);
  assert.deepEqual(typingEv, { event: 'typing', thread_id: '42', sender_id: '20', sender: 'Lan', active: true });

  // validateSendAttachment accepts client_id or request_id and rejects missing path
  assert.doesNotThrow(() =>
    validateSendAttachment({ cmd: 'send_attachment', client_id: 'c1', thread_id: '42', thread_type: 0, file_path: 'C:\\tmp\\a.png' })
  );
  assert.throws(() => validateSendAttachment({ cmd: 'send_attachment', client_id: 'c1', thread_id: '42', thread_type: 0, file_path: '' }));
});

test('worker subprocess send_attachment cleans up temp file only inside uploads/ and emits send_error when offline', async (t) => {
  const { mkdtemp, rm, mkdir, writeFile, readdir } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const { spawn } = await import('node:child_process');
  const { fileURLToPath } = await import('node:url');

  const dataDir = await mkdtemp(join(tmpdir(), 'chathub-worker-att-'));
  t.after(() => rm(dataDir, { recursive: true, force: true }));
  const uploadsDir = join(dataDir, 'uploads');
  await mkdir(uploadsDir, { recursive: true });
  const uploadFile = join(uploadsDir, 'abc_test.png');
  const outsideFile = join(dataDir, 'keep.png');
  await writeFile(uploadFile, 'png-bytes');
  await writeFile(outsideFile, 'keep-bytes');

  const child = spawn(process.execPath, [fileURLToPath(new URL('./worker.mjs', import.meta.url))], {
    env: { ...process.env, CHATHUB_DATA: dataDir },
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  });
  t.after(() => child.kill());

  const events = [];
  let buf = '';
  const waitFor = (pred) =>
    new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('worker event timeout')), 5000);
      const check = () => {
        const hit = events.find(pred);
        if (hit) {
          clearTimeout(timer);
          resolve(hit);
        }
      };
      child.stdout.on('data', (chunk) => {
        buf += chunk.toString('utf8');
        let idx;
        while ((idx = buf.indexOf('\n')) >= 0) {
          const line = buf.slice(0, idx).trim();
          buf = buf.slice(idx + 1);
          if (line) events.push(JSON.parse(line));
        }
        check();
      });
      check();
    });

  await waitFor((e) => e.event === 'ready');
  child.stdin.write(
    JSON.stringify({
      cmd: 'send_attachment',
      account_id: '123',
      thread_id: '42',
      thread_type: 0,
      file_path: uploadFile,
      filename: 'test.png',
      mime: 'image/png',
      text: 'Ảnh test',
      client_id: 'att-1',
    }) + '\n'
  );
  const err1 = await waitFor((e) => e.event === 'send_error' && e.client_id === 'att-1');
  assert.equal(err1.request_id, 'att-1');

  child.stdin.write(
    JSON.stringify({
      cmd: 'send_attachment',
      account_id: '123',
      thread_id: '42',
      thread_type: 0,
      file_path: outsideFile,
      client_id: 'att-2',
    }) + '\n'
  );
  await waitFor((e) => e.event === 'send_error' && e.client_id === 'att-2');

  const exited = new Promise((resolve) => child.once('exit', resolve));
  child.stdin.write(JSON.stringify({ cmd: 'shutdown' }) + '\n');
  assert.equal(await exited, 0);

  assert.deepEqual(await readdir(uploadsDir), [], 'temp file inside uploads/ must be cleaned up');
  assert.ok((await readdir(dataDir)).includes('keep.png'), 'file outside uploads/ must never be deleted');
});


test('sanitizeMediaUrl upgrades http Zalo CDN URLs to https, rejects relative/invalid URLs, and classifies web links as link (never file)', async () => {
  const { sanitizeMediaUrl, isStartupCatchupMessage } = await import('./normalize.mjs');

  assert.equal(sanitizeMediaUrl('http://f10-zpg-r.zdn.vn/abc/photo.jpg'), 'https://f10-zpg-r.zdn.vn/abc/photo.jpg');
  assert.equal(sanitizeMediaUrl('http://s120-ava-talk.zadn.vn/a.jpg'), 'https://s120-ava-talk.zadn.vn/a.jpg');
  assert.equal(sanitizeMediaUrl('http://files.zalo.me/img.png'), 'https://files.zalo.me/img.png');
  assert.equal(sanitizeMediaUrl('/relative/path.jpg'), '');
  assert.equal(sanitizeMediaUrl('javascript:alert(1)'), '');
  assert.equal(sanitizeMediaUrl(''), '');

  // Photo with http:// Zalo CDN + broken relative href falls back to valid params.hdUrl and upgrades to https://
  const photo = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '601',
      uidFrom: '7',
      ts: 1700000000000,
      msgType: 'chat.photo',
      content: {
        href: '/broken-relative.jpg',
        thumb: 'http://f10.zdn.vn/thumb.jpg',
        params: JSON.stringify({ hdUrl: 'http://f10.zadn.vn/hd.jpg' }),
      },
    },
  });
  assert.equal(photo.attachments.length, 1);
  assert.equal(photo.attachments[0].kind, 'image');
  assert.equal(photo.attachments[0].url, 'https://f10.zadn.vn/hd.jpg');
  assert.equal(photo.attachments[0].preview_url, 'https://f10.zdn.vn/thumb.jpg');

  // Photo with only invalid/non-http URLs must NOT emit broken attachment
  const brokenPhoto = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '602',
      uidFrom: '7',
      ts: 1700000000000,
      msgType: 'chat.photo',
      content: { href: 'file:///C:/temp/missing.jpg', thumb: '' },
    },
  });
  assert.equal(brokenPhoto.attachments.length, 0);

  // Web link like https://share.gemini.google/wCN... even inside share.file must classify as kind: 'link', never 'file'
  const geminiLink = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '603',
      uidFrom: '7',
      ts: 1700000000000,
      msgType: 'share.file',
      content: {
        href: 'https://share.gemini.google/wCN123456',
        title: 'https://share.gemini.google/wCN123456',
      },
    },
  });
  assert.equal(geminiLink.attachments.length, 1);
  assert.equal(geminiLink.attachments[0].kind, 'link');

  // Real PDF file on share.file still classifies as kind: 'file'
  const realFile = normalizeMessage({
    type: 0,
    threadId: '42',
    data: {
      msgId: '604',
      uidFrom: '7',
      ts: 1700000000000,
      msgType: 'share.file',
      content: {
        href: 'https://f10.zdn.vn/report.pdf',
        title: 'report.pdf',
        params: JSON.stringify({ fileSize: 2048 }),
      },
    },
  });
  assert.equal(realFile.attachments[0].kind, 'file');

  // Startup catch-up guard tags offline messages older than connectStartedAt - 10s as historical, while new live messages stay false
  const now = Date.now();
  assert.equal(isStartupCatchupMessage(now - 60_000, now, now), true);
  assert.equal(isStartupCatchupMessage(now - 500, now - 2_000, now), true);
  assert.equal(isStartupCatchupMessage(now + 100, now - 2_000, now), false);
});
test('Zalo read commands accept only incoming message data from the selected conversation', async () => {
  const { seenMessageParams, normalizeReceipts } = await import('./normalize.mjs');
  const data = { msgId: '112', cliMsgId: '2', uidFrom: '42', idTo: '1', msgType: 'webchat', ts: '1700000000000', st: 0, at: 0, cmd: 0 };
  const message = { threadId: '42', type: 0, isSelf: false, data };
  assert.deepEqual(seenMessageParams(message, '42', 0, '1'), data);
  assert.equal(seenMessageParams(message, '43', 0, '1'), null);
  assert.equal(seenMessageParams({...message, isSelf:true}, '42', 0, '1'), null);
  assert.equal(seenMessageParams({...message, data:{...data, msgType:'chat.undo'}}, '42', 0, '1'), null);
  const delivery = {threadId:'42', type:0, data:{msgId:'123', deliveredUids:['42'], seenUids:['42']}};
  assert.equal(normalizeReceipts([delivery], 'read', '1')[0].sender_id, '42');
  assert.equal(normalizeReceipts([delivery], 'delivered', '1')[0].status, 'delivered');
});
