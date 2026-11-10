import { test } from 'node:test';
import assert from 'node:assert/strict';
import { normalizeMessage, normalizeReaction, validateSend, validateAccount, withDeadline } from './normalize.mjs';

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
