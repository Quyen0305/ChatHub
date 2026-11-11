import {test} from 'node:test';
import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import {attachHistory} from './history.mjs';

function fixture(pages,options={}) {
  const listener=new EventEmitter(), requests=[], messages=[], results=[];
  listener.requestOldMessages=(type,cursor)=>{requests.push([type,cursor]);queueMicrotask(()=>listener.emit('old_messages',pages(type,cursor),type));};
  listener.requestOldReactions=()=>{};
  const api={listener,getGroupChatHistory:async id=>({groupMsgs:[{type:1,threadId:id,data:{msgId:'99',ts:990}}]})};
  const history=attachHistory(api,(m,page)=>messages.push({m,page}),e=>results.push(e),{timeoutMs:100,...options});
  return {listener,history,requests,messages,results};
}
const msg=(thread,id,ts,type=1)=>({threadId:thread,type,data:{msgId:String(id),ts}});

test('cipher key automatically requests personal and group history; selecting group fetches its history',async()=>{
  const f=fixture((type)=>[msg(type===1?'g':'u',type===1?80:90,900,type)]);
  f.listener.emit('cipher_key','fixture');await f.history.ready();
  assert.deepEqual(f.requests,[[0,null],[1,null]]);
  assert.equal(f.messages.length,2);
  await f.history.openGroup('g');assert.equal(f.messages.at(-1).m.data.msgId,'99');
  f.listener.emit('cipher_key','fixture');await f.history.ready();assert.equal(f.requests.length,2);
  f.history.close();
});
test('scrolling older Zalo group scans past other groups and continues real message ID cursor',async()=>{
  const f=fixture((type,cursor)=>cursor===null?[msg('other',90,900)]:cursor==='90'?[msg('g',80,800)]:cursor==='80'?[msg('g',70,700)]:[]);
  f.listener.emit('cipher_key','fixture');await f.history.ready();
  await f.history.load({thread_id:'g',thread_type:1,before:850,request_id:'one'});
  assert.equal(f.messages.find(x=>x.page?.request_id==='one').m.data.msgId,'80');
  assert.equal(f.results.at(-1).cursor,'80');
  await f.history.load({thread_id:'g',thread_type:1,before:800,cursor:'80',request_id:'two'});
  assert.equal(f.messages.find(x=>x.page?.request_id==='two').m.data.msgId,'70');
  await f.history.load({thread_id:'g',thread_type:1,before:700,cursor:'70',request_id:'end'});
  assert.equal(f.results.at(-1).has_more,false);
  f.history.close();
});
test('stalled cursor reports error without repeating initial sync on reconnect',async()=>{
  const f=fixture(()=>[msg('g',90,900)]);
  f.listener.emit('cipher_key','fixture');await f.history.ready();
  await f.history.load({thread_id:'g',thread_type:1,before:800,cursor:'90',request_id:'stuck'});
  assert.ok(f.results.at(-1).error);
  const count=f.requests.length;
  f.listener.emit('disconnected');f.listener.emit('cipher_key','fixture');await f.history.ready();
  assert.equal(f.requests.length,count);f.history.close();
});

test('group seed runs once per login including reconnect; new login can seed again',async()=>{
  for(let login=0;login<2;login++) {
    const f=fixture(()=>[]);
    f.listener.emit('cipher_key','fixture');await f.history.ready();
    await f.history.openGroup('g');
    f.listener.emit('disconnected');f.listener.emit('cipher_key','fixture');await f.history.ready();
    await f.history.openGroup('g');
    assert.equal(f.messages.filter(x=>x.m.data.msgId==='99').length,1);
    assert.deepEqual(f.requests,[[0,null],[1,null]]);f.history.close();
  }
});
test('sparse groups retain scan progress across bounded chunks instead of restarting newest',async()=>{
  const f=fixture((type,cursor)=>{
    const id=cursor===null?1000:Number(cursor)-1;
    return [msg(id===899?'g':'other',id,id*10,type)];
  });
  f.listener.emit('cipher_key','fixture');await f.history.ready();
  await f.history.load({thread_id:'g',thread_type:1,before:9999,request_id:'scan'});
  const progress=f.results.at(-1);assert.equal(progress.cursor,'901');assert.equal(progress.has_more,true);assert.ok(!progress.error);
  await f.history.load({thread_id:'g',thread_type:1,before:9999,cursor:progress.cursor,request_id:'found'});
  assert.equal(f.messages.find(x=>x.page?.request_id==='found').m.data.msgId,'899');f.history.close();
});

test('scroll merges phone and server messages by time without skipping a truncated server page',async()=>{
  const local=[msg('g',85,850),msg('g',75,750),msg('g',65,650)];
  const archive={page:async c=>({messages:local.filter(m=>m.data.ts<c.before),has_more:false})};
  const f=fixture((type,cursor)=>cursor===null?[msg('g',90,900),msg('g',80,800),msg('g',70,700)]:[],{archive:()=>archive});
  f.listener.emit('cipher_key','fixture');await f.history.ready();
  await f.history.load({thread_id:'g',thread_type:1,before:900,reference_id:'90',request_id:'merged'});
  assert.deepEqual(f.messages.filter(x=>x.page?.request_id==='merged').map(x=>x.m.data.msgId),['85','80','75','70','65']);
  assert.equal(f.results.at(-1).before,650);assert.equal(f.results.at(-1).has_more,true);f.history.close();
});

test('more than 100 merged rows preserve unseen server messages on next scroll',async()=>{
  const archive={page:async c=>({messages:Array.from({length:100},(_,i)=>msg('g',300-i,3000-i)),has_more:true})};
  const f=fixture((type,cursor)=>cursor===null?[msg('g',90,900)]:[],{archive:()=>archive});
  f.listener.emit('cipher_key','fixture');await f.history.ready();
  await f.history.load({thread_id:'g',thread_type:1,before:4000,request_id:'merged'});
  assert.equal(f.messages.filter(x=>x.page?.request_id==='merged').length,100);
  assert.equal(f.results.at(-1).cursor,'');assert.equal(f.results.at(-1).before,2901);f.history.close();
});

test('phone history remains readable when server page times out without declaring history exhausted',async()=>{
  const archive={page:async()=>({messages:[msg('g',80,800)],has_more:false})};
  const f=fixture(()=>[],{archive:()=>archive});
  f.listener.emit('cipher_key','fixture');await f.history.ready();
  f.listener.requestOldMessages=()=>{};
  await f.history.load({thread_id:'g',thread_type:1,before:900,request_id:'phone-only'});
  assert.equal(f.messages.filter(x=>x.page?.request_id==='phone-only').length,1);
  assert.equal(f.results.at(-1).has_more,true);assert.ok(!f.results.at(-1).error);f.history.close();
});

test('durable cache merges with phone and server pages; cache survives failed phone read',async()=>{
  for(const broken of [false,true]) {
    const cache={page:()=>({messages:[msg('g',85,850),msg('g',75,750)],has_more:false})};
    const archive={page:async()=>{if(broken)throw new Error('Unreadable archive');return {messages:[msg('g',75,750),msg('g',65,650)],has_more:false};}};
    const f=fixture(()=>[msg('g',80,800)],{cache:()=>cache,archive:()=>archive});
    f.listener.emit('cipher_key','fixture');await f.history.ready();
    await f.history.load({thread_id:'g',thread_type:1,before:900,request_id:'cached'});
    assert.deepEqual(f.messages.filter(x=>x.page?.request_id==='cached').map(x=>x.m.data.msgId),broken?['85','80','75']:['85','80','75','65']);
    assert.ok(!f.results.at(-1).error);f.history.close();
  }
});

test('failed optional cache cannot block verified phone or server history',async()=>{
  let archiveReads=0;
  const f=fixture(()=>[msg('g',80,800)],{cache:()=>{throw new Error('SQLITE_CORRUPT');},archive:()=>({page:async()=>{archiveReads++;return {messages:[msg('g',75,750)],has_more:false};}})});
  f.listener.emit('cipher_key','fixture');await f.history.ready();
  await f.history.load({thread_id:'g',thread_type:1,before:900,request_id:'fallback'});
  assert.equal(archiveReads,1);
  assert.deepEqual(f.messages.filter(x=>x.page?.request_id==='fallback').map(x=>x.m.data.msgId),['80','75']);
  assert.ok(!f.results.at(-1).error);f.history.close();
});
