import {open,readdir,stat,mkdtemp,mkdir,rm,readFile,writeFile,rename} from 'node:fs/promises';
import {join,dirname} from 'node:path';
import {fileURLToPath} from 'node:url';
import {spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {openPhoneArchive} from './phone-archive.mjs';

function backupURL(value) {
  let u;try{u=new URL(value);}catch{throw Object.assign(new Error('Invalid backup URL'),{detail:'DOWNLOAD_URL'});}
  if(u.protocol!=='https:' || u.username || u.password || (u.port&&u.port!=='443') ||
    !['zalo.me','zaloapp.com','zadn.vn','zdn.vn','zaloapp.com.vn'].some(h=>u.hostname===h||u.hostname.endsWith('.'+h)))throw Object.assign(new Error('Invalid backup URL host'),{detail:'DOWNLOAD_HOST'});
  return u;
}
export async function downloadPhoneBackup(url,output,checksum,{cookie,fetch=globalThis.fetch,maxBytes=512*1024*1024,signal}={}) {
  let stage='DOWNLOAD_CHECKSUM_FORMAT';
  try {
  const checksumAlgorithms={32:'md5',40:'sha1',64:'sha256'};
  if(checksum && (!/^[a-f\d]+$/i.test(checksum)||!checksumAlgorithms[checksum.length]))throw new Error('Unsupported backup checksum');
  const hash=checksum?createHash(checksumAlgorithms[checksum.length]):null;
  const deadline=AbortSignal.timeout(10*60_000),abort=signal?AbortSignal.any([signal,deadline]):deadline;
  let target=backupURL(url),response;
  for(let n=0;n<=5;n++) {
    stage='DOWNLOAD_COOKIE';let cookies=await cookie?.getCookieString(target.href)||'';
    // Zalo PC authenticates phone backup downloads using its auth-domain cookie.
    // Restrict this exception to the observed backup service, including redirects.
    if(target.hostname==='trans-bin.zaloapp.com') {
      const auth=(await cookie?.getCookieString('https://chat.zalo.me/')||'').split(/;\s*/).find(c=>c.startsWith('zpw_sek='));
      if(auth)cookies=[...cookies.split(/;\s*/).filter(c=>c&&!c.startsWith('zpw_sek=')),auth].join('; ');
    }
    stage='DOWNLOAD_NETWORK';response=await fetch(target,{redirect:'manual',signal:abort,headers:{Cookie:cookies,Referer:'https://chat.zalo.me/'}});
    if([301,302,303,307,308].includes(response.status)) {
      stage='DOWNLOAD_REDIRECT';
      await response.body?.cancel();target=backupURL(new URL(response.headers.get('location')||'',target));
      if(n===5)throw new Error('Too many backup redirects');
    } else break;
  }
  if(!response.ok){await response.body?.cancel();throw Object.assign(new Error('Backup HTTP failure'),{detail:'DOWNLOAD_HTTP',status:response.status});}
  stage='DOWNLOAD_BODY';if(!response.body)throw new Error('Missing backup body');
  stage='DOWNLOAD_SIZE';if(Number(response.headers.get('content-length'))>maxBytes){await response.body.cancel();throw new Error('Backup size limit');}
  stage='DOWNLOAD_DISK';
  const file=await open(output,'wx',0o600);let size=0;
  try {
    stage='DOWNLOAD_BODY';
    for await(const chunk of response.body) {
      stage='DOWNLOAD_SIZE';
      size+=chunk.length;if(size>maxBytes)throw new Error('Backup size limit');
      hash?.update(chunk);
      stage='DOWNLOAD_DISK';
      let offset=0;while(offset<chunk.length){const r=await file.write(chunk,offset,chunk.length-offset);if(!r.bytesWritten)throw new Error('Backup disk write failed');offset+=r.bytesWritten;}
      stage='DOWNLOAD_BODY';
    }
    stage='DOWNLOAD_DISK';
    await file.sync();
    stage='DOWNLOAD_EMPTY';
    if(!size)throw new Error('Empty backup');
    stage='DOWNLOAD_CHECKSUM';
    if(hash && hash.digest('hex')!==checksum.toLowerCase())throw new Error('Backup checksum mismatch');
  } finally {await file.close();}
  }catch(e){const detail=['DOWNLOAD_URL','DOWNLOAD_HOST','DOWNLOAD_HTTP'].includes(e.detail)?e.detail:stage;throw Object.assign(new Error(detail),{detail,status:Number.isInteger(e.status)?e.status:undefined});}
}

async function installedDecoder() {
  const base=join(process.env.LOCALAPPDATA||'','Programs','Zalo');
  const versions=(await readdir(base,{withFileTypes:true})).filter(d=>d.isDirectory()&&/^Zalo-\d+(\.\d+)+$/.test(d.name)).map(d=>d.name).sort((a,b)=>b.localeCompare(a,undefined,{numeric:true}));
  for(const version of versions) {
    const root=join(base,version),exe=join(root,'Zalo.exe');
    const addon=join(root,'resources','app.asar.unpacked','native','nativelibs','db-cross-v4','prebuilt','window','electron_x86','db-cross-v4-native.node');
    if(!await stat(addon).catch(()=>null))continue;
    const f=await open(exe,'r');let enabled=false;
    try {
      const head=Buffer.alloc(512);await f.read(head,0,head.length,0);
      const pe=Buffer.alloc(6);await f.read(pe,0,6,head.readUInt32LE(60));
      if(head.toString('ascii',0,2)!=='MZ'||pe.toString('ascii',0,4)!=='PE\0\0'||pe.readUInt16LE(4)!==0x14c)continue;
      const marker=Buffer.from('dL7pKGdnNz796PbbjQWNKmHXBZaB9tsX'),buffer=Buffer.alloc(1024*1024);let tail=Buffer.alloc(0),position=0;
      for(;;) {
        const {bytesRead}=await f.read(buffer,0,buffer.length,position);if(!bytesRead)break;position+=bytesRead;
        const data=Buffer.concat([tail,buffer.subarray(0,bytesRead)]),at=data.indexOf(marker);
        if(at>=0&&data.length>=at+marker.length+3){enabled=data[at+marker.length]===1&&data[at+marker.length+1]>0&&data[at+marker.length+2]===49;break;}
        tail=Buffer.from(data.subarray(Math.max(0,data.length-80)));
      }
    } finally {await f.close();}
    if(enabled)return {exe,addon};
  }
  throw new Error('Cần bản Zalo PC tương thích được cài trên máy để đọc bản sao điện thoại.');
}

export async function preparePhoneImporter(api,dataRoot,{fetch=globalThis.fetch}={}) {
  const accountId=String(api.getOwnId?.()||'');
  if(accountId&&!/^\d{1,40}$/.test(accountId))throw new Error('Invalid account');
  const runtime=await installedDecoder();let root=await mkdtemp(join(dataRoot,'zalo-phone-'));
  const cache=accountId?join(dataRoot,`zalo-history-${accountId}`):undefined;
  const helper=fileURLToPath(new URL('./phone-native.cjs',import.meta.url)),controller=new AbortController(),children=new Set();
  let archive,closed=false,imported=false,published=false;
  function native(request) {
    if(closed)return Promise.reject(new Error('Phone importer closed'));
    const env={SystemRoot:process.env.SystemRoot,WINDIR:process.env.WINDIR,PATH:process.env.PATH,ELECTRON_RUN_AS_NODE:'1',USERPROFILE:root,APPDATA:root,LOCALAPPDATA:root,TEMP:root,TMP:root};
    return new Promise((resolve,reject)=>{
      const child=spawn(runtime.exe,[helper],{windowsHide:true,cwd:root,env,stdio:['pipe','pipe','pipe']});children.add(child);
      let output='',bytes=0,settled=false;
      const timer=setTimeout(()=>{child.kill();finish(new Error('Native import timeout'));},120_000);
      function finish(error,result){if(settled)return;settled=true;clearTimeout(timer);children.delete(child);error?reject(error):resolve(result);}
      child.on('error',()=>finish(new Error('Native helper unavailable')));
      child.stdin.on('error',()=>{});
      child.stdout.on('data',chunk=>{bytes+=chunk.length;if(bytes>16*1024*1024){child.kill();finish(new Error('Native output limit'));}else output+=chunk;});
      child.stderr.on('data',chunk=>{bytes+=chunk.length;if(bytes>16*1024*1024){child.kill();finish(new Error('Native output limit'));}});
      child.on('close',code=>{
        if(code!==0)return finish(new Error('Native decoder rejected archive'));
        try{const line=output.split('\n').filter(s=>s.startsWith('CHATHUB_NATIVE:')).at(-1);const result=JSON.parse(line.slice(15));if(result?.ok===false)throw new Error();finish(null,result);}catch{finish(new Error('Invalid native result'));}
      });
      child.stdin.end(JSON.stringify({...request,addon:runtime.addon}));
    });
  }
  const result={
    async restore(account) {
      if(!cache)return;
      const path=join(cache,'manifest.json');
      const info=await stat(path).catch(e=>{if(e.code==='ENOENT')return;throw e;});
      if(!info)return;
      if(info.size>16*1024*1024)throw new Error('Invalid cache manifest');
      const metadata=JSON.parse(await readFile(path,'utf8'));
      if(metadata.version!==1||metadata.account!==String(account)||!metadata.mappings)throw new Error('Archive account mismatch');
      archive=await openPhoneArchive(join(cache,'decoded'),{...metadata,account,parseBinNet:blobs=>native({op:'parse',blobs})});
      return archive;
    },
    async import(data,privateKey,account) {
      if(imported||closed)throw new Error('Phone archive already attempted');imported=true;
      let stage='BACKUP_METADATA';
      try {
      const info=typeof data.db_info==='string'?JSON.parse(data.db_info):data.db_info;
      const format=info?.db_format??0;
      if(![0,1].includes(format))throw new Error('Định dạng bản sao Zalo chưa được hỗ trợ.');
      const counts=info.origin_db||info.backup_db;
      if(!counts||!Number.isSafeInteger(counts.msg_total)||!Number.isSafeInteger(counts.msg_thread)||counts.msg_total<=0||counts.msg_thread<=0)throw new Error('Thông tin bản sao Zalo rỗng hoặc chưa hợp lệ.');
      if(typeof data.encrypted_key!=='string'||data.encrypted_key.length>1024)throw new Error('Invalid backup encryption key');
      const input=join(root,'encrypted.bin'),decoded=join(root,'decoded');await mkdir(decoded);
      stage='BACKUP_DOWNLOAD';
      await downloadPhoneBackup(data.url,input,String(data.checksum_code||data.checksum||''),{cookie:api.getContext().cookie,fetch,signal:controller.signal});
      stage='BACKUP_DECODE';
      await native({op:'decode',format,input,output:format===1?decoded:join(decoded,'backup.db'),privateKey,encryptedKey:data.encrypted_key});
      stage='ARCHIVE_VALIDATE';
      archive=await openPhoneArchive(decoded,{format,rawUid:data.uid,account,expectedMessages:counts.msg_total,expectedThreads:counts.msg_thread,
        mapIds:(fids,gids)=>api.chatHubMapPhoneIds({fids,gids}),parseBinNet:blobs=>native({op:'parse',blobs})});
      if(closed){archive.close();throw new Error('Phone importer closed');}
      for(const thread of archive.threads)await archive.page({thread_id:thread.id,thread_type:thread.type,before:Date.now(),limit:1});
      // Encrypted transport file is no longer needed after verified import.
      await rm(input);
      if(cache) {
        stage='CACHE_SAVE';
        const metadata=archive.metadata;
        await writeFile(join(root,'manifest.json'),JSON.stringify(metadata),{flag:'wx',mode:0o600});
        archive.close();await rename(root,cache);root=cache;published=true;
        archive=await openPhoneArchive(join(cache,'decoded'),{...metadata,account,parseBinNet:blobs=>native({op:'parse',blobs})});
      }
      return archive;
      }catch(e){e.code=stage;throw e;}
    },
    async close(){closed=true;controller.abort();archive?.close();for(const child of children)child.kill();await Promise.allSettled([...children].map(child=>new Promise(resolve=>child.once('close',resolve))));if(!published)await rm(root,{recursive:true,force:true}).catch(()=>{});}
  };
  try{await native({op:'probe'});return result;}catch(e){await result.close();throw e;}
}
