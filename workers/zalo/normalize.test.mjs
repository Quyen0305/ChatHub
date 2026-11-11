import { test } from 'node:test';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';
import { normalizeMessage, normalizeReaction, validateSend, validateAccount, withDeadline } from './normalize.mjs';
import { normalizeTyping, normalizeReceipts, normalizeOnlineFriends } from './normalize.mjs';

test('remote typing ignores own and malformed events', () => {
  assert.equal(normalizeTyping({threadId:'g',data:{uid:'11'}},'11'),null);
  assert.equal(normalizeTyping({data:{uid:'22'}},'11'),null);
  assert.deepEqual(normalizeTyping({threadId:'g',data:{uid:'22'}},'11'),{event:'typing',thread_id:'g',sender_id:'22',active:true});
});
test('receipts use server message ID and other group members even when self is included', () => {
  const group={type:1,threadId:'g',isSelf:true,data:{msgId:'server',realMsgId:'encrypted',seenUids:['11','22'],deliveredUids:['11','22']}};
  assert.deepEqual(normalizeReceipts([group],'read','11'),[{event:'receipt',thread_id:'g',sender_id:'22',status:'read',message_ids:['server']}]);
  assert.equal(normalizeReceipts([{...group,data:{...group.data,seenUids:['11']}}],'read','11').length,0);
  assert.deepEqual(normalizeReceipts([{type:0,threadId:'22',data:{msgId:'m',idTo:'22'}}],'read','11')[0].message_ids,['m']);
  assert.equal(normalizeReceipts([{type:0,threadId:'11',data:{msgId:'m',idTo:'11'}}],'read','11').length,0);
  assert.equal(normalizeReceipts([null,{},group],'bogus','11').length,0);
});
test('bulk online membership is explicit evidence; missing and malformed snapshots stay unknown', () => {
  assert.deepEqual(normalizeOnlineFriends({onlines:[{userId:'22',status:'busy'},{userId:'11'},{userId:'22'}]},'11'),['22']);
  assert.equal(normalizeOnlineFriends({},'11'),null);
  assert.deepEqual(normalizeOnlineFriends({onlines:[]},'11'),[]);
});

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

test('real worker reopens local chats, isolates broken cache and uses one bulk online request', {timeout:15000}, async t => {
  const {mkdtemp,rm,writeFile,readFile}=await import('node:fs/promises'),{tmpdir}=await import('node:os'),{join}=await import('node:path');
  const root=await mkdtemp(join(tmpdir(),'chathub-worker-cache-'));t.after(()=>rm(root,{recursive:true,force:true}));
  for(const mode of ['live','replay','broken-read','corrupt-start']) {
    const replay=mode==='replay',broken=mode==='broken-read'||mode==='corrupt-start';
    if(mode==='corrupt-start')await writeFile(join(root,'zalo-messages-11.db'),'corrupt cache fixture');
    const script=`
      import {Zalo} from 'zca-js';import {EventEmitter} from 'node:events';
      import {DatabaseSync} from 'node:sqlite';
      let failRead=false;const prepare=DatabaseSync.prototype.prepare;DatabaseSync.prototype.prepare=function(sql){if(failRead&&sql.startsWith('SELECT body FROM messages'))throw new Error('SQLITE_CORRUPT');return prepare.call(this,sql);};
      let polls=0;const listener=Object.assign(new EventEmitter(),{start(){
        failRead=${mode==='broken-read'};
        this.emit('connected');this.emit('connected');
        if(!${replay})for(const type of [0,1])this.emit('message',{type,threadId:type?'33':'22',isSelf:false,data:{msgId:'123',uidFrom:'22',dName:'An',ts:Date.now()-1000,msgType:'webchat',content:'Tin giữ lại'}});
        this.emit('typing',{type:0,threadId:'22',data:{uid:'22'}});
        this.emit('seen_messages',[{type:0,threadId:'22',data:{idTo:'22',msgId:'123'}}]);
      },stop(){}});
      Zalo.prototype.login=async()=>({getOwnId:()=> '11',custom(){},listener,
        getFriendOnlines:async()=>{if(++polls>1)throw new Error('Overlapping presence request');await new Promise(r=>setTimeout(r,20));return{onlines:[{userId:'22',status:'custom text'}]};},
        fetchAccountInfo:async()=>null,getUserInfo:async()=>null,
        getGroupChatHistory:async()=>({groupMsgs:[{type:1,threadId:'33',isSelf:false,data:{msgId:'124',uidFrom:'22',ts:Date.now(),content:'Tin từ máy chủ'}}]}),
        getAllFriends:async()=>[{userId:'22',displayName:'An'}],getAllGroups:async()=>({gridVerMap:{}})});
      await import('./worker.mjs');`;
    const child=spawn(process.execPath,['--input-type=module','--eval',script],{cwd:fileURLToPath(new URL('.',import.meta.url)),windowsHide:true,env:{...process.env,CHATHUB_DATA:root}});
    const exited=once(child,'exit'),events=[];t.after(()=>child.kill());
    const lines=createInterface({input:child.stdout});t.after(()=>lines.close());let stderr='';child.stderr.on('data',c=>stderr+=c);
    lines.on('line',line=>{const event=JSON.parse(line);events.push(event);
      if(event.event==='presence')child.stdin.write(JSON.stringify(broken?{cmd:'fetch_history',account_id:'11',thread_id:'33',thread_type:1}:{cmd:'shutdown'})+'\n');
      if(event.event==='message'&&event.id==='124')child.stdin.write(JSON.stringify({cmd:'shutdown'})+'\n');
    });
    child.stdin.write(JSON.stringify({cmd:'resume',session:{}})+'\n');
    const [code]=await exited;assert.equal(code,0,stderr);
    const messages=events.filter(e=>e.event==='message'&&e.id==='123');assert.equal(messages.length,mode==='broken-read'?4:2);
    assert.ok(messages.some(e=>e.thread_type===0)&&messages.some(e=>e.thread_type===1));
    assert.ok(messages.every(e=>e.text==='Tin giữ lại'&&(!replay||e.historical)));
    assert.equal(events.filter(e=>e.event==='presence').length,1);
    assert.ok(events.some(e=>e.event==='typing'));assert.ok(events.some(e=>e.event==='receipt'&&e.status==='read'));
    assert.equal(events.filter(e=>String(e.text).includes('chưa đọc/ghi được')).length,broken?1:0);
    if(broken)assert.ok(events.some(e=>e.id==='124'),'cache failure must not block group history');
    if(mode==='corrupt-start')assert.equal(await readFile(join(root,'zalo-messages-11.db'),'utf8'),'corrupt cache fixture');
  }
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
