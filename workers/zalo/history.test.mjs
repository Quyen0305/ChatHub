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

test('gallery accepts older photos beside a system row and stops on a repeated final boundary',async()=>{
  const f=fixture((type,cursor)=>cursor==='80' ? [msg('g',80,800)] :
    [msg('g',90,900),msg('g',0,890),msg('g',80,800)]);
  const request={thread_id:'g',thread_type:1,before:900,request_id:'media-paging',cursor:'server:90'};
  await f.history.load(request);
  assert.deepEqual(f.messages.map(x=>x.m.data.msgId),['80']);
  assert.equal(f.results.at(-1).cursor,'server:80');
  await f.history.load({...request,cursor:'server:80'});
  assert.equal(f.results.at(-1).has_more,false);
  assert.equal(f.results.at(-1).error,undefined);
  assert.equal(f.messages.length,1);
  f.history.close();
});

test('switching Zalo galleries shares the account page and reconnect invalidates it',async()=>{
  const f=fixture(()=>[msg('a',30,300),msg('b',20,200)]);
  const load=(id)=>f.history.load({thread_id:id,thread_type:1,before:4000,request_id:'media-'+id});
  await load('a');
  await load('b');
  assert.deepEqual(f.requests,[[1,null]]);
  assert.deepEqual(f.messages.map(x=>[x.m.threadId,x.page.request_id]),[['a','media-a'],['b','media-b']]);
  f.listener.emit('disconnected');
  await load('a');
  assert.equal(f.requests.length,2);
  f.history.close();
});

test('a new gallery waits for the outstanding response and ignores the released gallery',async()=>{
  const f=fixture(()=>[msg('a',30,300),msg('b',20,200)]);
  const load=id=>f.history.load({thread_id:id,thread_type:1,before:4000,request_id:'media-'+id});
  const a=load('a');
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(f.requests.length,1);
  await Promise.all([a,load('b')]);
  assert.equal(f.requests.length,1);
  assert.deepEqual(f.messages.map(x=>x.m.threadId),['b']);
  assert.equal(f.results.at(-1).error,undefined);
  f.history.close();
});

test('gallery scans the server independently of full local pages and ignores unrelated chats',async()=>{
  const rows=Array.from({length:101},(_,i)=>msg('g',300-i,3000-i));
  const archive={page:async c=>{
    const remaining=rows.filter(m=>m.data.ts<c.before);
    return {messages:remaining.slice(0,100),has_more:remaining.length>100};
  }};
  const f=fixture((type,cursor)=>cursor===null?[msg('other',360,3500)]:cursor==='360'?
    [msg('g',330,3300)]:cursor==='330'?[msg('g',1,10)]:[],{archive:()=>archive});
  let c={thread_id:'g',thread_type:1,before:4000,request_id:'media-test'};
  for(let i=0;i<5;i++){
    await f.history.load(c);
    const result=f.results.at(-1);
    assert.equal(result.error,undefined);
    assert.equal(result.has_more,i!==4);
    c={...c,...result};
  }
  assert.deepEqual(f.requests,[[1,null],[1,'360'],[1,'330'],[1,'1']]);
  assert.equal(f.messages.length,103);
  assert.ok(f.messages.every(x=>x.page?.request_id==='media-test' && x.m.threadId==='g'));
  assert.deepEqual(f.messages.slice(-3).map(x=>x.m.data.msgId),['200','330','1']);
  f.history.close();
});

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


test('local-first fast path serves 100 cached/phone messages without stalling on server round-trips and preserves cursor', async () => {
  const archive = {
    page: async () => ({
      messages: Array.from({ length: 100 }, (_, i) => msg('g', 300 - i, 3000 - i)),
      has_more: true,
    }),
  };
  const f = fixture(() => [msg('other', 90, 900)], { archive: () => archive });
  f.listener.emit('cipher_key', 'fixture');
  await f.history.ready();
  const reqsBefore = f.requests.length;
  await f.history.load({ thread_id: 'g', thread_type: 1, before: 4000, cursor: '500', request_id: 'local-fast' });
  assert.equal(f.requests.length, reqsBefore, 'full local page must not trigger server scan');
  assert.equal(f.messages.filter((x) => x.page?.request_id === 'local-fast').length, 100);
  assert.equal(f.results.at(-1).cursor, '500');
  assert.equal(f.results.at(-1).before, 2901);
  assert.equal(f.results.at(-1).has_more, true);
  f.history.close();
});

test('abandoned stream recovers after cooldown instead of permanently breaking paging', async () => {
  let dropNext = false;
  const f = fixture((type, cursor) => (cursor === null ? [msg('g', 80, 800)] : []), {
    timeoutMs: 25,
    abandonCooldownMs: 45,
  });
  const origReq = f.listener.requestOldMessages;
  f.listener.requestOldMessages = (type, cursor) => {
    if (dropNext) return;
    origReq(type, cursor);
  };
  f.listener.emit('cipher_key', 'fixture');
  await f.history.ready();
  dropNext = true;
  await f.history.load({ thread_id: 'g', thread_type: 1, before: 750, request_id: 't1' });
  assert.ok(f.results.at(-1).error);
  dropNext = false;
  // Immediate retry during cooldown is rejected.
  await f.history.load({ thread_id: 'g', thread_type: 1, before: 750, request_id: 't2' });
  assert.ok(f.results.at(-1).error);
  // After cooldown expires, paging succeeds cleanly.
  await new Promise((r) => setTimeout(r, 55));
  await f.history.load({ thread_id: 'g', thread_type: 1, before: 850, request_id: 't3' });
  assert.ok(!f.results.at(-1).error);
  assert.equal(f.messages.find((x) => x.page?.request_id === 't3').m.data.msgId, '80');
  f.history.close();
});

test('forward scan (newer: true) preserves same-timestamp ties, deduplicates, and marks has_more false when exhausted', async () => {
  const f = fixture((type, cursor) => {
    if (cursor === null) return [msg('g', 96, 900), msg('g', 95, 900)];
    if (cursor === '95') return [msg('g', 95, 900), msg('g', 94, 900), msg('g', 90, 800)];
    return [];
  });
  f.listener.emit('cipher_key', 'fixture');
  await f.history.ready();
  await f.history.load({ thread_id: 'g', thread_type: 1, before: 900, reference_id: '94', newer: true, request_id: 'fwd' });
  const delivered = f.messages.filter((x) => x.page?.request_id === 'fwd').map((x) => x.m.data.msgId);
  assert.deepEqual(delivered, ['95', '96']);
  assert.equal(f.results.at(-1).has_more, false);
  f.history.close();
});

test('failed openGroup retries on subsequent open and safely handles null groupMsgs', async () => {
  let calls = 0;
  const listener = new EventEmitter();
  listener.requestOldMessages = (type) => queueMicrotask(() => listener.emit('old_messages', [], type));
  listener.requestOldReactions = () => {};
  const received = [];
  const api = {
    listener,
    getGroupChatHistory: async (id) => {
      calls++;
      if (calls === 1) throw new Error('temporary network error');
      if (calls === 2) return { groupMsgs: null };
      return { groupMsgs: [msg(id, 101, 1000)] };
    },
  };
  const { attachHistory } = await import('./history.mjs');
  const h = attachHistory(api, (m) => received.push(m), () => {});
  await h.openGroup('g1'); // fails -> NOT locked in opened
  assert.equal(calls, 1);
  await h.openGroup('g1'); // retries -> handles null groupMsgs safely and marks opened
  assert.equal(calls, 2);
  await h.openGroup('g1'); // already opened -> skipped
  assert.equal(calls, 2);
  await h.openGroup('g2'); // succeeds with real message
  assert.equal(calls, 3);
  assert.equal(received[0].data.msgId, '101');
  h.close();
});

test('bounded reconnect catch-up backfill runs after disconnect gap', async () => {
  let batch = 0;
  const f = fixture(
    (type) => {
      batch++;
      return [msg(type === 1 ? 'g' : 'u', 100 + batch, 1000 + batch, type)];
    },
    { reconnectBackfillMs: 15, reconnectBackfillCooldownMs: 15 }
  );
  f.listener.emit('cipher_key', 'k1');
  await f.history.ready();
  assert.equal(f.requests.length, 2);
  f.listener.emit('disconnected');
  await new Promise((r) => setTimeout(r, 25));
  f.listener.emit('cipher_key', 'k2');
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(f.requests.length, 4, 'reconnect after real gap should fetch 1 catch-up page per stream');
  f.history.close();
});


test('forward scan (newer: true) keeps scanning across multiple pages of same-timestamp ties until reference_id is passed', async () => {
  const f = fixture((type, cursor) => {
    if (cursor === null) return [msg('g', 14, 900), msg('g', 13, 900)];
    if (cursor === '13') return [msg('g', 12, 900), msg('g', 11, 900), msg('g', 10, 900)];
    return [];
  });
  f.listener.emit('cipher_key', 'fixture');
  await f.history.ready();
  await f.history.load({ thread_id: 'g', thread_type: 1, before: 900, reference_id: '10', newer: true, request_id: 'tie-span' });
  const delivered = f.messages.filter((x) => x.page?.request_id === 'tie-span').map((x) => x.m.data.msgId);
  assert.deepEqual(delivered, ['11', '12', '13', '14']);
  assert.equal(f.results.at(-1).has_more, false);
  f.history.close();
});
