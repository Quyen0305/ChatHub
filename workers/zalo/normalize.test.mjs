import { test } from 'node:test';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';
import { normalizeMessage, normalizeReaction, validateSend, validateAccount, withDeadline } from './normalize.mjs';

test('friend online activity never becomes conversation message time', {timeout:5000}, async t => {
  const script = `
    import {Zalo} from 'zca-js';
    import {EventEmitter} from 'node:events';
    Zalo.prototype.login=async()=>({
      getOwnId:()=> '11', custom(){},
      listener:Object.assign(new EventEmitter(),{start(){},stop(){}}),
      fetchAccountInfo:async()=>null,
      getAllFriends:async()=>[{userId:'22',displayName:'Fixture friend',lastActionTime:1794286800000}],
      getAllGroups:async()=>({gridVerMap:{}})
    });
    await import('./worker.mjs');
  `;
  const child=spawn(process.execPath,['--input-type=module','--eval',script],{cwd:fileURLToPath(new URL('.',import.meta.url)),windowsHide:true});
  t.after(()=>child.kill());
  const exited=once(child,'exit'),events=[];
  let stderr='';child.stderr.on('data',chunk=>{stderr+=chunk;});
  const lines=createInterface({input:child.stdout});t.after(()=>lines.close());
  lines.on('line',line=>{
    const event=JSON.parse(line);events.push(event);
    if(event.event==='thread')child.stdin.write(JSON.stringify({cmd:'shutdown'})+'\n');
  });
  child.stdin.write(JSON.stringify({cmd:'resume',session:{}})+'\n');
  const [code]=await exited;
  assert.equal(code,0,stderr);
  const thread=events.find(e=>e.event==='thread');
  assert.ok(thread,'friend metadata must reach host');
  assert.equal(thread.timestamp||0,0,'lastActionTime is presence, not latest sent/received message');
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
