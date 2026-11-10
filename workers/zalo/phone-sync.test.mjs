import {test} from 'node:test';
import assert from 'node:assert/strict';
import {DatabaseSync} from 'node:sqlite';
import {mkdtemp,rm,writeFile,mkdir,readFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import * as archiveModule from './phone-archive.mjs';
import * as transfer from './phone-transfer.mjs';
import {generateKeyPairSync,publicEncrypt,constants,createHash,createPublicKey} from 'node:crypto';
import {EventEmitter} from 'node:events';
import * as syncModule from './phone-sync.mjs';

const mapping={11:'10000000000000000001',22:'10000000000000000002',33:'10000000000000000003',44:'10000000000000000004'};
async function fixture(t,format=1) {
  const root=await mkdtemp(join(tmpdir(),'chathub-phone-test-'));
  t.after(()=>rm(root,{recursive:true,force:true}));
  if(format===1) {
    for(const filename of ['22.db','group_44.db']) {
      const db=new DatabaseSync(join(root,filename));
      db.exec('CREATE TABLE ChatContent(SenderId INTEGER,GlbMsgId INTEGER,CliMsgId INTEGER,MsgContent TEXT,TimeStamp INTEGER,MsgType INTEGER,BinNet BLOB,MsgStatus INTEGER,TTL INTEGER)');
      const put=db.prepare('INSERT INTO ChatContent VALUES(?,?,?,?,?,?,?,?,?)');
      put.run(22n,9007199254740993n,1n,'older',1000,0,null,1,0);
      put.run(11n,9007199254740994n,2n,'own',2000,0,null,1,0);
      put.run(33n,9007199254740995n,3n,'same time',2000,0,null,1,0);
      db.close();
    }
  } else {
    const db=new DatabaseSync(join(root,'backup.db'));
    db.exec('CREATE TABLE threads(ownerId INTEGER,ownerType INTEGER,ts INTEGER); CREATE TABLE chats(ownerId INTEGER,ownerType INTEGER,fromId INTEGER,fromName TEXT,globalMsgId INTEGER,cliMsgId INTEGER,msg TEXT,ts INTEGER,type TEXT,attach TEXT,userId INTEGER,ttl INTEGER)');
    db.exec("INSERT INTO threads VALUES(22,0,2000); INSERT INTO chats VALUES(22,0,11,'',9007199254740994,2,'own',2000,'webchat','{}',11,0)");
    db.close();
  }
  const options={format,rawUid:'11',account:mapping[11],expectedMessages:format===1?6:1,expectedThreads:format===1?2:1,
    mapIds:async(fids,gids)=>({fids:fids.map(id=>mapping[id]),gids:gids.map(id=>mapping[id])}),parseBinNet:async()=>[]};
  return {root,options};
}

test('validated phone archive maps large IDs exactly and pages personal/group messages including timestamp ties',async t=>{
  assert.equal(typeof archiveModule.openPhoneArchive,'function');
  const f=await fixture(t), archive=await archiveModule.openPhoneArchive(f.root,f.options);
  for(const type of [0,1]) {
    const thread=type?mapping[44]:mapping[22];
    const recent=await archive.page({thread_id:thread,thread_type:type,before:3000,limit:2});
    assert.deepEqual(recent.messages.map(m=>m.data.msgId),['9007199254740995','9007199254740994']);
    assert.equal(recent.messages[1].isSelf,true);assert.equal(recent.messages[1].data.uidFrom,mapping[11]);
    const older=await archive.page({thread_id:thread,thread_type:type,before:2000,reference_id:'9007199254740994',limit:2});
    assert.deepEqual(older.messages.map(m=>m.data.msgId),['9007199254740993']);
    const newer=await archive.page({thread_id:thread,thread_type:type,before:1000,newer:true,reference_id:'9007199254740993',limit:2});
    assert.deepEqual(newer.messages.map(m=>m.data.msgId),['9007199254740994','9007199254740995']);
  }
  assert.equal(archive.messageCount,6);archive.close();
});

test('format0 archive keeps own sender and attachment content',async t=>{
  assert.equal(typeof archiveModule.openPhoneArchive,'function');
  const f=await fixture(t,0), archive=await archiveModule.openPhoneArchive(f.root,f.options);
  const page=await archive.page({thread_id:mapping[22],thread_type:0,before:3000});
  assert.equal(page.messages[0].data.content,'own');assert.equal(page.messages[0].isSelf,true);archive.close();
});

test('invalid, empty, count-mismatched and wrong-account archives never become available',async t=>{
  assert.equal(typeof archiveModule.openPhoneArchive,'function');
  const f=await fixture(t);
  await assert.rejects(archiveModule.openPhoneArchive(f.root,{...f.options,account:'999'}),/account/i);
  await assert.rejects(archiveModule.openPhoneArchive(f.root,{...f.options,expectedMessages:99}),/count/i);
  await assert.rejects(archiveModule.openPhoneArchive(f.root,{...f.options,mapIds:async()=>({fids:[],gids:[]})}),/mapping/i);
  const empty=join(f.root,'empty');await mkdir(empty);
  await assert.rejects(archiveModule.openPhoneArchive(empty,{...f.options,format:0}),/archive|database/i);
  await writeFile(join(empty,'backup.db'),Buffer.alloc(0));
  await assert.rejects(archiveModule.openPhoneArchive(empty,{...f.options,format:0}),/archive|database|schema/i);
});

test('correct row counts with no readable messages cannot produce import success',async t=>{
  const f=await fixture(t);
  for(const name of ['22.db','group_44.db']){const db=new DatabaseSync(join(f.root,name));db.exec('UPDATE ChatContent SET GlbMsgId=0');db.close();}
  await assert.rejects(archiveModule.openPhoneArchive(f.root,f.options),/readable|usable|empty/i);
});

test('expired disappearing messages are excluded using Zalo millisecond TTL',async t=>{
  const f=await fixture(t);
  const db=new DatabaseSync(join(f.root,'22.db'));db.exec('UPDATE ChatContent SET TTL=1 WHERE CliMsgId=1');db.close();
  const archive=await archiveModule.openPhoneArchive(f.root,f.options);
  const page=await archive.page({thread_id:mapping[22],thread_type:0,before:3000});
  assert.deepEqual(page.messages.map(m=>m.data.msgId),['9007199254740995','9007199254740994']);archive.close();
});

test('download checks every redirect and scopes cookies, validates checksum before using backup',async t=>{
  assert.equal(typeof transfer.downloadPhoneBackup,'function');
  const f=await fixture(t),body=Buffer.from('synthetic encrypted backup'),seen=[];
  const cookie={getCookieString:async url=>url.includes('files.zalo.me')?'sid=scoped':''};
  const fetch=async(url,options)=>{seen.push([String(url),options.headers.Cookie]);return seen.length===1?new Response(null,{status:302,headers:{location:'https://backup.zadn.vn/backup'}}):new Response(body);};
  await transfer.downloadPhoneBackup('https://files.zalo.me/backup',join(f.root,'encrypted'),createHash('md5').update(body).digest('hex'),{cookie,fetch});
  assert.deepEqual(seen,[['https://files.zalo.me/backup','sid=scoped'],['https://backup.zadn.vn/backup','']]);
  let calls=0;
  await assert.rejects(transfer.downloadPhoneBackup('https://files.zalo.me/a',join(f.root,'bad'),'',{fetch:async()=>{calls++;return new Response(null,{status:302,headers:{location:'https://evil.invalid/a'}});}}),/host/i);
  assert.equal(calls,1);
  for(const url of ['http://files.zalo.me/a','https://zalo.me.evil.invalid/a','https://user:pass@zalo.me/a'])await assert.rejects(transfer.downloadPhoneBackup(url,join(f.root,'bad'),'',{}),/URL|host/i);
  await assert.rejects(transfer.downloadPhoneBackup('https://files.zalo.me/a',join(f.root,'wrong'),'0'.repeat(32),{fetch:async()=>new Response(body)}),/checksum/i);
  await assert.rejects(transfer.downloadPhoneBackup('https://files.zalo.me/a',join(f.root,'huge'),'',{maxBytes:4,fetch:async()=>new Response(body)}),/size/i);
});

test('installed isolated native helper rejects junk even when native format0 reports success',async t=>{
  assert.equal(typeof transfer.preparePhoneImporter,'function');
  const f=await fixture(t),key=generateKeyPairSync('rsa',{modulusLength:2048,publicKeyEncoding:{type:'spki',format:'der'},privateKeyEncoding:{type:'pkcs1',format:'pem'}});
  const importer=await transfer.preparePhoneImporter({getContext:()=>({cookie:null}),chatHubMapPhoneIds:async()=>({fids:[],gids:[]})},f.root,{fetch:async()=>new Response(Buffer.from('SYNTHETIC-ZALO-NATIVE-PROBE\n'.repeat(16)))});
  t.after(()=>importer.close());
  const encrypted_key=publicEncrypt({key:createPublicKey(generatePublic(key)),padding:constants.RSA_PKCS1_PADDING},Buffer.alloc(16,1)).toString('base64');
  await assert.rejects(importer.import({uid:'11',url:'https://files.zalo.me/backup',encrypted_key,db_info:JSON.stringify({db_format:0,backup_db:{msg_thread:1,msg_total:1}})},key.privateKey,mapping[11]),/archive|database/i);
});
function generatePublic(pair){return {key:pair.publicKey,format:'der',type:'spki'};}

async function syncFixture(t,{rejectRequest=false,timeoutMs=5000,prepareError=false,dataRoot,restored}={}) {
  const f=await fixture(t),listener=new EventEmitter(),requests=[],events=[],received=[];
  listener.ws=new EventEmitter();
  const api={listener,getOwnId:()=>mapping[11],getContext:()=>({imei:'fixture-device'}),zpwServiceMap:{file:['https://files.zalo.me']},
    custom(name,callback){api[name]=props=>callback({ctx:api.getContext(),props,utils:{encodeAES:s=>s,makeURL:(url,p)=>{const u=new URL(url);for(const[k,v]of Object.entries(p||{}))u.searchParams.set(k,v);return u;},request:async url=>{requests.push(new URL(url));if(rejectRequest)throw new Error('HTTP failed');return{};},resolve:async()=>({})}});}};
  let imports=0,prepared=0;
  const sync=syncModule.attachPhoneSync(api,m=>received.push(m),e=>events.push(e),{decodeEventData:async parsed=>JSON.parse(parsed.data),timeoutMs,dataRoot,
    prepare:async()=>{prepared++;if(prepareError)throw new Error('Unavailable native runtime');return {restore:async()=>restored,import:async(data,key,account)=>{imports++;assert.match(key,/PRIVATE KEY/);return archiveModule.openPhoneArchive(f.root,{...f.options,account});},close:async()=>{}};}});
  t.after(()=>sync.close());
  const control=async content=>{const body=Buffer.from(JSON.stringify({encrypt:0,data:JSON.stringify({data:{controls:[{content}]}})}));listener.ws.emit('message',Buffer.concat([Buffer.from([1,89,2,0]),body]));await sync.idle();};
  return {sync,listener,requests,events,received,control,get imports(){return imports;},get prepared(){return prepared;}};
}

test('phone sync requests once, ignores foreign keys, imports personal/group archive once, survives reconnect',async t=>{
  assert.equal(typeof syncModule.attachPhoneSync,'function');
  const f=await syncFixture(t);
  f.listener.emit('cipher_key','key');await f.sync.idle();
  assert.equal(f.requests.length,1);const params=JSON.parse(f.requests[0].searchParams.get('params'));
  assert.equal(params.from_seq_id,0);assert.equal(params.imei,'fixture-device');assert.ok(params.public_key);
  await f.control({act_type:'transfer_msg',act:'syncmsg_info',data:{public_key:'foreign'}});assert.equal(f.imports,0);
  await f.control({act_type:'transfer_msg',act:'user_confirm',data:{public_key:params.public_key,pc_name:params.pc_name,user_action:1}});
  const success={act_type:'transfer_msg',act:'syncmsg_info',data:{public_key:params.public_key,uid:'11',url:'https://files.zalo.me/backup',db_info:'{}',encrypted_key:'synthetic'}};
  await f.control(success);await f.control(success);
  assert.equal(f.imports,1);assert.equal(f.received.length,2);assert.ok(f.sync.archive());
  assert.ok(f.events.some(e=>e.event==='history_available'&&e.thread_type===1));
  f.listener.emit('disconnected');f.listener.ws=new EventEmitter();f.listener.emit('connected');f.listener.emit('cipher_key','new-key');await f.sync.idle();
  assert.equal(f.requests.length,1);assert.equal(f.prepared,1);
});

test('legacy syncmsgmb backup controls import after phone confirmation',async t=>{
  const f=await syncFixture(t);f.listener.emit('cipher_key','key');await f.sync.idle();
  const p=JSON.parse(f.requests[0].searchParams.get('params'));
  await f.control({act_type:'syncmsgmb',act:'user_confirm',data:{public_key:p.public_key,pc_name:p.pc_name,user_action:1}});
  await f.control({act_type:'syncmsgmb',act:'syncmsg_info',data:{public_key:p.public_key}});
  assert.equal(f.imports,1);assert.equal(f.received.length,2);
});

test('restarting after a phone request never automatically requests again',async t=>{
  const f=await fixture(t);
  const first=await syncFixture(t,{dataRoot:f.root});first.listener.emit('cipher_key','key');await first.sync.idle();
  assert.equal(first.requests.length,1);await first.sync.close();
  const second=await syncFixture(t,{dataRoot:f.root});second.listener.emit('cipher_key','key');await second.sync.idle();
  assert.equal(second.requests.length,0);assert.equal(second.sync.pending(),false);
  assert.ok(second.events.some(e=>/chưa hoàn tất/i.test(e.text)));
});

test('restored phone history seeds previews without sending a phone request',async t=>{
  const data=await fixture(t),archive=await archiveModule.openPhoneArchive(data.root,data.options);
  const f=await syncFixture(t,{restored:archive});f.listener.emit('cipher_key','key');await f.sync.idle();
  assert.equal(f.requests.length,0);assert.equal(f.received.length,2);assert.ok(f.sync.archive());
  await f.sync.openThread(mapping[22],0);
  assert.deepEqual(f.received.slice(2).map(m=>m.data.content),['same time','own','older']);
});

test('unreadable restored pages do not poison server history with a closed archive',async t=>{
  const f=await syncFixture(t,{restored:{threads:[{id:mapping[22],type:0}],page:async()=>{throw new Error('Unreadable archive');},close(){}}});
  f.listener.emit('cipher_key','key');await f.sync.idle();
  assert.equal(f.sync.archive(),undefined);assert.equal(f.sync.pending(),false);assert.equal(f.requests.length,0);
});

test('closing during cached page read never emits messages or success afterward',async t=>{
  let release,entered;
  const gate=new Promise(r=>{release=r;}),reading=new Promise(r=>{entered=r;});
  const f=await syncFixture(t,{restored:{threads:[{id:mapping[22],type:0}],page:async()=>{entered();await gate;return{messages:[{data:{content:'stale'}}]};},close(){}}});
  f.listener.emit('cipher_key','key');await reading;await f.sync.close();const before=f.events.length;
  release();await f.sync.idle();
  assert.equal(f.received.length,0);assert.equal(f.events.length,before);
});

test('installed importer reopens durable cache and preserves it on close',async t=>{
  const f=await fixture(t),a=await archiveModule.openPhoneArchive(f.root,f.options),cache=join(f.root,`zalo-history-${mapping[11]}`);
  await mkdir(join(cache,'decoded'),{recursive:true});
  const {copyFile}=await import('node:fs/promises');
  for(const file of ['22.db','group_44.db'])await copyFile(join(f.root,file),join(cache,'decoded',file));
  await writeFile(join(cache,'manifest.json'),JSON.stringify(a.metadata));a.close();
  const api={getOwnId:()=>mapping[11],getContext:()=>({cookie:null}),chatHubMapPhoneIds:()=>{throw new Error('cache must not map over network');}};
  for(let n=0;n<2;n++) {
    const importer=await transfer.preparePhoneImporter(api,f.root);
    try {
      const restored=await importer.restore(mapping[11]);
      assert.equal((await restored.page({thread_id:mapping[44],thread_type:1,before:3000})).messages.length,3);
      await assert.rejects(importer.restore('999'),/account/i);
    }finally{await importer.close();}
  }
});

test('verified archive mapping persists and reopens without mapping network access',async t=>{
  const f=await fixture(t),archive=await archiveModule.openPhoneArchive(f.root,f.options);
  await writeFile(join(f.root,'manifest.json'),JSON.stringify(archive.metadata));archive.close();
  const metadata=JSON.parse(await readFile(join(f.root,'manifest.json'),'utf8'));
  const restored=await archiveModule.openPhoneArchive(f.root,{...metadata,account:mapping[11],mapIds:()=>{throw new Error('must use saved mappings');}});
  assert.equal((await restored.page({thread_id:mapping[22],thread_type:0,before:3000})).messages.length,3);restored.close();
  await assert.rejects(archiveModule.openPhoneArchive(f.root,{...metadata,account:'999'}),/account/i);
});

test('rejection and failed preparation do not loop on socket reconnect',async t=>{
  assert.equal(typeof syncModule.attachPhoneSync,'function');
  for(const prepareError of [false,true]) {
    const f=await syncFixture(t,{prepareError});f.listener.emit('cipher_key','key');await f.sync.idle();
    if(!prepareError){const p=JSON.parse(f.requests[0].searchParams.get('params'));await f.control({act_type:'transfer_msg',act:'user_confirm',data:{public_key:p.public_key,pc_name:p.pc_name,user_action:0}});}
    f.listener.emit('cipher_key','again');await f.sync.idle();assert.equal(f.prepared,1);assert.equal(f.imports,0);assert.equal(f.sync.archive(),undefined);
  }
});

test('timed-out transfer rejects late completion without automatically retrying',async t=>{
  assert.equal(typeof syncModule.attachPhoneSync,'function');
  const f=await syncFixture(t,{timeoutMs:20});f.listener.emit('cipher_key','key');await f.sync.idle();
  const p=JSON.parse(f.requests[0].searchParams.get('params'));await new Promise(r=>setTimeout(r,40));
  await f.control({act_type:'transfer_msg',act:'syncmsg_info',data:{public_key:p.public_key}});
  f.listener.emit('cipher_key','again');await f.sync.idle();assert.equal(f.requests.length,1);assert.equal(f.imports,0);
});

