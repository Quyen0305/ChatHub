import {test} from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,rm} from 'node:fs/promises';
import {join} from 'node:path';
import {tmpdir} from 'node:os';
import {openMessageStore} from './message-store.mjs';

test('personal/group messages and metadata survive abrupt exit, deduplicate and stay account scoped',async t=>{
 const root=await mkdtemp(join(tmpdir(),'chathub-messages-'));let store;t.after(async()=>{store?.close();await rm(root,{recursive:true,force:true});});
 const {spawnSync}=await import('node:child_process');
 const script=`import {openMessageStore} from ${JSON.stringify(new URL('./message-store.mjs',import.meta.url).href)};
 const store=openMessageStore(process.argv[1],'11');
 for(const type of [0,1])for(let i=1;i<=130;i++)store.put({type,threadId:'22',isSelf:i%2===0,data:{msgId:String(i),uidFrom:i%2===0?'11':'22',ts:i*1000,content:'Tin '+i}});
 store.putEvent({event:'thread',thread_id:'22',thread_type:1,title:'Nhóm thử'});
 store.putEvent({event:'contact',id:'22',name:'An',avatar_url:'https://example.test/avatar'});
 process.exit(0);`;
 const child=spawnSync(process.execPath,['--input-type=module','--eval',script,root],{windowsHide:true,encoding:'utf8'});
 assert.equal(child.status,0,child.stderr);
 store=openMessageStore(root,'11');
 assert.equal(store.latest().length,2);
 assert.equal(store.events().find(e=>e.event==='thread').title,'Nhóm thử');
 let page=store.page({thread_id:'22',thread_type:1,before:130000,limit:100});
 assert.equal(page.messages.length,100);assert.equal(page.has_more,true);
 assert.equal(page.messages[0].data.msgId,'130');
 store.put(page.messages[0]);
 const older=store.page({thread_id:'22',thread_type:1,before:31000,reference_id:'31',limit:100});
 assert.equal(older.messages.length,30);assert.equal(older.has_more,false);
 const other=openMessageStore(root,'12');try{assert.deepEqual(other.latest(),[]);}finally{other.close();}
 assert.throws(()=>openMessageStore(root,'../11'),/account/i);
});
test('cached pages preserve numeric ID order for tied timestamps',async t=>{
 const root=await mkdtemp(join(tmpdir(),'chathub-merge-'));const store=openMessageStore(root,'11');t.after(async()=>{store.close();await rm(root,{recursive:true,force:true});});
 for(const id of ['2','10','11'])store.put({type:0,threadId:'22',data:{msgId:id,uidFrom:'22',ts:1000,content:id}});
 const page=store.page({thread_id:'22',thread_type:0,before:1000,reference_id:'11',limit:1});
 assert.equal(page.messages[0].data.msgId,'10');assert.equal(page.has_more,true);
 assert.equal(store.page({thread_id:'22',thread_type:0,before:1000,reference_id:'10',newer:true}).messages[0].data.msgId,'11');
 assert.throws(()=>store.put({type:0,threadId:'22',data:{msgId:'invalid'}}),/message/i);
});

test('disappearing message expiry survives cache restart and phone history copy',async t=>{
 const root=await mkdtemp(join(tmpdir(),'chathub-expiry-'));let store=openMessageStore(root,'11');t.after(async()=>{store.close();await rm(root,{recursive:true,force:true});});
 const now=Date.now(),oldNow=Date.now;
 store.put({type:0,threadId:'22',data:{msgId:'1',uidFrom:'22',ts:now,ttl:500,content:'Tin tự xóa'}});
 store.close();store=openMessageStore(root,'11');
 assert.equal(store.latest().length,1);
 try {Date.now=()=>now+1000;assert.deepEqual(store.latest(),[]);assert.deepEqual(store.page({thread_id:'22',thread_type:0,before:now+2000}).messages,[]);}
 finally {Date.now=oldNow;}
});
