import { Zalo, LoginQRCallbackEventType } from 'zca-js';
import { createInterface } from 'node:readline';
import { writeFile, mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { randomUUID } from 'node:crypto';
import { normalizeMessage, normalizeReaction, normalizeTyping, normalizeReceipts, normalizeOnlineFriends, validateSend, validateAccount, withDeadline } from './normalize.mjs';
import { attachHistory } from './history.mjs';
import { attachPhoneSync } from './phone-sync.mjs';
import { openMessageStore } from './message-store.mjs';
const {decodeEventData}=await import(new URL('./utils.js',import.meta.resolve('zca-js')));

// Stdout is a private NDJSON protocol. Upstream debug output is never forwarded.
let account = '';
const emit = (event) => {
  if (!replayingCache) saveCache(() => messageStore?.putEvent(event));
  process.stdout.write(JSON.stringify({platform:'zalo', account_id:account, ...event}) + '\n');
};
console.log = console.info = console.warn = console.error = console.debug = () => {};
const fetchDirect = globalThis.fetch.bind(globalThis);
globalThis.fetch = (url, options = {}) => fetchDirect(url, {...options,
  signal:options.signal ? AbortSignal.any([options.signal,AbortSignal.timeout(45_000)]) : AbortSignal.timeout(45_000)});
let api;
let history;
let phoneSync;
let savedSession;
let messageStore, replayingCache = false, cacheErrorReported = false;
function reportCacheError() {
  if (!cacheErrorReported) {
      cacheErrorReported = true;
      process.stdout.write(JSON.stringify({platform:'zalo',account_id:account,event:'status',text:'Zalo: chưa đọc/ghi được bộ lưu tin nhắn trên máy. Kiểm tra dung lượng và quyền ghi; bản lịch sử cũ vẫn được giữ.'})+'\n');
  }
}
function saveCache(write) { try { write(); } catch { reportCacheError(); } }
function closeCache() { const store=messageStore;messageStore=undefined;try {store?.close();} catch {} }
function readCache(command) {
  try {return messageStore?.page(command);} catch {closeCache();reportCacheError();}
}
let presenceTimer, presenceBusy = false, presenceGeneration = 0;
let onlineFriends = new Set();
function stopPresence() {
  clearInterval(presenceTimer); presenceTimer = undefined;
  presenceGeneration++; onlineFriends.clear();
}
function startPresence() {
  if (presenceTimer || typeof api?.getFriendOnlines !== 'function') return;
  const source = api, generation = presenceGeneration;
  const refresh = async () => {
    if (presenceBusy) return;
    presenceBusy = true;
    try {
      const snapshot = await source.getFriendOnlines();
      if (source !== api || generation !== presenceGeneration) return;
      const ids = normalizeOnlineFriends(snapshot, account);
      if (ids === null) return;
      const next = new Set(ids), until = Date.now() + 90_000;
      for (const id of next) emit({event:'presence',id,state:'online',until});
      for (const id of onlineFriends) if (!next.has(id)) emit({event:'presence',id,state:'unknown'});
      onlineFriends = next;
    } catch { /* Existing presence expires if server fails or hides activity. */ }
    finally { presenceBusy = false; }
  };
  presenceTimer = setInterval(refresh, 60_000); presenceTimer.unref();
  void refresh();
}
const sessionSaves=new Map();
async function savePending(pending) {
  if(!savedSession)throw new Error('No saved Zalo session');
  const session={...savedSession};
  if(pending)session.chathub_phone_pending=pending;else delete session.chathub_phone_pending;
  const request_id=randomUUID();
  await new Promise((resolve,reject)=>{
    const timer=setTimeout(()=>{sessionSaves.delete(request_id);reject(new Error('Secure session save timeout'));},10_000);
    sessionSaves.set(request_id,success=>{clearTimeout(timer);sessionSaves.delete(request_id);success?resolve():reject(new Error('Secure session save failed'));});
    emit({event:'session',request_id,session});
  });
  savedSession=session;
}
let connecting = false;
const names = new Map();
const avatars = new Map();
const pendingUsers = new Set();
const stickerCache = new Map();
const zalo = new Zalo({selfListen:true, checkUpdate:false, logging:false});

function recordContact(id, name, avatarUrl) {
  const uid = String(id || '').trim();
  if (!uid) return;
  const cleanName = String(name || '').trim();
  const cleanAvatar = String(avatarUrl || '').trim();
  let changed = false;
  if (cleanName && cleanName !== uid && names.get(uid) !== cleanName) {
    names.set(uid, cleanName);
    changed = true;
  }
  if (cleanAvatar && avatars.get(uid) !== cleanAvatar) {
    avatars.set(uid, cleanAvatar);
    changed = true;
  }
  if (changed) {
    emit({
      event: 'contact',
      id: uid,
      name: names.get(uid) || cleanName || uid,
      avatar_url: avatars.get(uid) || cleanAvatar || '',
    });
  }
}

async function ensureUserProfile(uid) {
  const id = String(uid || '').trim();
  if (!id || id === '0' || !api || pendingUsers.has(id)) return;
  if (names.has(id) && avatars.has(id)) return;
  pendingUsers.add(id);
  try {
    const info = await api.getUserInfo(id);
    const profiles = info?.changed_profiles ?? {};
    for (const [key, profile] of Object.entries(profiles)) {
      const resolvedId = String(profile?.userId || key.split('_')[0] || id);
      const displayName = profile?.displayName || profile?.zaloName || profile?.username || '';
      const avatarUrl = profile?.avatar || '';
      recordContact(resolvedId, displayName, avatarUrl);
    }
  } catch {
    // Ignore individual profile lookup failures.
  } finally {
    pendingUsers.delete(id);
  }
}

async function resolveStickerIfNeeded(rawMsg, normalized) {
  const d = rawMsg?.data ?? {};
  const c = d?.content;
  const sid = typeof c?.id === 'number' ? c.id : null;
  if (!sid || !api || typeof api.getStickersDetail !== 'function') return;
  try {
    let detail = stickerCache.get(sid);
    if (!detail) {
      const details = await api.getStickersDetail(sid);
      detail = Array.isArray(details) ? details[0] : null;
      if (detail) stickerCache.set(sid, detail);
    }
    const url = detail?.stickerWebpUrl || detail?.stickerUrl || detail?.stickerSpriteUrl;
    if (url) {
      normalized.attachments = [{
        kind: 'sticker',
        url: String(url),
        preview_url: String(url),
        name: String(detail?.text || 'Nhãn dán'),
      }];
      if (detail?.text) normalized.text = String(detail.text);
      emit(normalized);
    }
  } catch {
    // Fallback sticker URL is already emitted.
  }
}

function handleMessageEvent(message, historical = false, page = {}) {
  try {
    const normalized = normalizeMessage(message);
    if (!replayingCache) saveCache(() => messageStore?.put(message));
    Object.assign(normalized, page);
    if (historical) normalized.historical = true;
    const senderId = normalized.sender_id;
    if (senderId && normalized.sender && normalized.sender !== senderId) {
      recordContact(senderId, normalized.sender, '');
    }
    if (senderId) {
      const knownSenderName = names.get(senderId);
      if (knownSenderName && (!normalized.sender || normalized.sender === senderId)) {
        normalized.sender = knownSenderName;
      }
      const knownSenderAvatar = avatars.get(senderId);
      if (knownSenderAvatar) {
        normalized.sender_avatar = knownSenderAvatar;
      }
      if (!knownSenderName || !knownSenderAvatar) {
        void ensureUserProfile(senderId);
      }
    }
    const threadName = names.get(normalized.thread_id);
    if (threadName) {
      normalized.title = threadName;
    } else if (normalized.thread_type === 0 && normalized.sender && !normalized.own) {
      normalized.title = normalized.sender;
    } else if (normalized.thread_type === 0) {
      void ensureUserProfile(normalized.thread_id);
    }
    const threadAvatar = avatars.get(normalized.thread_id);
    if (threadAvatar) {
      normalized.avatar_url = threadAvatar;
    }
    emit(normalized);
    if (String(message?.data?.msgType || '') === 'chat.sticker') {
      void resolveStickerIfNeeded(message, normalized);
    }
  } catch {
    emit({event:'status',text:'Bỏ qua một sự kiện Zalo chưa hỗ trợ.'});
  }
}

function handleReactionEvent(reaction) {
  try {
    const norm = normalizeReaction(reaction);
    if (norm) emit(norm);
  } catch {
    // Ignore malformed reaction event.
  }
}

async function connect(command) {
  if (connecting || api) return;
  connecting = true;
  emit({event:'status', text:'Zalo: đang kết nối…'});
  try {
    history?.close();
    await phoneSync?.close();
    history=undefined;phoneSync=undefined;
    savedSession=undefined;
    if (command.cmd === 'resume') {
      const {chathub_phone_pending,...credentials}=command.session;
      api = await zalo.login(credentials);
      savedSession=command.session;
    } else {
      await mkdir(process.env.CHATHUB_DATA, {recursive:true});
      api = await zalo.loginQR({qrPath:join(process.env.CHATHUB_DATA, 'zalo-qr.png')}, (event) => {
        if (event.type === LoginQRCallbackEventType.QRCodeGenerated) {
          const path = join(process.env.CHATHUB_DATA, 'zalo-qr.png');
          writeFile(path, Buffer.from(event.data.image.replace(/^data:image\/\w+;base64,/, ''), 'base64'))
            .then(() => emit({event:'qr', path, text:'Dùng Zalo trên điện thoại quét mã, rồi xác nhận đăng nhập.'}))
            .catch(() => emit({event:'error', text:'Không lưu được mã QR Zalo.'}));
        } else if (event.type === LoginQRCallbackEventType.QRCodeExpired) {
          emit({event:'status', text:'Mã QR hết hạn; đang tạo lại…'});
          event.actions.retry();
        } else if (event.type === LoginQRCallbackEventType.QRCodeScanned) {
          emit({event:'status', text:'Đã quét QR; xác nhận trên điện thoại.'});
        } else if (event.type === LoginQRCallbackEventType.GotLoginInfo) {
          savedSession=event.data;
          emit({event:'session', session:event.data});
        }
      });
    }
    account = String(api.getOwnId());
    closeCache();cacheErrorReported=false;
    try {
      await mkdir(process.env.CHATHUB_DATA,{recursive:true});
      messageStore=openMessageStore(process.env.CHATHUB_DATA,account);
      replayingCache=true;
      try {
        for(const event of messageStore.events()) {
          if(event.event==='contact')recordContact(event.id,event.name,event.avatar_url);else {recordContact(event.thread_id,event.title,event.avatar_url);emit(event);}
        }
        for(const message of messageStore.latest())handleMessageEvent(message,true);
      } finally {replayingCache=false;}
    } catch {closeCache();reportCacheError();}
    api.listener.on('message', (message) => handleMessageEvent(message, false));
    api.listener.on('typing', typing => { const event = normalizeTyping(typing,account); if (event) emit(event); });
    api.listener.on('seen_messages', receipts => { for (const event of normalizeReceipts(receipts,'read',account)) emit(event); });
    api.listener.on('delivered_messages', receipts => { for (const event of normalizeReceipts(receipts,'delivered',account)) emit(event); });
    phoneSync=attachPhoneSync(api,message=>handleMessageEvent(message,true),emit,{decodeEventData,dataRoot:process.env.CHATHUB_DATA,pendingTransfer:savedSession?.chathub_phone_pending,savePending});
    history=attachHistory(api,(message,page)=>handleMessageEvent(message,true,page),emit,{archive:phoneSync.archive,cache:()=>({page:readCache}),phonePending:phoneSync.pending});
    api.listener.on('reaction', (reaction) => handleReactionEvent(reaction));
    api.listener.on('old_reactions', (reactions) => {
      if (!Array.isArray(reactions)) return;
      for (const r of reactions) {
        handleReactionEvent(r);
      }
    });
    api.listener.on('error', () => emit({event:'error', text:'Kết nối Zalo gặp lỗi. Bấm kết nối lại nếu đã ngắt.'}));
    api.listener.on('disconnected', () => { stopPresence(); emit({event:'offline',text:'Zalo đang kết nối lại…'}); });
    api.listener.on('closed', () => { stopPresence(); api = undefined; emit({event:'offline',text:'Zalo đã ngắt. Có thể do mở một phiên Zalo Web khác.'}); });
    api.listener.on('connected', () => { emit({event:'connected', text:'Zalo đã kết nối.'}); startPresence(); });
    api.listener.start();
    emit({event:'status',text:'Zalo đã đăng nhập; đang mở kênh nhận tin…'});
    try {
      const ownProfile = await api.fetchAccountInfo();
      const profile = ownProfile?.profile ?? ownProfile;
      if (profile) {
        recordContact(account, profile.displayName || profile.zaloName || account, profile.avatar || '');
      }
    } catch {
      // Ignore own profile fetch failure.
    }
    const friends = await api.getAllFriends(1000);
    for (const friend of friends ?? []) {
      const id = String(friend.userId);
      const title = friend.displayName || friend.zaloName || friend.username || id;
      const avatarUrl = String(friend.avatar || '');
      recordContact(id, title, avatarUrl);
      emit({
        event: 'thread',
        thread_id: id,
        thread_type: 0,
        title,
        avatar_url: avatarUrl,
      });
    }
    const groups = await api.getAllGroups();
    const allGroupIds = Object.keys(groups?.gridVerMap ?? {});
    for (let i = 0; i < allGroupIds.length; i += 50) {
      const batch = allGroupIds.slice(i, i + 50);
      if (!batch.length) continue;
      const info = await api.getGroupInfo(batch);
      for (const [id, group] of Object.entries(info?.gridInfoMap ?? {})) {
        const title = group.name || id;
        const avatarUrl = String(group.avt || group.fullAvt || '');
        names.set(id, title);
        if (avatarUrl) avatars.set(id, avatarUrl);
        for (const mem of group.currentMems ?? []) {
          if (mem?.id) {
            recordContact(String(mem.id), mem.dName || mem.zaloName || '', mem.avatar || mem.avatar_25 || '');
          }
        }
        emit({
          event: 'thread',
          thread_id: id,
          thread_type: 1,
          title,
          avatar_url: avatarUrl,
        });
      }
    }
  } catch {
    emit({event:api ? 'status' : 'error',text:api ? 'Chưa tải được đầy đủ danh bạ Zalo; tin mới vẫn hiện khi nhận.' : 'Không đăng nhập được Zalo. Kiểm tra mạng, QR hoặc kết nối lại.'});
  } finally { connecting = false; }
}

async function handle(command) {
  if(command.cmd==='session_saved') {validateAccount(command,account);sessionSaves.get(command.request_id)?.(command.success===true);return;}
  if (command.cmd === 'login' || command.cmd === 'resume') return connect(command);
  if(command.cmd==='retry_phone_sync') {validateAccount(command,account);await phoneSync?.retry();return;}
  if (command.cmd === 'fetch_history' || command.cmd === 'fetch_older') {
    try {
      validateAccount(command,account);
      if(!api || !history)throw new Error('Offline');
      if(command.cmd==='fetch_history') {
        for(const message of readCache({thread_id:command.thread_id,thread_type:command.thread_type,before:Date.now(),limit:100})?.messages||[])handleMessageEvent(message,true);
        await phoneSync?.openThread(command.thread_id,command.thread_type);
        if(command.thread_type===1)await history.openGroup(command.thread_id);
      } else await history.load(command);
    } catch {
      if(command.cmd==='fetch_older')emit({event:'history_page',thread_id:command.thread_id,request_id:command.request_id,error:'Zalo chưa kết nối đúng tài khoản. Đang giữ nguyên tin đã nhận.'});
    }
    return;
  }
  if (command.cmd === 'send') {
    try {
      validateSend(command);
      if (!api) throw new Error('Offline');
      validateAccount(command, account);
      const result = await withDeadline(() => api.sendMessage(command.text, command.thread_id, command.thread_type), 60_000);
      const id = result?.message?.msgId;
      if (!id || String(id) === '0') throw new Error('No confirmation');
      saveCache(()=>messageStore?.put({type:command.thread_type,threadId:command.thread_id,isSelf:true,data:{msgId:String(id),uidFrom:account,ts:Date.now(),msgType:'webchat',content:command.text,dName:'Bạn'}},false));
      emit({event:'sent',request_id:command.request_id,id:String(id)});
    } catch {
      emit({event:'send_error',request_id:String(command.request_id ?? ''),text:'Chưa xác nhận gửi Zalo. Bản nháp được giữ; kiểm tra hội thoại trước khi gửi lại.'});
    }
  } else if (command.cmd === 'shutdown') {
    stopPresence();
    history?.close();
    await phoneSync?.close();
    api?.listener.stop();
    closeCache();
    process.exit(0);
  } else {
    emit({event:'error',text:'Lệnh Zalo không hợp lệ.'});
  }
}

const input = createInterface({input:process.stdin, crlfDelay:Infinity});
input.on('line', (line) => {
  if (line.length > 2_000_000) return emit({event:'error',text:'Lệnh Zalo quá lớn.'});
  try { void handle(JSON.parse(line)).catch(() => emit({event:'error',text:'Không xử lý được lệnh Zalo.'})); }
  catch { emit({event:'error',text:'Lệnh Zalo không hợp lệ.'}); }
});
input.on('close', async () => { stopPresence(); history?.close(); api?.listener.stop(); await phoneSync?.close(); closeCache();process.exit(0); });
emit({event:'ready'});
