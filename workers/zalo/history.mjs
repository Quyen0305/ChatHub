// Zalo's listener history cursor is a message ID across all chats of one type.
// Keep requests serial per stream; never treat a page from another group as end.
export function attachHistory(api, receive, emit, {timeoutMs=20_000,archive=()=>undefined,cache=()=>undefined,phonePending=()=>false}={}) {
  const pending=new Map(), opened=new Set(), abandoned=new Set();
  let forwardScan;
  let started=false, startup=Promise.resolve(), busy=false, closed=false;
  function page(type,cursor,waitMs=timeoutMs) {
    return new Promise((resolve,reject)=>{
      if(closed || pending.has(type) || abandoned.has(type)) return reject(new Error('History stream unavailable'));
      const timer=setTimeout(()=>{pending.delete(type);abandoned.add(type);reject(new Error('History timeout'));},waitMs);
      pending.set(type,{resolve,reject,timer});
      try {api.listener.requestOldMessages(type,cursor);} catch(e){clearTimeout(timer);pending.delete(type);reject(e);}
    });
  }
  function onMessages(messages,type) {
    if(!Array.isArray(messages) || ![0,1].includes(type)) return;
    if(abandoned.delete(type)){for(const message of messages)receive(message);return;}
    const request=pending.get(type);
    if(request){clearTimeout(request.timer);pending.delete(type);request.resolve(messages);}
    else for(const message of messages)receive(message);
  }
  function reset() {
    // Transport reconnect is still the same login. Do not repeat initial sync.
    abandoned.clear();forwardScan=undefined;
    for(const p of pending.values()){clearTimeout(p.timer);p.reject(new Error('History disconnected'));}
    pending.clear();
  }
  function start() {
    if(started || closed)return;
    started=true;
    startup=Promise.all([0,1].map(async type=>{
      const messages=await page(type,null);
      for(const message of messages)receive(message);
    })).then(()=>{},()=>emit({event:'status',text:'Zalo: chưa lấy được đủ lịch sử ban đầu; cuộn lên để tải tiếp.'}));
    try {api.listener.requestOldReactions(0,null);api.listener.requestOldReactions(1,null);} catch {}
  }
  api.listener.on('old_messages',onMessages);
  api.listener.on('cipher_key',start);
  api.listener.on('disconnected',reset);
  api.listener.on('closed',reset);
  async function openGroup(id) {
    if(opened.has(id) || closed)return;
    opened.add(id);
    try {
      const result=await api.getGroupChatHistory(id,100);
      for(const message of result?.groupMsgs || [])receive(message);
    } catch {emit({event:'status',text:'Zalo: chưa tải được lịch sử nhóm; sẽ thử tiếp khi cuộn lên.'});}
  }
  async function load(c) {
    let local, merged=[];
    const deliver=(message)=>local?merged.push(message):receive(message,{history_page:true,request_id:c.request_id});
    const finish=(fields)=>{
      if(local) {
        const candidates=new Map(local.messages.map(m=>[String(m.data.msgId),m]));
        for(const m of merged)candidates.set(String(m.data.msgId),m);
        const messages=[...candidates.values()].filter(m=>{
          const ts=Number(m.data.ts),ref=c.reference_id;
          if(ts===c.before&&/^\d{1,40}$/.test(ref||''))return c.newer?BigInt(m.data.msgId)>BigInt(ref):BigInt(m.data.msgId)<BigInt(ref);
          return c.newer?ts>c.before:ts<=c.before;
        }).sort((a,b)=>Number(a.data.ts)-Number(b.data.ts)||(BigInt(a.data.msgId)<BigInt(b.data.msgId)?-1:1));
        if(!c.newer)messages.reverse();
        const selected=messages.slice(0,100);
        if(fields.error&&selected.length){emit({event:'status',text:'Zalo: đang hiển thị lịch sử điện thoại; chưa lấy được trang máy chủ.'});fields={has_more:true,cursor:''};}
        if(!fields.error) {
          for(const message of selected)receive(message,{history_page:true,request_id:c.request_id});
          fields={...fields,before:selected.length?Math.min(...selected.map(m=>Number(m.data.ts))):c.before,
            after:c.newer?Math.max(c.before,...selected.map(m=>Number(m.data.ts))):0,
            has_more:Boolean(fields.has_more||local.has_more||messages.length>100),cursor:messages.length>100?'':fields.cursor||''};
        }
      }
      if(!fields.error&&phonePending())fields.has_more=true;
      emit({event:'history_page',thread_id:c.thread_id,request_id:c.request_id,...fields});
    };
    if(![0,1].includes(c.thread_type) || !c.thread_id || !c.request_id || !Number.isSafeInteger(c.before) || c.before<=0 || c.before>Date.now()+86400000 ||
       (c.cursor && !/^\d{1,40}$/.test(c.cursor))) {finish({error:'Yêu cầu lịch sử Zalo không hợp lệ.'});return;}
    if(busy){finish({error:'Zalo đang tải lịch sử. Chờ một chút để tải tiếp.'});return;}
    busy=true;
    try {
      let cached,phone;
      try {cached=cache()?.page(c);} catch {emit({event:'status',text:'Zalo: chưa đọc được bộ lưu bổ sung; đang dùng lịch sử điện thoại và máy chủ.'});}
      local=cached;
      try {phone=await archive()?.page(c);} catch {emit({event:'status',text:'Zalo: chưa đọc được bản sao điện thoại; đang dùng tin đã lưu và lịch sử máy chủ.'});}
      if(cached||phone) {
        const rows=new Map([...(phone?.messages||[]),...(cached?.messages||[])].map(m=>[String(m.data.msgId),m]));
        const messages=[...rows.values()].sort((a,b)=>Number(a.data.ts)-Number(b.data.ts)||(BigInt(a.data.msgId)<BigInt(b.data.msgId)?-1:1));
        if(!c.newer)messages.reverse();
        local={messages:messages.slice(0,100),has_more:Boolean(cached?.has_more||phone?.has_more||messages.length>100)};
      }
      await startup;
      const resume=c.newer && forwardScan?.thread===c.thread_id && forwardScan?.before===c.before;
      let cursor=resume?forwardScan.cursor:c.newer?null:c.cursor || null, collected=resume?forwardScan.messages:[];
      const deadline=Date.now()+90_000;
      for(let n=0;n<100 && Date.now()<deadline;n++) {
        const messages=await page(c.thread_type,cursor,Math.min(timeoutMs,deadline-Date.now()));
        if(!messages.length){
          for(const message of collected)deliver(message);
          finish({before:collected.length?Math.min(...collected.map(m=>Number(m.data.ts))):c.before,has_more:false,cursor:cursor || '',after:c.newer?Math.max(c.before,...collected.map(m=>Number(m.data.ts))):0});
          if(c.newer)forwardScan=undefined;return;
        }
        const ids=messages.map(m=>String(m?.data?.msgId || ''));
        if(ids.some(id=>!/^\d{1,40}$/.test(id)))throw new Error('Invalid history cursor');
        const next=ids.reduce((a,b)=>BigInt(a)<BigInt(b)?a:b);
        if(cursor && BigInt(next)>=BigInt(cursor))throw new Error('History cursor stalled');
        const matching=messages.filter(m=>String(m.threadId)===c.thread_id && Number.isFinite(Number(m.data?.ts)) &&
          (c.newer?Number(m.data.ts)>c.before:Number(m.data.ts)<=c.before));
        for(const message of messages)if(!matching.includes(message))receive(message);
        if(c.newer) {
          collected.push(...matching);collected.sort((a,b)=>Number(a.data.ts)-Number(b.data.ts));collected=collected.slice(0,100);
          if(Math.min(...messages.map(m=>Number(m.data.ts) || Infinity))<=c.before) {
            for(const message of collected)deliver(message);
            finish({after:Math.max(c.before,...collected.map(m=>Number(m.data.ts))),has_more:true});forwardScan=undefined;return;
          }
        } else if(matching.length) {
          matching.sort((a,b)=>Number(b.data.ts)-Number(a.data.ts));
          const selected=matching.slice(0,100);
          for(const message of selected)deliver(message);
          const nextCursor=matching.length>100?selected.map(m=>String(m.data.msgId)).reduce((a,b)=>BigInt(a)<BigInt(b)?a:b):next;
          finish({before:Math.min(...selected.map(m=>Number(m.data.ts))),has_more:true,cursor:nextCursor});return;
        }
        cursor=next;
        if(c.newer)forwardScan={thread:c.thread_id,before:c.before,cursor,messages:collected};
      }
      if(c.newer)finish({error:'Zalo đang tìm phần tin tiếp theo trong lịch sử. Cuộn tiếp để tìm thêm.'});
      else finish({before:c.before,cursor:cursor || '',has_more:true});
    } catch {
      finish({error:'Chưa lấy được trang lịch sử Zalo tiếp theo. Các tin đang xem được giữ nguyên.'});
    } finally {busy=false;}
  }
  return {load,openGroup,ready:()=>startup,close(){closed=true;reset();api.listener.off('old_messages',onMessages);api.listener.off('cipher_key',start);api.listener.off('disconnected',reset);api.listener.off('closed',reset);}};
}
