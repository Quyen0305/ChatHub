import {test} from 'node:test';
import assert from 'node:assert/strict';
import {DatabaseSync} from 'node:sqlite';
import {mkdtemp,rm,writeFile,mkdir,readFile,readdir} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import * as archiveModule from './phone-archive.mjs';
import * as transfer from './phone-transfer.mjs';
import {generateKeyPairSync,publicEncrypt,constants,createHash,createPublicKey} from 'node:crypto';
import {EventEmitter} from 'node:events';
import {spawnSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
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

test('reading WAL-mode backup files creates no sidecars and cached history can reopen',async t=>{
  const f=await fixture(t);
  for(const name of ['22.db','group_44.db']){const db=new DatabaseSync(join(f.root,name));db.exec('PRAGMA journal_mode=WAL');db.close();}
  const first=await archiveModule.openPhoneArchive(f.root,f.options),metadata=first.metadata;first.close();
  assert.deepEqual((await readdir(f.root)).sort(),['22.db','group_44.db']);
  const next=await archiveModule.openPhoneArchive(f.root,{...metadata,mapIds:()=>{throw new Error('No mapping network on reopen');}});
  assert.equal((await next.page({thread_id:mapping[44],thread_type:1,before:3000})).messages.length,3);next.close();
});

test('phone archive forwards a mixed album, a direct video and a poster without inventing a video URL',async t=>{
  const {normalizeMessage}=await import('./normalize.mjs');
  const f=await fixture(t,0);
  const db=new DatabaseSync(join(f.root,'backup.db'));
  const insert=db.prepare("INSERT INTO chats VALUES(22,0,22,'',?,2,'',?, ?,?,11,0)");
  const clip='https://example.test/a.mp4', image='https://example.test/i.jpg';
  insert.run(10,100,'chat.photo',JSON.stringify({attachs:[{href:image},{href:clip,thumb:image}]}));
  insert.run(11,110,'chat.video.msg',JSON.stringify({href:clip,thumb:image}));
  insert.run(12,120,'chat.video.msg',JSON.stringify({thumb:image}));
  db.close();
  const archive=await archiveModule.openPhoneArchive(f.root,{...f.options,expectedMessages:4});
  t.after(()=>archive.close());
  const page=await archive.page({thread_id:mapping[22],thread_type:0,before:999});
  const [poster,video,album]=page.messages.map(normalizeMessage);
  assert.deepEqual(poster.attachments.map(a=>[a.kind,a.url,a.preview_url]),[['video','',image]]);
  assert.equal(video.attachments[0].url,clip);
  assert.deepEqual(album.attachments.map(a=>[a.kind,a.url]),[['image',image],['video',clip]]);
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

test('download failures report safe boundary reasons without signed URLs',async t=>{
  const f=await fixture(t),url='https://files.zalo.me/backup?secret=PRIVATE';
  const cases=[
    ['https://invalid.example/PRIVATE','',{},'DOWNLOAD_HOST'],
    [url,'not-hex',{},'DOWNLOAD_CHECKSUM_FORMAT'],
    [url,'',{fetch:async()=>{throw new Error(url);}},'DOWNLOAD_NETWORK'],
    [url,'',{fetch:async()=>new Response(null,{status:403})},'DOWNLOAD_HTTP'],
    [url,'',{fetch:async()=>new Response('large'),maxBytes:1},'DOWNLOAD_SIZE'],
    [url,'',{fetch:async()=>new Response('')},'DOWNLOAD_EMPTY'],
  ];
  for(let i=0;i<cases.length;i++) {
    const [target,checksum,options,reason]=cases[i];
    await assert.rejects(transfer.downloadPhoneBackup(target,join(f.root,'download-'+i),checksum,options),e=>{
      assert.equal(e.detail,reason);assert.doesNotMatch(e.message,/PRIVATE|secret=/);
      if(reason==='DOWNLOAD_HTTP')assert.equal(e.status,403);
      return true;
    });
  }
});

test('phone backup endpoint receives auth cookie without leaking it across redirects',async t=>{
  const f=await fixture(t),seen=[],body=Buffer.from('synthetic backup');
  const cookie={getCookieString:async url=>url==='https://chat.zalo.me/'?'zpsid=UNNEEDED; zpw_sek=AUTH':url.includes('trans-bin.zaloapp.com')?'download=scoped; zpw_sek=STALE':'sid=target'};
  const fetch=async(url,{headers})=>{
    seen.push([String(url),headers.Cookie]);
    if(new URL(url).hostname==='trans-bin.zaloapp.com')return headers.Cookie==='download=scoped; zpw_sek=AUTH'?new Response(null,{status:302,headers:{location:'https://backup.zadn.vn/backup'}}):new Response(null,{status:400});
    return new Response(body);
  };
  await transfer.downloadPhoneBackup('https://trans-bin.zaloapp.com/backup',join(f.root,'authenticated'),'',{cookie,fetch});
  assert.deepEqual(seen,[['https://trans-bin.zaloapp.com/backup','download=scoped; zpw_sek=AUTH'],['https://backup.zadn.vn/backup','sid=target']]);
  assert.equal((await readFile(join(f.root,'authenticated'))).toString(),'synthetic backup');
});

test('ID mapping uses auth-domain cookie, one Content-Type and forbids redirects',async t=>{
  const listener=new EventEmitter();let request;
  const api={listener,getOwnId:()=>mapping[11],custom(name,callback){api[name]=props=>callback({
    ctx:{cookie:{getCookieString:async url=>url==='https://chat.zalo.me/'?'zpsid=UNNEEDED; zpw_sek=AUTH':''}},props,
    utils:{encodeAES:value=>value,makeURL:url=>url,request:async(url,options)=>{request={url,...options,headers:new Headers({'content-type':'application/x-www-form-urlencoded',...options.headers})};return new Response(JSON.stringify({fids:[mapping[11]]}));},resolve:r=>r.json()}
  });}};
  const sync=syncModule.attachPhoneSync(api,()=>{},()=>{},{trace:()=>{}});t.after(()=>sync.close());
  await api.chatHubMapPhoneIds({fids:[11],gids:[]});
  assert.equal(request.url,'https://zwid.api.zalo.me/api/znoise');
  assert.equal(request.headers.get('Cookie'),'zpw_sek=AUTH');
  assert.equal(request.headers.get('Content-Type'),'application/x-www-form-urlencoded');
  assert.equal(request.redirect,'error');
  assert.deepEqual(JSON.parse(new URLSearchParams(request.body).get('params')),{fids:[11],gids:[]});
});

test('installed isolated native helper rejects junk even when native format0 reports success',async t=>{
  assert.equal(typeof transfer.preparePhoneImporter,'function');
  const f=await fixture(t),key=generateKeyPairSync('rsa',{modulusLength:2048,publicKeyEncoding:{type:'spki',format:'der'},privateKeyEncoding:{type:'pkcs1',format:'pem'}});
  const importer=await transfer.preparePhoneImporter({getContext:()=>({cookie:null}),chatHubMapPhoneIds:async()=>({fids:[],gids:[]})},f.root,{fetch:async()=>new Response(Buffer.from('SYNTHETIC-ZALO-NATIVE-PROBE\n'.repeat(16)))});
  t.after(()=>importer.close());
  const encrypted_key=publicEncrypt({key:createPublicKey(generatePublic(key)),padding:constants.RSA_PKCS1_PADDING},Buffer.alloc(16,1)).toString('base64');
  await assert.rejects(importer.import({uid:'11',url:'https://files.zalo.me/backup',encrypted_key,db_info:JSON.stringify({db_format:0,backup_db:{msg_thread:1,msg_total:1}})},key.privateKey,mapping[11]),/archive|database/i);
});

test('native format1 receives a directory ending in separator before concatenating filenames',async t=>{
  const f=await fixture(t),output=join(f.root,'decoded'),addon=join(f.root,'addon.cjs'),runner=join(f.root,'runner.cjs');
  await mkdir(output);
  await writeFile(addon,"exports.decompressAndDecryptDb_V2=(input,output,key,progress)=>{require('node:fs').writeFileSync(output+'22.db','synthetic decoded file');return {result:0};};");
  // RSA decryption is covered by installed-helper tests; this test isolates native path arguments.
  await writeFile(runner,'require("node:crypto").privateDecrypt=()=>Buffer.alloc(16);require('+JSON.stringify(fileURLToPath(new URL('./phone-native.cjs',import.meta.url)))+');');
  const child=spawnSync(process.execPath,[runner],{input:JSON.stringify({op:'decode',addon,format:1,input:'synthetic.bin',output,privateKey:'synthetic',encryptedKey:'AA=='}),encoding:'utf8',timeout:5000,windowsHide:true});
  assert.equal(child.status,0,child.stderr);
  assert.equal(await readFile(join(output,'22.db'),'utf8'),'synthetic decoded file');
});
function generatePublic(pair){return {key:pair.publicKey,format:'der',type:'spki'};}

async function syncFixture(t,{rejectRequest=false,timeoutMs=5000,prepareError=false,dataRoot,restored,holdRequest,pendingTransfer,importError=false,saveError=false}={}) {
  const f=await fixture(t),listener=new EventEmitter(),requests=[],events=[],received=[];
  listener.ws=new EventEmitter();
  const api={listener,getOwnId:()=>mapping[11],getContext:()=>({imei:'fixture-device'}),zpwServiceMap:{file:['https://files.zalo.me']},
    custom(name,callback){api[name]=props=>callback({ctx:api.getContext(),props,utils:{encodeAES:s=>s,makeURL:(url,p)=>{const u=new URL(url);for(const[k,v]of Object.entries(p||{}))u.searchParams.set(k,v);return u;},request:async url=>{requests.push(new URL(url));if(requests.length===1)await holdRequest;if(rejectRequest)throw new Error('HTTP failed');return{};},resolve:async()=>({})}});}};
  let imports=0,prepared=0;const diagnostics=[],saved=[];
  const sync=syncModule.attachPhoneSync(api,m=>received.push(m),e=>events.push(e),{decodeEventData:async parsed=>JSON.parse(parsed.data),timeoutMs,dataRoot,pendingTransfer,savePending:async p=>{if(saveError)throw new Error('Save failed');saved.push(p);},trace:(stage,fields)=>diagnostics.push({stage,...fields}),
    prepare:async()=>{prepared++;if(prepareError)throw new Error('Unavailable native runtime');return {restore:async()=>restored,import:async(data,key,account)=>{imports++;assert.match(key,/PRIVATE KEY/);if(importError)throw Object.assign(new Error('PRIVATE-URL'),{code:'BACKUP_DOWNLOAD',detail:'DOWNLOAD_HOST'});return archiveModule.openPhoneArchive(f.root,{...f.options,account});},close:async()=>{}};}});
  t.after(()=>sync.close());
  const control=async content=>{const body=Buffer.from(JSON.stringify({encrypt:0,data:JSON.stringify({data:{controls:[{content}]}})}));listener.ws.emit('message',Buffer.concat([Buffer.from([1,89,2,0]),body]));await sync.idle();};
  return {sync,listener,requests,events,received,control,diagnostics,saved,get imports(){return imports;},get prepared(){return prepared;}};
}

test('a failed download resumes the already approved transfer without another phone request',async t=>{
  const f=await syncFixture(t,{importError:true});f.listener.emit('cipher_key','key');await f.sync.idle();const p=JSON.parse(f.requests[0].searchParams.get('params'));
  await f.control({act_type:'syncmsgmb',act:'syncmsg_info',data:{public_key:p.public_key,url:'https://files.zalo.me/synthetic'}});
  assert.equal(f.saved.length,1);assert.match(f.saved[0].privateKey,/PRIVATE KEY/);
  assert.ok(f.diagnostics.some(e=>e.stage==='import_failed'&&e.reason==='DOWNLOAD_HOST'));
  assert.doesNotMatch(JSON.stringify(f.diagnostics),/PRIVATE-URL|PRIVATE KEY/);
  const next=await syncFixture(t,{pendingTransfer:f.saved[0]});next.listener.emit('cipher_key','key');await next.sync.idle();
  assert.equal(next.requests.length,0);assert.equal(next.received.length,2);assert.deepEqual(next.saved,[null]);
});

test('failed secure persistence stops import before discarding transfer material',async t=>{
  const f=await syncFixture(t,{saveError:true});f.listener.emit('cipher_key','key');await f.sync.idle();
  const p=JSON.parse(f.requests[0].searchParams.get('params'));
  await f.control({act_type:'syncmsgmb',act:'syncmsg_info',data:{public_key:p.public_key}});
  assert.equal(f.imports,0);assert.ok(f.diagnostics.some(e=>e.stage==='import_failed'&&e.reason==='SESSION_SAVE'));
});

test('wrong-account or expired pending transfers never import or request phone approval',async t=>{
  const pair=generateKeyPairSync('rsa',{modulusLength:2048,privateKeyEncoding:{type:'pkcs1',format:'pem'},publicKeyEncoding:{type:'spki',format:'der'}});
  const transfer={version:1,account:mapping[11],receivedAt:Date.now(),privateKey:pair.privateKey,data:{public_key:pair.publicKey.toString('base64')}};
  for(const pendingTransfer of [{...transfer,account:'999'},{...transfer,receivedAt:Date.now()-86400_001}]) {
    const f=await syncFixture(t,{pendingTransfer});f.listener.emit('cipher_key','key');await f.sync.idle();
    assert.equal(f.imports,0);assert.equal(f.requests.length,0);assert.equal(f.sync.pending(),false);
  }
});

test('an explicit repair retry is allowed once, while ordinary restart remains blocked',async t=>{
  const root=await fixture(t);await writeFile(join(root.root,`zalo-sync-${mapping[11]}.json`),'{"version":1,"attempted":true}');
  const f=await syncFixture(t,{dataRoot:root.root});f.listener.emit('cipher_key','key');await f.sync.idle();assert.equal(f.requests.length,0);
  assert.equal(await f.sync.retry(),true);assert.equal(f.requests.length,1);
  assert.equal(await f.sync.retry(),false);assert.equal(f.requests.length,1);
  await f.sync.close();const next=await syncFixture(t,{dataRoot:root.root});next.listener.emit('cipher_key','key');await next.sync.idle();assert.equal(next.requests.length,0);
});

test('repair retry cannot overlap a timed-out HTTP request still in flight',async t=>{
  let release;const held=new Promise(r=>{release=r;}),f=await syncFixture(t,{holdRequest:held,timeoutMs:15});
  try {
    f.listener.emit('cipher_key','key');
    for(let n=0;n<200&&!f.events.some(e=>/Chưa nhận/.test(e.text||''));n++)await new Promise(r=>setTimeout(r,5));
    assert.ok(f.events.some(e=>/Chưa nhận/.test(e.text||'')));
    assert.equal(await f.sync.retry(),false);assert.equal(f.requests.length,1);
  }finally{release();await f.sync.idle();}
});

test('trace distinguishes a matched phone confirmation from another device and backup delivery',async t=>{
  const f=await syncFixture(t);f.listener.emit('cipher_key','key');await f.sync.idle();const p=JSON.parse(f.requests[0].searchParams.get('params'));
  await f.control({act_type:'syncmsgmb',act:'user_confirm',data:{public_key:'other',pc_name:p.pc_name,user_action:1}});
  await f.control({act_type:'syncmsgmb',act:'user_confirm',data:{public_key:p.public_key,pc_name:p.pc_name,user_action:1}});
  assert.ok(f.diagnostics.some(e=>e.stage==='control'&&e.key_match===false));
  assert.ok(f.diagnostics.some(e=>e.stage==='phone_confirmed'));
  assert.ok(!f.diagnostics.some(e=>e.stage==='backup_received'));
});

test('diagnostics are bounded and never persist control keys, URLs or message bodies',async t=>{
  const f=await fixture(t),trace=syncModule.createPhoneTrace(f.root,mapping[11]);
  for(let i=0;i<80;i++)trace('control',{kind:'syncmsgmb',action:'syncmsg_info',key_match:true,code:i,public_key:'SECRET-KEY',url:'https://private.invalid/SECRET',content:'PRIVATE-MESSAGE'});
  await trace.flush();const text=await readFile(join(f.root,`zalo-sync-diagnostic-${mapping[11]}.json`),'utf8'),events=JSON.parse(text).events;
  assert.equal(events.length,64);assert.equal(events[0].code,16);assert.equal(events.at(-1).code,79);
  assert.doesNotMatch(text,/SECRET|PRIVATE|private\.invalid|public_key/);assert.equal(events[0].key_match,true);
});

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

test('pending-session cleanup failure cannot hide an already verified history cache',async t=>{
  const data=await fixture(t),archive=await archiveModule.openPhoneArchive(data.root,data.options);
  const f=await syncFixture(t,{restored:archive,pendingTransfer:{version:1},saveError:true});
  f.listener.emit('cipher_key','key');await f.sync.idle();
  assert.equal(f.requests.length,0);assert.equal(f.received.length,2);assert.ok(f.sync.archive());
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



test('findDecoderCandidates prefers Zalo-26.11.20+ x64 N-API via node.exe before legacy x86 Zalo.exe', async (t) => {
  const base = await mkdtemp(join(tmpdir(), 'chathub-decoder-test-'));
  t.after(() => rm(base, { recursive: true, force: true }));
  const x64Dir = join(base, 'Zalo-26.11.20', 'resources', 'app.asar.unpacked', 'native', 'nativelibs', 'db-cross-v4', 'prebuilt', 'window', 'electron_x86_64');
  const x86Dir = join(base, 'Zalo-26.11.12', 'resources', 'app.asar.unpacked', 'native', 'nativelibs', 'db-cross-v4', 'prebuilt', 'window', 'electron_x86');
  await mkdir(x64Dir, { recursive: true });
  await mkdir(x86Dir, { recursive: true });
  await writeFile(join(x64Dir, 'db-cross-v4-native.node'), 'stub-x64');
  await writeFile(join(x86Dir, 'db-cross-v4-native.node'), 'stub-x86');

  const bundled = join(base, 'db-cross-v4-native.node');
  await writeFile(bundled, Buffer.alloc(1849896));
  const x64List = await transfer.findDecoderCandidates({ baseDir: base, bundled, arch: 'x64', nodeExec: 'C:\\node.exe' });
  assert.equal(x64List.length, 2);
  assert.equal(x64List[0].mode, 'node-napi');
  assert.equal(x64List[0].exe, 'C:\\node.exe');
  assert.equal(x64List[0].version, 'Zalo-26.11.20');
  assert.equal(x64List[1].mode, 'electron-x86');
  assert.equal(x64List[1].version, 'Zalo-26.11.12');

  const x86Only = await transfer.findDecoderCandidates({ baseDir: base, arch: 'ia32', nodeExec: 'C:\\node.exe' });
  assert.equal(x86Only.length, 1);
  assert.equal(x86Only[0].mode, 'electron-x86');
});

test('downloadPhoneBackup preserves long-running AbortSignal, fails fast on missing redirect Location, and cleans partial file', async (t) => {
  const f = await fixture(t);
  let calls = 0;
  await assert.rejects(
    transfer.downloadPhoneBackup('https://files.zalo.me/backup', join(f.root, 'missing-loc'), '', {
      fetch: async () => {
        calls++;
        return new Response(null, { status: 302 });
      },
    }),
    (e) => e.detail === 'DOWNLOAD_REDIRECT'
  );
  assert.equal(calls, 1, 'missing Location must fail immediately instead of looping 5x');

  const partialPath = join(f.root, 'partial-fail');
  await assert.rejects(
    transfer.downloadPhoneBackup('https://files.zalo.me/backup', partialPath, '0'.repeat(32), {
      fetch: async () => new Response(Buffer.from('bad checksum payload')),
    }),
    (e) => e.detail === 'DOWNLOAD_CHECKSUM'
  );
  assert.ok(!(await readdir(f.root)).includes('partial-fail'), 'partial output file must be deleted on failure');

  let receivedSignal;
  const wrappedFetch = (url, options = {}) => {
    receivedSignal = options.signal;
    return Promise.resolve(new Response(Buffer.from('ok-data')));
  };
  const smartWrapper = (url, options = {}) =>
    wrappedFetch(url, options.signal ? options : { ...options, signal: AbortSignal.timeout(45_000) });
  await transfer.downloadPhoneBackup('https://files.zalo.me/backup', join(f.root, 'signal-ok'), '', {
    fetch: smartWrapper,
  });
  assert.ok(receivedSignal && !receivedSignal.aborted);
});

test('publishCacheDir safely replaces an existing cache directory on Windows and sweepStalePhoneStaging removes only zalo-phone-*', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'chathub-swap-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const cacheDir = join(root, 'zalo-history-123');
  const stagingDir = join(root, 'zalo-phone-stage1');
  await mkdir(cacheDir, { recursive: true });
  await writeFile(join(cacheDir, 'manifest.json'), '{"old":true}');
  await mkdir(stagingDir, { recursive: true });
  await writeFile(join(stagingDir, 'manifest.json'), '{"new":true}');

  await transfer.publishCacheDir(stagingDir, cacheDir);
  assert.equal(await readFile(join(cacheDir, 'manifest.json'), 'utf8'), '{"new":true}');
  const entriesAfterSwap = await readdir(root);
  assert.deepEqual(entriesAfterSwap, ['zalo-history-123']);

  await mkdir(join(root, 'zalo-phone-orphanA'));
  await mkdir(join(root, 'zalo-phone-orphanB'));
  await writeFile(join(root, 'zalo-sync-123.json'), '{"version":1}');
  const removed = await transfer.sweepStalePhoneStaging(root);
  assert.equal(removed, 2);
  const remaining = (await readdir(root)).sort();
  assert.deepEqual(remaining, ['zalo-history-123', 'zalo-sync-123.json']);
});

test('openPhoneArchive ignores excluded/system rows with NULL/-1/0 SenderId and fromId', async (t) => {
  for (const format of [1, 0]) {
    const f = await fixture(t, format);
    if (format === 1) {
      const db = new DatabaseSync(join(f.root, '22.db'));
      const put = db.prepare('INSERT INTO ChatContent VALUES(?,?,?,?,?,?,?,?,?)');
      put.run(-1n, 9007199254740999n, 10n, 'system', 2100, 20, null, 1, 0); // excluded MsgType=20, negative SenderId
      put.run(null, 9007199254741000n, 11n, 'draft', 2200, 0, null, 0, 0); // excluded MsgStatus=0, NULL SenderId
      put.run(0n, 0n, 12n, 'local', 2300, 0, null, 1, 0); // excluded GlbMsgId=0
      db.close();
      const archive = await archiveModule.openPhoneArchive(f.root, { ...f.options, expectedMessages: 9 });
      const page = await archive.page({ thread_id: mapping[22], thread_type: 0, before: 5000 });
      assert.equal(page.messages.length, 3);
      archive.close();
    } else {
      const db = new DatabaseSync(join(f.root, 'backup.db'));
      db.exec("INSERT INTO chats VALUES(22,0,-1,'',0,99,'sys',2500,'webchat','{}',999,0)");
      db.close();
      const archive = await archiveModule.openPhoneArchive(f.root, { ...f.options, expectedMessages: 2 });
      const page = await archive.page({ thread_id: mapping[22], thread_type: 0, before: 5000 });
      assert.equal(page.messages.length, 1);
      archive.close();
    }
  }
});

test('phone-native.cjs --pool reuses one child process, preserves UTF-8, and isolates per-blob parse errors', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'chathub-pool-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const addon = join(root, 'mock-addon.cjs');
  await writeFile(
    addon,
    `exports.decompressAndDecryptDb = () => ({ result: 0 });
     exports.decompressAndDecryptDb_V2 = () => ({ result: 0 });
     exports.parseBinNet = (buf) => {
       const text = buf.toString('utf8');
       if (text === 'BAD') throw new Error('corrupt');
       return { data: { attach: { title: 'Tiếng Việt ' + text } } };
     };`
  );
  const { spawn } = await import('node:child_process');
  const child = spawn(process.execPath, [fileURLToPath(new URL('./phone-native.cjs', import.meta.url)), '--pool'], {
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  });
  t.after(() => child.kill());

  const lines = [];
  let buf = '';
  const waitCount = (n) =>
    new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('pool timeout')), 5000);
      const check = () => {
        if (lines.length >= n) {
          clearTimeout(timer);
          resolve();
        }
      };
      child.stdout.on('data', (chunk) => {
        buf += chunk.toString('utf8');
        let idx;
        while ((idx = buf.indexOf('\n')) >= 0) {
          const l = buf.slice(0, idx).trim();
          buf = buf.slice(idx + 1);
          if (l.startsWith('CHATHUB_NATIVE:')) lines.push(JSON.parse(l.slice(15)));
        }
        check();
      });
      check();
    });

  const p = waitCount(2);
  child.stdin.write(JSON.stringify({ id: 1, op: 'parse', addon, blobs: [Buffer.from('đẹp').toString('base64'), Buffer.from('BAD').toString('base64')] }) + '\n');
  child.stdin.write(JSON.stringify({ id: 2, op: 'parse', addon, blobs: [Buffer.from('ổn').toString('base64')] }) + '\n');
  await p;
  child.stdin.end();
  assert.equal(lines[0].id, 1);
  assert.equal(lines[0].ok, true);
  assert.equal(lines[0].result[0].data.attach.title, 'Tiếng Việt đẹp');
  assert.equal(lines[0].result[1], null);
  assert.equal(lines[1].id, 2);
  assert.equal(lines[1].result[0].data.attach.title, 'Tiếng Việt ổn');
});

test('pre-request failure does not permanently lock out marker; repair retry clears stale pendingTransfer and emits zalo_sync', async (t) => {
  const root = await fixture(t);
  // 1. Pre-request failure (chatHubPullPhone rejects) must NOT write permanent zalo-sync marker.
  const failedReq = await syncFixture(t, { dataRoot: root.root, rejectRequest: true });
  failedReq.listener.emit('cipher_key', 'key');
  await failedReq.sync.idle();
  assert.ok(!(await readdir(root.root)).includes(`zalo-sync-${mapping[11]}.json`));
  assert.ok(failedReq.events.some((e) => e.event === 'zalo_sync' && e.stage === 'failed' && e.can_retry === true));

  // 2. Stale/valid pendingTransfer + repair:true clears pending and requests a fresh transfer.
  const pair = generateKeyPairSync('rsa', {
    modulusLength: 2048,
    privateKeyEncoding: { type: 'pkcs1', format: 'pem' },
    publicKeyEncoding: { type: 'spki', format: 'der' },
  });
  const stalePending = {
    version: 1,
    account: mapping[11],
    receivedAt: Date.now(),
    privateKey: pair.privateKey,
    data: { public_key: pair.publicKey.toString('base64'), url: 'https://files.zalo.me/expired' },
  };
  const f = await syncFixture(t, { dataRoot: root.root, pendingTransfer: stalePending, importError: true });
  f.listener.emit('cipher_key', 'key');
  await f.sync.idle();
  assert.equal(f.imports, 1);
  assert.equal(f.requests.length, 0);
  // Explicit repair retry clears stale pending and sends fresh chatHubPullPhone!
  assert.equal(await f.sync.retry({ repair: true }), true);
  assert.equal(f.requests.length, 1);
  assert.ok(f.saved.includes(null), 'repair retry must clear stale pendingTransfer');
  assert.ok(f.events.some((e) => e.event === 'zalo_sync' && e.stage === 'awaiting_phone'));

  // 3. Offline retry emits explicit zalo_sync failure instead of silent no-op.
  const off = await syncFixture(t, { rejectRequest: true });
  off.listener.emit('cipher_key', 'key');
  await off.sync.idle();
  off.listener.ws = null;
  const beforeLen = off.events.length;
  assert.equal(await off.sync.retry({ repair: true }), false);
  assert.ok(off.events.slice(beforeLen).some((e) => e.event === 'zalo_sync' && e.reason === 'OFFLINE'));
});

test('transfer_after_login temp_key arrives while preparing and uses arrival-time cipherKey', async (t) => {
  const f = await fixture(t);
  const listener = new EventEmitter();
  listener.ws = new EventEmitter();
  listener.cipherKey = 'initial-key';
  let releasePrepare;
  const prepareGate = new Promise((r) => {
    releasePrepare = r;
  });
  const requests = [];
  const decodeKeys = [];
  const api = {
    listener,
    getOwnId: () => mapping[11],
    getContext: () => ({ imei: 'device-1' }),
    zpwServiceMap: { file: ['https://files.zalo.me'] },
    custom(name, cb) {
      api[name] = (props) =>
        cb({
          ctx: api.getContext(),
          props,
          utils: {
            encodeAES: (s) => s,
            makeURL: (url, p) => {
              const u = new URL(url);
              for (const [k, v] of Object.entries(p || {})) u.searchParams.set(k, v);
              return u;
            },
            request: async (url) => {
              requests.push(new URL(url));
              return {};
            },
            resolve: async () => ({}),
          },
        });
    },
  };
  const sync = syncModule.attachPhoneSync(api, () => {}, () => {}, {
    decodeEventData: async (parsed, cipherKey) => {
      decodeKeys.push(cipherKey);
      return JSON.parse(parsed.data);
    },
    trace: () => {},
    prepare: async () => {
      await prepareGate;
      return { restore: async () => undefined, import: async () => archiveModule.openPhoneArchive(f.root, f.options), close: async () => {} };
    },
  });
  t.after(() => sync.close());

  listener.emit('cipher_key', 'initial-key');
  // Control frame arrives while prepare() is still pending, then cipherKey rotates immediately.
  const body = Buffer.from(
    JSON.stringify({
      encrypt: 0,
      data: JSON.stringify({ data: { controls: [{ content: { act_type: 'transfer_msg', act: 'transfer_after_login', data: { imei: 'device-1', temp_key: 'fresh-temp-key' } } }] } }),
    })
  );
  listener.ws.emit('message', Buffer.concat([Buffer.from([1, 89, 2, 0]), body]));
  listener.cipherKey = 'rotated-key';
  // Give controlChain microtask a tick to decode before releasing prepare.
  await new Promise((r) => setTimeout(r, 10));
  releasePrepare();
  await sync.idle();

  assert.deepEqual(decodeKeys, ['initial-key']);
  assert.equal(requests.length, 1);
  const sentParams = JSON.parse(requests[0].searchParams.get('params'));
  assert.equal(sentParams.temp_key, 'fresh-temp-key');
});

test('transfer_sync2 fails fast with unsupported_v2 stage instead of waiting for timeout', async (t) => {
  const f = await syncFixture(t, { timeoutMs: 60_000 });
  f.listener.emit('cipher_key', 'key');
  await f.sync.idle();
  assert.equal(f.sync.pending(), true);
  await f.control({ act_type: 'transfer_sync2', act: 'upload_batch', data: {} });
  assert.equal(f.sync.pending(), false);
  const syncEvt = f.events.find((e) => e.event === 'zalo_sync' && e.stage === 'unsupported_v2');
  assert.ok(syncEvt);
  assert.equal(syncEvt.reason, 'SYNC_V2_UNSUPPORTED');
  assert.equal(syncEvt.can_retry, true);
});


test('preparePhoneImporter close() resolves immediately on spawn error and retry() while idle emits preparing', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'chathub-spawn-err-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const importer = await transfer.preparePhoneImporter(
    { getOwnId: () => mapping[11], getContext: () => ({ cookie: null }) },
    root,
    {
      findCandidates: async () => [{ exe: join(root, 'does-not-exist.exe'), addon: 'stub', mode: 'node-napi', version: 'Zalo-26.11.20' }],
    }
  );
  await assert.rejects(importer.ensureDecoder(), /ChatHub Portable/i);
  // close() must settle promptly even after spawn error.
  await Promise.race([
    importer.close(),
    new Promise((_, reject) => setTimeout(() => reject(new Error('close hung')), 2000)),
  ]);

  // retry() before cipher_key (state === 'idle') emits stage: 'preparing' with can_retry: true.
  const f = await syncFixture(t);
  assert.equal(await f.sync.retry({ repair: true }), false);
  const idleEvt = f.events.find((e) => e.event === 'zalo_sync' && e.stage === 'preparing' && e.reason === 'NOT_READY');
  assert.ok(idleEvt);
  assert.equal(idleEvt.can_retry, true);
});


test('phone archive preserves format-1 call-log messages (MsgType 12) for structured call normalization', async (t) => {
  const { normalizeMessage } = await import('./normalize.mjs');
  const f = await fixture(t, 1);
  const db = new DatabaseSync(join(f.root, '22.db'));
  db.prepare('INSERT INTO ChatContent VALUES(?,?,?,?,?,?,?,?,?)').run(
    22n,
    9007199254741111n,
    77n,
    '',
    2500,
    12,
    Buffer.from('call-blob'),
    1,
    0
  );
  db.close();
  const archive = await archiveModule.openPhoneArchive(f.root, {
    ...f.options,
    expectedMessages: 7,
    parseBinNet: async (blobs) =>
      blobs.map((b) =>
        b ? { data: { action: 'recommened.calltime', params: JSON.stringify({ calltype: 1, duration: 95 }) } } : null
      ),
  });
  t.after(() => archive.close());
  const page = await archive.page({ thread_id: mapping[22], thread_type: 0, before: 3000, limit: 1 });
  const normalized = normalizeMessage(page.messages[0]);
  assert.equal(normalized.text, 'Cuộc gọi video (01:35)');
  assert.deepEqual(normalized.call, { mode: 'video', state: 'ended', duration_sec: 95 });
});
