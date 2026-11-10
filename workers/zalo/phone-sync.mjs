import {generateKeyPair} from 'node:crypto';
import {promisify} from 'node:util';
import {hostname} from 'node:os';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {preparePhoneImporter} from './phone-transfer.mjs';

const generate=promisify(generateKeyPair);
export function attachPhoneSync(api,receive,emit,{decodeEventData,dataRoot,prepare=()=>preparePhoneImporter(api,dataRoot),timeoutMs=10*60_000}={}) {
  const listener=api.listener,account=String(api.getOwnId()),pcName=hostname();
  let attempted=false,closed=false,state='idle',key,importer,archive,timer,tempKey='',socket,chain=Promise.resolve(),selected;
  const status=text=>emit({event:'status',text:'Zalo: '+text});
  api.custom('chatHubPullPhone',async({ctx,utils,props})=>{
    const params=utils.encodeAES(JSON.stringify({pc_name:pcName,public_key:props.publicKey,from_seq_id:0,is_retry:0,min_seq_id:0,temp_key:props.tempKey,imei:ctx.imei}));
    if(!params)throw new Error('Phone request encryption failed');
    return utils.resolve(await utils.request(utils.makeURL(api.zpwServiceMap.file[0]+'/api/message/pull_mobile_msg',{params}),{method:'GET'}));
  });
  api.custom('chatHubMapPhoneIds',async({utils,props})=>{
    const params=utils.encodeAES(JSON.stringify(props));if(!params)throw new Error('ID mapping encryption failed');
    return utils.resolve(await utils.request(utils.makeURL('https://zwid.api.zalo.me/api/znoise'),{method:'POST',headers:{'Content-Type':'application/x-www-form-urlencoded'},body:new URLSearchParams({params}).toString()}));
  });
  function fail(text) {
    if(closed||state==='done')return;
    state='done';clearTimeout(timer);key=undefined;
    archive?.close();archive=undefined;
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
    status('đã mở lịch sử lưu trên máy. Cuộn lên để đọc tin cũ; một số loại tin, ảnh/tệp có thể chưa hiển thị đầy đủ.');
  }
  async function start() {
    if(attempted||closed)return;attempted=true;state='preparing';
    try {
      importer=await prepare();
      if(closed){await importer.close();return;}
      state='restoring';
      const cached=await importer.restore?.(account);
      if(closed){cached?.close();return;}
      if(cached){await publish(cached);return;}
      if(dataRoot) {
        if(!/^\d{1,40}$/.test(account))throw new Error('Invalid account');
        try {await writeFile(join(dataRoot,`zalo-sync-${account}.json`),JSON.stringify({version:1,attempted:true}),{flag:'wx',mode:0o600});}
        catch(e){if(e.code!=='EEXIST')throw e;fail('Lượt đồng bộ điện thoại trước chưa hoàn tất; chưa có bản lịch sử hợp lệ trên máy.');return;}
      }
      const pair=await generate('rsa',{modulusLength:2048,publicKeyEncoding:{type:'spki',format:'der'},privateKeyEncoding:{type:'pkcs1',format:'pem'}});
      if(closed)return;
      key={publicKey:pair.publicKey.toString('base64'),privateKey:pair.privateKey};state='waiting';
      timer=setTimeout(()=>fail('Chưa nhận được bản sao từ điện thoại; lịch sử máy chủ và tin mới vẫn hoạt động.'),timeoutMs);
      status('đang yêu cầu đồng bộ từ điện thoại. Hãy xác nhận trên điện thoại nếu Zalo yêu cầu.');
      await api.chatHubPullPhone({publicKey:key.publicKey,tempKey});
    } catch {
      if(state==='preparing')fail('Chưa khởi động được bộ đọc bản sao; cần Zalo PC tương thích cài trên máy.');
      else if(state==='waiting')fail('Máy chủ chưa chấp nhận yêu cầu đồng bộ điện thoại.');
      else fail('Chưa mở được lịch sử lưu trên máy (CACHE_READ); bản lưu vẫn được giữ.');
    }
  }
  async function control(content) {
    if(closed||!content||!['transfer_msg','syncmsgmb'].includes(content.act_type))return;
    let data=content.data;
    if(typeof data==='string'){try{data=JSON.parse(data);}catch{return;}}
    if(!data||typeof data!=='object')return;
    if(content.act==='transfer_after_login') {
      if(data.imei===api.getContext().imei&&typeof data.temp_key==='string'&&data.temp_key.length<=1024&&state!=='done')tempKey=data.temp_key;
      return;
    }
    if(state!=='waiting'||!key||data.public_key!==key.publicKey)return;
    if(content.act==='user_confirm'&&data.pc_name===pcName) {
      if(data.user_action===0)fail('Bạn đã từ chối đồng bộ trên điện thoại.');
      else if(data.user_action===2)fail('Điện thoại đang khôi phục tin nhắn, chưa thể chuyển bản sao.');
      else if([1,3].includes(data.user_action))status('đã xác nhận, đang chờ điện thoại tạo bản sao.');
    } else if(content.act==='transfer_error'&&data.pc_name===pcName) {
      if(Number(data.error_code)!==0&&data.error_code!=null)fail('Điện thoại báo lỗi khi tạo bản sao tin nhắn.');
      else if(data.status===2)status('đang chờ điện thoại hoạt động để chuyển bản sao.');
    } else if(content.act==='syncmsg_info') {
      state='importing';clearTimeout(timer);
      try {
        status('đang tải và kiểm tra bản sao tin nhắn từ điện thoại…');
        const candidate=await importer.import(data,key.privateKey,account);key=undefined;
        if(closed){candidate.close();return;}
        await publish(candidate);
      } catch(e) {const code=/^[A-Z_]{2,40}$/.test(e.code||'')?e.code:'ARCHIVE_READ';fail(`Chưa nhập được bản sao điện thoại (${code}). Tin đang có vẫn được giữ.`);}
    }
  }
  async function frame(buffer) {
    if(closed||!Buffer.isBuffer(buffer)||buffer.length<5||buffer.length>8*1024*1024||buffer[0]!==1||![601,603].includes(buffer.readUInt16LE(1))||buffer[3]!==0)return;
    try {
      const decoded=await decodeEventData(JSON.parse(buffer.subarray(4).toString()),listener.cipherKey);
      for(const item of decoded?.data?.controls||[])await control(item?.content);
    } catch { /* Ignore unrelated or malformed transport events; existing listener stays in charge. */ }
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
  return {archive:()=>archive,pending:()=>!['idle','done'].includes(state),idle:()=>chain,
    async openThread(id,type){
      selected={id,type};
      const page=await archive?.page({thread_id:id,thread_type:type,before:Date.now(),limit:100});
      if(!closed)for(const message of page?.messages||[])receive(message);
    },
    async close(){closed=true;state='done';clearTimeout(timer);key=undefined;listener.off('connected',observe);listener.off('cipher_key',onKey);socket?.off('message',enqueue);archive?.close();await importer?.close();}
  };
}
