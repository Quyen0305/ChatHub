import {generateKeyPair,createPublicKey} from 'node:crypto';
import {promisify} from 'node:util';
import {hostname} from 'node:os';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {preparePhoneImporter} from './phone-transfer.mjs';

const generate=promisify(generateKeyPair);
const importReasons=new Set(['DOWNLOAD_URL','DOWNLOAD_HOST','DOWNLOAD_CHECKSUM_FORMAT','DOWNLOAD_COOKIE','DOWNLOAD_NETWORK','DOWNLOAD_REDIRECT','DOWNLOAD_HTTP','DOWNLOAD_BODY','DOWNLOAD_SIZE','DOWNLOAD_DISK','DOWNLOAD_EMPTY','DOWNLOAD_CHECKSUM','PENDING_INVALID','SESSION_SAVE']);
export function createPhoneTrace(dataRoot,account) {
  let pending=Promise.resolve(),events=[];
  const stages=new Set(['preparing','restoring','cache_opened','request_blocked','request_sent','request_accepted','request_rejected','control','phone_confirmed','backup_received','imported','import_failed','transfer_resumed','failed','timeout','decode_error','retry_requested','closed']);
  const kinds=new Set(['transfer_msg','syncmsgmb','transfer_sync2']);
  const actions=new Set(['transfer_after_login','user_confirm','transfer_error','syncmsg_info','transfer_status','upload_batch']);
  function record(stage,fields={}) {
    const event={at:new Date().toISOString(),stage:stages.has(stage)?stage:'diagnostic'};
    for(const name of ['code','user_action','status','format','threads','messages','cmd','controls'])if(Number.isSafeInteger(fields[name]))event[name]=fields[name];
    for(const name of ['key_match','pc_match','has_url','has_encrypted_key'])if(typeof fields[name]==='boolean')event[name]=fields[name];
    if(kinds.has(fields.kind))event.kind=fields.kind;
    if(actions.has(fields.action))event.action=fields.action;
    if(importReasons.has(fields.reason))event.reason=fields.reason;
    events.push(event);events=events.slice(-64);
    if(dataRoot&&/^\d{1,40}$/.test(account)) {
      const body=JSON.stringify({version:1,events});
      pending=pending.then(()=>writeFile(join(dataRoot,`zalo-sync-diagnostic-${account}.json`),body,{mode:0o600})).catch(()=>{});
    }
  }
  record.flush=()=>pending;return record;
}
export function attachPhoneSync(api,receive,emit,{decodeEventData,dataRoot,prepare=()=>preparePhoneImporter(api,dataRoot),timeoutMs=10*60_000,trace,pendingTransfer,savePending}={}) {
  const listener=api.listener,account=String(api.getOwnId()),pcName=hostname();
  let attempted=false,retried=false,startPending=false,closed=false,state='idle',key,importer,archive,timer,tempKey='',socket,chain=Promise.resolve(),selected;
  const note=trace||createPhoneTrace(dataRoot,account);
  const status=text=>emit({event:'status',text:'Zalo: '+text});
  api.custom('chatHubPullPhone',async({ctx,utils,props})=>{
    const params=utils.encodeAES(JSON.stringify({pc_name:pcName,public_key:props.publicKey,from_seq_id:0,is_retry:0,min_seq_id:0,temp_key:props.tempKey,imei:ctx.imei}));
    if(!params)throw new Error('Phone request encryption failed');
    return utils.resolve(await utils.request(utils.makeURL(api.zpwServiceMap.file[0]+'/api/message/pull_mobile_msg',{params}),{method:'GET'}));
  });
  api.custom('chatHubMapPhoneIds',async({ctx,utils,props})=>{
    const params=utils.encodeAES(JSON.stringify(props));if(!params)throw new Error('ID mapping encryption failed');
    const auth=(await ctx.cookie?.getCookieString('https://chat.zalo.me/')||'').split(/;\s*/).find(c=>c.startsWith('zpw_sek='))||'';
    // Reuse default content-type; adding Content-Type duplicates it in zca-js headers.
    return utils.resolve(await utils.request(utils.makeURL('https://zwid.api.zalo.me/api/znoise'),{method:'POST',redirect:'error',headers:{Cookie:auth},body:new URLSearchParams({params}).toString()}));
  });
  function fail(text) {
    if(closed||state==='done')return;
    state='done';clearTimeout(timer);key=undefined;
    archive?.close();archive=undefined;
    note('failed');
    status(text+' Không tự lặp yêu cầu đồng bộ điện thoại.');
    void importer?.close().catch(()=>{});
  }
  async function publish(candidate) {
    archive=candidate;
    for(const thread of candidate.threads) {
      if(closed)return;
      const page=await candidate.page({thread_id:thread.id,thread_type:thread.type,before:Date.now(),limit:selected?.id===thread.id&&selected.type===thread.type?100:1});
      if(closed)return;
      for(const message of page.messages)receive(message);
      emit({event:'history_available',thread_id:thread.id,thread_type:thread.type});
    }
    state='done';
    note('imported',{threads:candidate.threads.length,messages:candidate.messageCount});
    status('đã mở lịch sử lưu trên máy. Cuộn lên để đọc tin cũ; một số loại tin, ảnh/tệp có thể chưa hiển thị đầy đủ.');
  }
  async function clearPending() {
    try {await savePending?.(null);pendingTransfer=undefined;}
    catch {note('import_failed',{reason:'SESSION_SAVE'});}
  }
  async function importTransfer(transfer) {
    state='importing';clearTimeout(timer);
    try {
      if(transfer.version!==1||transfer.account!==account||!Number.isSafeInteger(transfer.receivedAt)||Date.now()-transfer.receivedAt>86400_000||transfer.receivedAt>Date.now()+300_000||
        typeof transfer.privateKey!=='string'||transfer.privateKey.length>4096||Buffer.byteLength(JSON.stringify(transfer))>128*1024||
        createPublicKey(transfer.privateKey).export({type:'spki',format:'der'}).toString('base64')!==transfer.data?.public_key)
        throw Object.assign(new Error('Invalid pending transfer'),{detail:'PENDING_INVALID'});
      status('đang tải và kiểm tra bản sao tin nhắn từ điện thoại…');
      const candidate=await importer.import(transfer.data,transfer.privateKey,account);key=undefined;
      if(closed){candidate.close();return;}
      await clearPending();
      if(closed){candidate.close();return;}
      await publish(candidate);
    } catch(e) {
      const reason=importReasons.has(e.detail)?e.detail:undefined;
      note('import_failed',{reason,status:e.status});
      const code=/^[A-Z_]{2,40}$/.test(e.code||'')?e.code:'ARCHIVE_READ';
      fail(`Chưa nhập được bản sao điện thoại (${reason||code}). Tin đang có vẫn được giữ.`);
    }
  }
  async function start(repair=false) {
    if(attempted||closed)return;attempted=true;startPending=true;state='preparing';
    note('preparing');
    try {
      importer=await prepare();
      if(closed){await importer.close();return;}
      state='restoring';
      note('restoring');
      const cached=await importer.restore?.(account);
      if(closed){cached?.close();return;}
      if(cached){note('cache_opened');if(pendingTransfer)await clearPending();await publish(cached);return;}
      if(pendingTransfer){note('transfer_resumed');await importTransfer(pendingTransfer);return;}
      if(dataRoot) {
        if(!/^\d{1,40}$/.test(account))throw new Error('Invalid account');
        try {await writeFile(join(dataRoot,`zalo-sync-${account}.json`),JSON.stringify({version:1,attempted:true}),{flag:repair?'w':'wx',mode:0o600});}
        catch(e){if(e.code!=='EEXIST')throw e;note('request_blocked');fail('Lượt đồng bộ điện thoại trước chưa hoàn tất; chưa có bản lịch sử hợp lệ trên máy.');return;}
      }
      const pair=await generate('rsa',{modulusLength:2048,publicKeyEncoding:{type:'spki',format:'der'},privateKeyEncoding:{type:'pkcs1',format:'pem'}});
      if(closed)return;
      key={publicKey:pair.publicKey.toString('base64'),privateKey:pair.privateKey};state='waiting';
      timer=setTimeout(()=>{note('timeout');fail('Chưa nhận được bản sao từ điện thoại; lịch sử máy chủ và tin mới vẫn hoạt động.');},timeoutMs);
      status('đang yêu cầu đồng bộ từ điện thoại. Hãy xác nhận trên điện thoại nếu Zalo yêu cầu.');
      note('request_sent');await api.chatHubPullPhone({publicKey:key.publicKey,tempKey});note('request_accepted');
    } catch(e) {
      if(state==='preparing')fail('Chưa khởi động được bộ đọc bản sao; cần Zalo PC tương thích cài trên máy.');
      else if(state==='waiting'){const code=Number(e.code);note('request_rejected',{code:Number.isSafeInteger(code)?code:0});fail('Máy chủ chưa chấp nhận yêu cầu đồng bộ điện thoại'+(Number.isSafeInteger(code)?` (mã ${code})`:'')+'.');}
      else fail('Chưa mở được lịch sử lưu trên máy (CACHE_READ); bản lưu vẫn được giữ.');
    } finally {startPending=false;}
  }
  async function control(content) {
    if(closed||!content||!['transfer_msg','syncmsgmb','transfer_sync2'].includes(content.act_type))return;
    let data=content.data;
    if(typeof data==='string'){try{data=JSON.parse(data);}catch{return;}}
    if(!data||typeof data!=='object')return;
    note('control',{kind:content.act_type,action:content.act,key_match:Boolean(key&&data.public_key===key.publicKey),pc_match:data.pc_name===pcName,user_action:data.user_action,status:data.status,code:Number(data.error_code)});
    if(content.act_type==='transfer_sync2')return;
    if(content.act==='transfer_after_login') {
      if(data.imei===api.getContext().imei&&typeof data.temp_key==='string'&&data.temp_key.length<=1024&&state!=='done')tempKey=data.temp_key;
      return;
    }
    if(state!=='waiting'||!key||data.public_key!==key.publicKey)return;
    if(content.act==='user_confirm'&&data.pc_name===pcName) {
      if(data.user_action===0)fail('Bạn đã từ chối đồng bộ trên điện thoại.');
      else if(data.user_action===2)fail('Điện thoại đang khôi phục tin nhắn, chưa thể chuyển bản sao.');
      else if([1,3].includes(data.user_action)){note('phone_confirmed');status('đã xác nhận, đang chờ điện thoại tạo bản sao.');}
    } else if(content.act==='transfer_error'&&data.pc_name===pcName) {
      if(Number(data.error_code)!==0&&data.error_code!=null)fail('Điện thoại báo lỗi khi tạo bản sao tin nhắn.');
      else if(data.status===2)status('đang chờ điện thoại hoạt động để chuyển bản sao.');
    } else if(content.act==='syncmsg_info') {
      state='importing';clearTimeout(timer);
      note('backup_received',{has_url:typeof data.url==='string',has_encrypted_key:typeof data.encrypted_key==='string'});
      try {
        const transfer={version:1,account,receivedAt:Date.now(),privateKey:key.privateKey,data:Object.fromEntries(['public_key','uid','url','checksum_code','checksum','db_info','encrypted_key'].filter(k=>data[k]!==undefined).map(k=>[k,data[k]]))};
        if(Buffer.byteLength(JSON.stringify(transfer))>128*1024)throw new Error('Transfer metadata limit');
        await savePending?.(transfer);pendingTransfer=transfer;
        if(!closed)await importTransfer(transfer);
      } catch {note('import_failed',{reason:'SESSION_SAVE'});fail('Chưa lưu được lượt chuyển an toàn (SESSION_SAVE).');}
    }
  }
  async function frame(buffer) {
    if(closed||!Buffer.isBuffer(buffer)||buffer.length<5||buffer.length>8*1024*1024||buffer[0]!==1||![601,603].includes(buffer.readUInt16LE(1))||buffer[3]!==0)return;
    try {
      const decoded=await decodeEventData(JSON.parse(buffer.subarray(4).toString()),listener.cipherKey);
      for(const item of decoded?.data?.controls||[])await control(item?.content);
    } catch {note('decode_error');}
  }
  function enqueue(buffer){
    if(closed||['done','importing'].includes(state)||!Buffer.isBuffer(buffer)||buffer.length<5||buffer.length>8*1024*1024||buffer[0]!==1||![601,603].includes(buffer.readUInt16LE(1))||buffer[3]!==0)return;
    chain=chain.then(()=>frame(buffer)).catch(()=>{});
  }
  function observe() {
    if(socket===listener.ws)return;
    socket?.off('message',enqueue);socket=listener.ws;socket?.on('message',enqueue);
  }
  function onKey(){const work=start();chain=chain.then(()=>work);}
  listener.on('connected',observe);listener.on('cipher_key',onKey);observe();
  return {archive:()=>archive,pending:()=>!['idle','done'].includes(state),idle:async()=>{await chain;await note.flush?.();},
    async retry(){
      if(closed||retried||startPending||archive||state!=='done'||!listener.ws)return false;
      retried=true;note('retry_requested');await importer?.close();attempted=false;
      const work=start(true);chain=chain.then(()=>work);await work;return true;
    },
    async openThread(id,type){
      selected={id,type};
      const page=await archive?.page({thread_id:id,thread_type:type,before:Date.now(),limit:100});
      if(!closed)for(const message of page?.messages||[])receive(message);
    },
    async close(){closed=true;state='done';clearTimeout(timer);key=undefined;listener.off('connected',observe);listener.off('cipher_key',onKey);socket?.off('message',enqueue);archive?.close();await importer?.close();note('closed');await note.flush?.();}
  };
}
