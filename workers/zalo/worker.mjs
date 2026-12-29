import { Zalo, LoginQRCallbackEventType, MuteAction, MuteDuration } from 'zca-js';
import { createInterface } from 'node:readline';
import { writeFile, mkdir, rename, rm } from 'node:fs/promises';
import { join, resolve, sep } from 'node:path';
import { randomUUID } from 'node:crypto';
import {
  normalizeMessage,
  quoteForSend,
  undoForSend,
  normalizeMuteList,
  normalizeReactions,
  normalizeUndo,
  normalizeTyping,
  normalizeReceipts,
  seenMessageParams,
  normalizeOnlineFriends,
  normalizeTimestampMs,
  sanitizeMediaUrl,
  isStartupCatchupMessage,
  imageMetadataGetter,
  extractGroupMembers,
  buildPresenceEvent,
  validateSend,
  validateSendAttachment,
  validateAccount,
  withDeadline,
} from './normalize.mjs';
import { attachHistory } from './history.mjs';
import { attachPhoneSync } from './phone-sync.mjs';
import { attachCallSignaling, resolveEngineBinPath } from './call-signaling.mjs';
import { openMessageStore } from './message-store.mjs';
import { startZaloPhotos } from './photos.mjs';
const { decodeEventData } = await import(new URL('./utils.js', import.meta.resolve('zca-js')));

// Stdout is a private NDJSON protocol. Upstream debug output is never forwarded.
const MAX_STDOUT_FRAME = 1_900_000;
const CLOCK_SKEW_MS = 86_400_000;
const MAX_CACHE_ENTRIES = 10_000;
const MAX_STICKER_CACHE = 1_000;
const MAX_QR_RETRIES = 3;
// Verified against Zalo-26.11.20 (app.asar iqBP + live WS capture):
// Zalo servers only push incoming VoIP `act: "request"` frames to Zalo PC sessions (zpw_type=24), not Zalo Web (30).
// When the official Zalo PC desktop app is also open on the same machine, Zalo closes the duplicate type-24 socket
// with code 3000/3003; we automatically fail over to Zalo Web (zpw_type=30) so both apps stay online side-by-side.
const ZALO_PC_API_TYPE = 24;
const ZALO_PC_API_VERSION = 698;
const ZALO_PC_USER_AGENT = 'ZaloPC-win32-24v698';
const ZALO_WEB_API_TYPE = 30;
const ZALO_WEB_API_VERSION = 685;
const ZALO_WEB_DEFAULT_UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0';

let account = '';
let messageStore;
let photos;
let replayingCache = false;
let cacheErrorReported = false;

function writeFrame(payload) {
  let line = JSON.stringify(payload) + '\n';
  if (Buffer.byteLength(line) > MAX_STDOUT_FRAME) {
    if (payload.event === 'message') {
      const trimmed = {
        ...payload,
        text: typeof payload.text === 'string' ? payload.text.slice(0, 65_536) : '',
        attachments: Array.isArray(payload.attachments) ? payload.attachments.slice(0, 10) : [],
      };
      line = JSON.stringify(trimmed) + '\n';
    }
    if (Buffer.byteLength(line) > MAX_STDOUT_FRAME) return;
  }
  process.stdout.write(line);
}

const emit = (event) => {
  if (!replayingCache) saveCache(() => messageStore?.putEvent(event));
  writeFrame({ platform: 'zalo', account_id: account, ...event });
};

console.log = console.info = console.warn = console.error = console.debug = () => {};

// Preserve unwrapped fetch for long-running downloads (phone backup 10-min deadline).
// Only attach a 45s default timeout when caller did not already provide an AbortSignal
// (preventing truncation of QR long-polls and backup downloads).
const fetchDirect = globalThis.fetch.bind(globalThis);
globalThis.fetch = (url, options = {}) =>
  fetchDirect(url, options.signal ? options : { ...options, signal: AbortSignal.timeout(45_000) });

let api;
let history;
let phoneSync;
let callSignaling;
let savedSession;
let qrCancel = null;
let qrCancelled = false;
let loginGeneration = 0;
let connectStartedAt = 0;
let connectedAt = 0;
let shuttingDown = false;
let webFallbackInProgress = false;
let initialMetadataSynced = false;

function reportCacheError() {
  if (!cacheErrorReported) {
    cacheErrorReported = true;
    writeFrame({
      platform: 'zalo',
      account_id: account,
      event: 'status',
      text: 'Zalo: chưa đọc/ghi được bộ lưu tin nhắn trên máy. Kiểm tra dung lượng và quyền ghi; bản lịch sử cũ vẫn được giữ.',
    });
  }
}
function saveCache(write) {
  try {
    write();
  } catch {
    reportCacheError();
  }
}
function closeCache() {
  const store = messageStore;
  messageStore = undefined;
  try {
    store?.close();
  } catch {}
}
function readCache(command) {
  try {
    return messageStore?.page(command);
  } catch {
    closeCache();
    reportCacheError();
  }
}

let presenceTimer;
let keepAliveTimer;
let presenceBusy = false;
let presenceGeneration = 0;
let onlineFriends = new Set();
const hiddenActivity = new Set();
const presenceQueries = new Map();

let muteTimer;
let muteVersion = 0;
let knownMutes = new Map();

async function refreshMutes(source) {
  const version = ++muteVersion;
  try {
    const next = normalizeMuteList(await withDeadline(() => source.getMute(), 12000));
    if (!next || api !== source || version !== muteVersion) return;
    for (const [key, row] of next) {
      if (knownMutes.get(key)?.mute_until !== row.mute_until) emit({ event:'thread_mute', ...row });
    }
    for (const [key, row] of knownMutes) {
      if (!next.has(key)) emit({ event:'thread_mute', ...row, mute_until:0 });
    }
    knownMutes = next;
  } catch {
    // Keep the last confirmed list while the profile service is unavailable.
  }
}

function stopPresence() {
  clearInterval(muteTimer);
  muteTimer = undefined;
  muteVersion++;
  clearInterval(presenceTimer);
  presenceTimer = undefined;
  clearInterval(keepAliveTimer);
  keepAliveTimer = undefined;
  presenceGeneration++;
  onlineFriends.clear();
  hiddenActivity.clear();
  presenceQueries.clear();
}

async function refreshPeerActivity(id) {
  const source = api;
  const generation = presenceGeneration;
  const now = Date.now();
  if (!source?.lastOnline || !/^\d{1,40}$/.test(id) || id === account ||
      now - (presenceQueries.get(id) || 0) < 60_000) return;
  boundedSet(presenceQueries, id, now, MAX_CACHE_ENTRIES);
  try {
    const row = await withDeadline(() => source.lastOnline(id), 12_000);
    if (source !== api || generation !== presenceGeneration) return;
    if (row?.settings?.show_online_status === false) {
      if (hiddenActivity.size >= MAX_CACHE_ENTRIES) hiddenActivity.delete(hiddenActivity.values().next().value);
      hiddenActivity.add(id);
      lastActiveTimes.delete(id);
      onlineFriends.delete(id);
      emit({ event:'presence', thread_id:id, hidden:true });
    } else if (row?.settings?.show_online_status === true) {
      hiddenActivity.delete(id);
      const timestamp = normalizeTimestampMs(row.lastOnline);
      if (timestamp >= 1_000_000_000_000 && timestamp <= Date.now()) {
        boundedSet(lastActiveTimes, id, Math.max(lastActiveTimes.get(id) || 0, timestamp), MAX_CACHE_ENTRIES);
        emit({ event:'presence', thread_id:id, last_active_ts:timestamp });
      }
    }
  } catch {
    // The bulk presence snapshot remains usable if the per-friend lookup fails.
  }
}

function startPresence() {
  if (!muteTimer && typeof api?.getMute === 'function') {
    const source = api;
    void refreshMutes(source);
    muteTimer = setInterval(() => { if (source === api) void refreshMutes(source); }, 60_000);
    muteTimer.unref();
  }
  if (!keepAliveTimer && typeof api?.keepAlive === 'function') {
    const source = api;
    keepAliveTimer = setInterval(() => {
      if (source !== api) return;
      void Promise.resolve(source.keepAlive()).catch(() => {});
    }, 5 * 60_000);
    keepAliveTimer.unref();
  }
  if (presenceTimer || typeof api?.getFriendOnlines !== 'function') return;
  const source = api;
  const generation = presenceGeneration;
  const refresh = async () => {
    if (presenceBusy) return;
    presenceBusy = true;
    try {
      const snapshot = await withDeadline(() => source.getFriendOnlines(), 12_000);
      if (source !== api || generation !== presenceGeneration) return;
      const ids = normalizeOnlineFriends(snapshot, account);
      if (ids === null) return;
      const next = new Set(ids.filter(id => !hiddenActivity.has(id)));
      const now = Date.now();
      for (const id of next) {
        boundedSet(lastActiveTimes, id, now, MAX_CACHE_ENTRIES);
        const ev = buildPresenceEvent(id, true, now);
        if (ev) emit(ev);
      }
      for (const id of onlineFriends) {
        if (!next.has(id)) {
          const ev = buildPresenceEvent(id, false, lastActiveTimes.get(id) || 0);
          if (ev) emit(ev);
        }
      }
      onlineFriends = next;
    } catch {
      /* Existing presence expires if server fails or hides activity. */
    } finally {
      presenceBusy = false;
    }
  };
  presenceTimer = setInterval(refresh, 60_000);
  presenceTimer.unref();
  void refresh();
}

const sessionSaves = new Map();
function rejectPendingSessionSaves() {
  for (const finish of sessionSaves.values()) {
    try {
      finish(false);
    } catch {}
  }
  sessionSaves.clear();
}

async function savePending(pending) {
  if (!savedSession) throw new Error('No saved Zalo session');
  const session = { ...savedSession };
  if (pending) session.chathub_phone_pending = pending;
  else delete session.chathub_phone_pending;
  const request_id = randomUUID();
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      sessionSaves.delete(request_id);
      reject(new Error('Secure session save timeout'));
    }, 10_000);
    sessionSaves.set(request_id, (success) => {
      clearTimeout(timer);
      sessionSaves.delete(request_id);
      success ? resolve() : reject(new Error('Secure session save failed'));
    });
    emit({ event: 'session', request_id, session });
  });
  savedSession = session;
}

let connecting = false;
const names = new Map();
const avatars = new Map();
const covers = new Map();
const recentSeenParams = new Map();
const recentReplySources = new Map();
function resolveQuote(command) {
  if (!command.quote) return undefined;
  const { thread_id: thread, thread_type: type, quote: { id } } = command;
  const source = messageStore?.getMessage(thread, type, id) || recentReplySources.get(`${type}:${thread}:${id}`);
  return quoteForSend(command, source);
}
const lastActiveTimes = new Map();
const latestThreadTs = new Map();
const pendingUsers = new Set();
const failedUsers = new Map();
const profileQueue = new Set();
let profileBatchTimer;
const stickerCache = new Map();
const pendingStickers = new Map();
const zalo = new Zalo({
  selfListen: true,
  checkUpdate: false,
  logging: false,
  apiType: ZALO_PC_API_TYPE,
  apiVersion: ZALO_PC_API_VERSION,
  imageMetadataGetter,
});
const zaloWeb = new Zalo({
  selfListen: true,
  checkUpdate: false,
  logging: false,
  apiType: ZALO_WEB_API_TYPE,
  apiVersion: ZALO_WEB_API_VERSION,
  imageMetadataGetter,
});

function pickZaloWebUserAgent(session) {
  const ua = typeof session?.userAgent === 'string' ? session.userAgent.trim() : '';
  if (ua && !/^ZaloPC/i.test(ua)) return ua;
  return ZALO_WEB_DEFAULT_UA;
}

function boundedSet(map, key, value, maxSize) {
  if (map.has(key)) map.delete(key);
  map.set(key, value);
  if (map.size > maxSize) {
    map.delete(map.keys().next().value);
  }
}

function isLowResAvatar(url) {
  return /_25(\.|\?|$)|\/25\//i.test(url);
}

function resetCaches() {
  clearTimeout(profileBatchTimer);
  profileBatchTimer = undefined;
  names.clear();
  avatars.clear();
  covers.clear();
  recentSeenParams.clear();
  recentReplySources.clear();
  lastActiveTimes.clear();
  latestThreadTs.clear();
  pendingUsers.clear();
  failedUsers.clear();
  profileQueue.clear();
  stickerCache.clear();
  pendingStickers.clear();
  rejectPendingSessionSaves();
}

function recordContact(id, name, avatarUrl, { preferExistingHighRes = false, cover = '', accountProfile = false } = {}) {
  const uid = String(id || '').trim();
  if (!uid) return;
  const cleanName = String(name || '').trim();
  const cleanAvatar = sanitizeMediaUrl(avatarUrl);
  let changed = false;
  const cleanCover = sanitizeMediaUrl(cover);
  if (cleanCover && cleanCover !== covers.get(uid)) {
    boundedSet(covers, uid, cleanCover, MAX_CACHE_ENTRIES);
    changed = true;
  }
  if (cleanName && cleanName !== uid && !(uid === account && cleanName === 'Bạn') && names.get(uid) !== cleanName) {
    boundedSet(names, uid, cleanName, MAX_CACHE_ENTRIES);
    changed = true;
  }
  const prevAvatar = avatars.get(uid) || '';
  const skipDowngrade = preferExistingHighRes && prevAvatar && !isLowResAvatar(prevAvatar) && isLowResAvatar(cleanAvatar);
  if (cleanAvatar && !skipDowngrade && prevAvatar !== cleanAvatar) {
    boundedSet(avatars, uid, cleanAvatar, MAX_CACHE_ENTRIES);
    changed = true;
  }
  const ownProfile = accountProfile && uid === account && cleanName && cleanName !== uid && cleanName !== 'Bạn';
  if (changed || ownProfile) {
    emit({
      event: 'contact',
      id: uid,
      ...(ownProfile ? { account_profile: true } : {}),
      name: names.get(uid) || cleanName || uid,
      avatar_url: avatars.get(uid) || cleanAvatar || '',
      cover_url: covers.get(uid) || '',
    });
  }
}

async function flushProfileQueue() {
  profileBatchTimer = undefined;
  if (!api || !profileQueue.size) return;
  const source = api;
  const ids = [...profileQueue].slice(0, 50);
  for (const id of ids) {
    profileQueue.delete(id);
    pendingUsers.add(id);
  }
  if (profileQueue.size) {
    profileBatchTimer = setTimeout(flushProfileQueue, 40);
    profileBatchTimer.unref();
  }
  try {
    const info = await source.getUserInfo(ids);
    if (source !== api) return;
    const profiles = info?.changed_profiles ?? {};
    const resolvedSet = new Set();
    const applyProfiles = () => {
      for (const [key, profile] of Object.entries(profiles)) {
        const resolvedId = String(profile?.userId || key.split('_')[0] || '');
        if (!resolvedId) continue;
        resolvedSet.add(resolvedId);
        const displayName = profile?.displayName || profile?.zaloName || profile?.username || '';
        const avatarUrl = profile?.avatar || '';
        recordContact(resolvedId, displayName, avatarUrl, { cover: profile?.cover || profile?.bgavatar });
        const lastTs = normalizeTimestampMs(profile?.lastActionTime);
        if (lastTs > 0 && !hiddenActivity.has(resolvedId)) {
          boundedSet(lastActiveTimes, resolvedId, lastTs, MAX_CACHE_ENTRIES);
          const presenceEv = buildPresenceEvent(resolvedId, onlineFriends.has(resolvedId), lastTs);
          if (presenceEv) emit(presenceEv);
        }
      }
    };
    if (messageStore) saveCache(() => messageStore.transaction(applyProfiles));
    else applyProfiles();
    const now = Date.now();
    for (const id of ids) {
      if (!resolvedSet.has(id)) boundedSet(failedUsers, id, now, MAX_CACHE_ENTRIES);
    }
  } catch {
    const now = Date.now();
    for (const id of ids) boundedSet(failedUsers, id, now, MAX_CACHE_ENTRIES);
  } finally {
    for (const id of ids) pendingUsers.delete(id);
  }
}

function ensureUserProfile(uid, includeCover = false) {
  const id = String(uid || '').trim();
  if (!id || id === '0' || !/^\d{1,40}$/.test(id) || !api || pendingUsers.has(id) || profileQueue.has(id)) return;
  if (names.has(id) && avatars.has(id) && (!includeCover || covers.has(id))) return;
  const lastFail = failedUsers.get(id);
  if (lastFail && Date.now() - lastFail < 5 * 60_000) return;
  profileQueue.add(id);
  if (!profileBatchTimer) {
    profileBatchTimer = setTimeout(flushProfileQueue, 40);
    profileBatchTimer.unref();
  }
}

function parseStickerId(rawMsg) {
  const rawId = rawMsg?.data?.content?.id;
  if (typeof rawId === 'number' && Number.isSafeInteger(rawId) && rawId > 0) return rawId;
  if (typeof rawId === 'string' && /^\d{1,20}$/.test(rawId)) return Number(rawId);
  return null;
}

function applyStickerDetail(normalized, detail) {
  const url = sanitizeMediaUrl(detail?.stickerWebpUrl || detail?.stickerUrl || detail?.stickerSpriteUrl || '');
  if (!url) return false;
  normalized.attachments = [
    {
      kind: 'sticker',
      url: String(url),
      preview_url: String(url),
      name: String(detail?.text || 'Nhãn dán'),
    },
  ];
  if (detail?.text) normalized.text = String(detail.text);
  return true;
}

async function resolveStickerIfNeeded(rawMsg, normalized, { isPaged = false } = {}) {
  const sid = parseStickerId(rawMsg);
  if (!sid || !api || typeof api.getStickersDetail !== 'function') return;
  const source = api;
  try {
    let detail = stickerCache.get(sid);
    if (!detail) {
      let inflight = pendingStickers.get(sid);
      if (!inflight) {
        inflight = Promise.resolve(source.getStickersDetail(sid))
          .then((details) => (Array.isArray(details) ? details[0] : null))
          .finally(() => pendingStickers.delete(sid));
        pendingStickers.set(sid, inflight);
      }
      detail = await inflight;
      if (detail) boundedSet(stickerCache, sid, detail, MAX_STICKER_CACHE);
    }
    if (source !== api || !detail) return;
    // Never re-emit closed history_page events asynchronously (Rust drops or misroutes them);
    // cache hit is already applied synchronously before emit.
    if (isPaged) return;
    const updated = { ...normalized };
    if (applyStickerDetail(updated, detail)) {
      emit(updated);
    }
  } catch {
    // Fallback sticker URL is already emitted.
  }
}

function handleMessageEvent(message, historical = false, page = {}, { skipCacheWrite = false } = {}) {
  try {
    if (message?.data?.msgType === 'chat.undo' || message?.data?.content?.deleteMsg !== undefined) {
      const undo = normalizeUndo({ ...message, isGroup: message.type === 1 });
      if (!undo) return;
      message = {
        ...message,
        threadId: undo.thread_id,
        data: { ...message.data, msgId: undo.id, ts: undo.timestamp, msgType: 'chat.undo', content: undo.text },
      };
      photos?.forget(undo);
      recentSeenParams.delete(`${undo.thread_type}:${undo.thread_id}:${undo.id}`);
      recentReplySources.delete(`${undo.thread_type}:${undo.thread_id}:${undo.id}`);
    }
    if (page.request_id?.startsWith('media-')) {
      const normalized = normalizeMessage(messageStore?.recalledCopy(message) || message);
      photos?.attach(normalized);
      if (normalized.attachments.length || /https?:\/\//i.test(normalized.text) || normalized.text === '[Tin nhắn đã được thu hồi]') {
        emit({ ...normalized, ...page, historical: true });
      }
      return;
    }
    let normalized = normalizeMessage(message);
    if (!replayingCache && messageStore) {
      saveCache(() => {
        if (!skipCacheWrite && messageStore.put(message)) return;
        if (skipCacheWrite && messageStore.recalledCopy(message)) messageStore.put(message, false);
        const recalled = messageStore.recalledCopy(message);
        if (recalled) {
          message = recalled;
          normalized = normalizeMessage(recalled);
        }
      });
    }
    // Phone archive rows may be visible without being written to the live store.
    if ((!messageStore || skipCacheWrite) && message.data.msgType !== 'chat.undo') {
      boundedSet(recentReplySources, `${normalized.thread_type}:${normalized.thread_id}:${normalized.id}`, message, 300);
    }
    Object.assign(normalized, page);
    if (historical) normalized.historical = true;
    if (normalized.timestamp > 0) {
      const tKey = `${normalized.thread_type}:${normalized.thread_id}`;
      const prevTs = latestThreadTs.get(tKey) || 0;
      if (normalized.timestamp > prevTs) boundedSet(latestThreadTs, tKey, normalized.timestamp, MAX_CACHE_ENTRIES);
      if (!historical && normalized.sender_id && normalized.sender_id !== account) {
        const prevAct = lastActiveTimes.get(normalized.sender_id) || 0;
        if (normalized.timestamp > prevAct) boundedSet(lastActiveTimes, normalized.sender_id, normalized.timestamp, MAX_CACHE_ENTRIES);
      }
    }

    const senderId = normalized.sender_id;
    if (senderId && normalized.sender && normalized.sender !== senderId && !(senderId === account && normalized.sender === 'Bạn')) {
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
      if (!replayingCache && (!knownSenderName || !knownSenderAvatar)) {
        ensureUserProfile(senderId);
      }
    }
    const threadName = names.get(normalized.thread_id);
    if (threadName) {
      normalized.title = threadName;
    } else if (normalized.thread_type === 0 && normalized.sender && !normalized.own) {
      normalized.title = normalized.sender;
    } else if (!replayingCache && normalized.thread_type === 0) {
      ensureUserProfile(normalized.thread_id);
    }
    const threadAvatar = avatars.get(normalized.thread_id);
    if (threadAvatar) {
      normalized.avatar_url = threadAvatar;
    }

    const isSticker = String(message?.data?.msgType || '') === 'chat.sticker';
    let stickerApplied = false;
    if (isSticker) {
      const sid = parseStickerId(message);
      const cachedDetail = sid ? stickerCache.get(sid) : null;
      if (cachedDetail) stickerApplied = applyStickerDetail(normalized, cachedDetail);
    }

    photos?.attach(normalized);
    emit(normalized);
    if (isSticker && !stickerApplied) {
      void resolveStickerIfNeeded(message, normalized, { isPaged: Boolean(page?.history_page) });
    }
  } catch {
    emit({ event: 'status', text: 'Bỏ qua một sự kiện Zalo chưa hỗ trợ.' });
  }
}

function handleReactionEvent(reaction) {
  try {
    for (const norm of normalizeReactions(reaction)) {
      emit(norm);
    }
  } catch {
    // Ignore malformed reaction event.
  }
}

function handleUndoEvent(undo) {
  try {
    const norm = normalizeUndo(undo);
    if (!norm) return;
    handleMessageEvent({ threadId: norm.thread_id, type: norm.thread_type, isSelf: norm.own,
      data: { uidFrom: norm.sender_id, dName: norm.sender, msgId: norm.id, ts: norm.timestamp,
        msgType: 'chat.undo', content: norm.text } });
  } catch {
    // Ignore malformed undo event.
  }
}

function handleGroupEvent(groupEvent) {
  try {
    const threadId = String(groupEvent?.threadId || groupEvent?.data?.groupId || '').trim();
    if (!threadId) return;
    const d = groupEvent?.data ?? {};
    const title = String(d.groupName || names.get(threadId) || '').trim();
    const avatarUrl = String(d.avt || d.fullAvt || avatars.get(threadId) || '').trim();
    if (Array.isArray(d.updateMembers)) {
      for (const mem of d.updateMembers) {
        if (mem?.id) {
          recordContact(String(mem.id), mem.dName || mem.zaloName || '', mem.avatar || mem.avatar_25 || '', {
            preferExistingHighRes: true,
          });
        }
      }
    }
    if (title || avatarUrl) {
      if (title) boundedSet(names, threadId, title, MAX_CACHE_ENTRIES);
      if (avatarUrl) boundedSet(avatars, threadId, avatarUrl, MAX_CACHE_ENTRIES);
      emit({
        event: 'thread',
        thread_id: threadId,
        thread_type: 1,
        title: title || threadId,
        avatar_url: avatarUrl,
      });
    }
  } catch {
    // Ignore unsupported group event shapes.
  }
}

async function resolveMissingMemberProfiles(source, memberIds) {
  const missing = memberIds.filter((id) => /^\d{1,40}$/.test(id) && id !== '0' && (!names.has(id) || !avatars.has(id)));
  for (let i = 0; i < missing.length && source === api; i += 50) {
    const chunk = missing.slice(i, i + 50);
    try {
      const info = await source.getUserInfo(chunk);
      if (source !== api) return;
      const profiles = info?.changed_profiles ?? {};
      const apply = () => {
        for (const [key, profile] of Object.entries(profiles)) {
          const resolvedId = String(profile?.userId || key.split('_')[0] || '');
          if (!resolvedId) continue;
          const displayName = profile?.displayName || profile?.zaloName || profile?.username || '';
          const avatarUrl = profile?.avatar || '';
          recordContact(resolvedId, displayName, avatarUrl, { cover: profile?.cover || profile?.bgavatar });
          const lastTs = normalizeTimestampMs(profile?.lastActionTime);
          if (lastTs > 0) boundedSet(lastActiveTimes, resolvedId, lastTs, MAX_CACHE_ENTRIES);
        }
      };
      if (messageStore) saveCache(() => messageStore.transaction(apply));
      else apply();
    } catch {
      // Non-fatal: keep partial member metadata on transient lookup errors.
    }
  }
}

async function fetchGroupBatches(source, allGroupIds) {
  const batches = [];
  for (let i = 0; i < allGroupIds.length; i += 50) {
    const batch = allGroupIds.slice(i, i + 50);
    if (batch.length) batches.push(batch);
  }
  const concurrency = 3;
  let cursor = 0;
  let failedBatches = 0;
  async function worker() {
    while (cursor < batches.length && source === api) {
      const batch = batches[cursor++];
      try {
        const info = await source.getGroupInfo(batch);
        if (source !== api) return;
        const groupEntries = Object.entries(info?.gridInfoMap ?? {});
        const missingIds = new Set();
        const recordInitial = () => {
          for (const [, group] of groupEntries) {
            for (const mem of group.currentMems ?? []) {
              if (mem?.id) {
                recordContact(String(mem.id), mem.dName || mem.zaloName || '', mem.avatar || mem.avatar_25 || '', {
                  preferExistingHighRes: true,
                });
              }
            }
            const { allIds } = extractGroupMembers(group, names, avatars, 300);
            for (const mid of allIds.slice(0, 300)) {
              if (!names.has(mid) || !avatars.has(mid)) missingIds.add(mid);
            }
          }
        };
        if (messageStore) saveCache(() => messageStore.transaction(recordInitial));
        else recordInitial();

        if (missingIds.size) {
          await resolveMissingMemberProfiles(source, [...missingIds]);
        }
        if (source !== api) return;

        const applyGroupBatch = () => {
          for (const [id, group] of groupEntries) {
            const title = String(group.name || id).trim() || id;
            const avatarUrl = sanitizeMediaUrl(group.avt || group.fullAvt || '');
            boundedSet(names, id, title, MAX_CACHE_ENTRIES);
            if (avatarUrl) boundedSet(avatars, id, avatarUrl, MAX_CACHE_ENTRIES);
            const { members, member_count } = extractGroupMembers(group, names, avatars, 300);
            emit({
              event: 'thread',
              thread_id: id,
              thread_type: 1,
              title,
              avatar_url: avatarUrl,
              timestamp: latestThreadTs.get(`1:${id}`) || 0,
              unread_count: 0,
              member_count,
              members,
            });
          }
        };
        if (messageStore) saveCache(() => messageStore.transaction(applyGroupBatch));
        else applyGroupBatch();
      } catch {
        failedBatches++;
      }
    }
  }
  await Promise.all(Array.from({ length: Math.min(concurrency, batches.length) }, worker));
  return failedBatches;
}

async function attachAndStartZaloSession(activeApi, myGen, mode) {
  activeApi.listener.on('message', (message) => {
    const threadId = String(message.threadId);
    const params = seenMessageParams(message, threadId, message.type, account);
    if (params) boundedSet(recentSeenParams, `${message.type}:${threadId}:${params.msgId}`, params, 1000);
    const catchup = isStartupCatchupMessage(message?.data?.ts, connectStartedAt, connectedAt);
    handleMessageEvent(message, catchup);
  });
  activeApi.listener.on('undo', (undo) => handleUndoEvent(undo));
  activeApi.listener.on('group_event', (groupEvent) => handleGroupEvent(groupEvent));
  activeApi.listener.on('typing', (typing) => {
    const event = normalizeTyping(typing, account, names);
    if (event) emit(event);
  });
  activeApi.listener.on('seen_messages', (receipts) => {
    for (const event of normalizeReceipts(receipts, 'read', account)) emit(event);
  });
  activeApi.listener.on('delivered_messages', (receipts) => {
    for (const event of normalizeReceipts(receipts, 'delivered', account)) emit(event);
    for (const event of normalizeReceipts(receipts, 'read', account)) emit(event);
  });

  phoneSync = attachPhoneSync(
    activeApi,
    (message) => handleMessageEvent(message, true, {}, { skipCacheWrite: true }),
    emit,
    {
      decodeEventData,
      dataRoot: process.env.CHATHUB_DATA,
      fetch: fetchDirect,
      pendingTransfer: savedSession?.chathub_phone_pending,
      savePending,
    }
  );
  history = attachHistory(activeApi, (message, page) => handleMessageEvent(message, true, page), emit, {
    archive: phoneSync.archive,
    cache: () => ({ page: readCache }),
    phonePending: phoneSync.pending,
  });
  callSignaling = attachCallSignaling(activeApi, emit, {
    decodeEventData,
    names,
    avatars,
    ensureUserProfile,
    engineBinPath: resolveEngineBinPath(process.env, import.meta.url),
  });

  activeApi.listener.on('reaction', (reaction) => handleReactionEvent(reaction));
  activeApi.listener.on('old_reactions', (reactions) => {
    if (!Array.isArray(reactions)) return;
    for (const r of reactions) handleReactionEvent(r);
  });
  // Non-fatal WS parse errors must NOT mark Zalo offline while the socket stays connected.
  activeApi.listener.on('error', () =>
    emit({ event: 'status', text: 'Zalo gặp lỗi tạm thời khi đọc sự kiện; đang duy trì kết nối.' })
  );
  activeApi.listener.on('disconnected', () => {
    stopPresence();
    emit({ event: 'offline', text: 'Zalo đang kết nối lại…' });
  });
  activeApi.listener.on('closed', (closeCode) => {
    stopPresence();
    const wasActive = api === activeApi;
    if (wasActive) {
      api = undefined;
      history?.close();
      history = undefined;
      void phoneSync?.close().catch(() => {});
      phoneSync = undefined;
      void callSignaling?.close().catch(() => {});
      callSignaling = undefined;
    }
    const isConflict = closeCode === 3000 || closeCode === 3003;
    if (
      wasActive &&
      mode === 'pc' &&
      isConflict &&
      savedSession &&
      !shuttingDown &&
      myGen === loginGeneration &&
      !webFallbackInProgress
    ) {
      webFallbackInProgress = true;
      emit({
        event: 'status',
        text: 'Zalo PC đang mở trên máy; tự chuyển ChatHub sang kênh song song…',
      });
      void (async () => {
        try {
          const { chathub_phone_pending, chathub_account_id, ...credentials } = savedSession;
          const webApi = await zaloWeb.login({
            ...credentials,
            userAgent: pickZaloWebUserAgent(savedSession),
          });
          if (shuttingDown || myGen !== loginGeneration) {
            try {
              webApi.listener?.stop?.();
            } catch {}
            return;
          }
          api = webApi;
          await attachAndStartZaloSession(webApi, myGen, 'web');
          if (!initialMetadataSynced && api === webApi) {
            await syncInitialMetadata(webApi);
          }
        } catch {
          if (!shuttingDown && myGen === loginGeneration) {
            emit({
              event: 'offline',
              text: 'Zalo PC đang dùng cùng phiên nên đã ngắt kết nối. Tắt Zalo PC hoặc bấm Kết nối lại.',
            });
          }
        } finally {
          webFallbackInProgress = false;
        }
      })();
      return;
    }
    if (wasActive) {
      const msg = isConflict
        ? 'Zalo đã ngắt vì có phiên Zalo Web khác đang mở. Bấm Kết nối lại để giành lại phiên.'
        : 'Zalo bị ngắt kết nối. Bấm Kết nối lại để kết nối lại.';
      emit({ event: 'offline', text: msg });
    }
  });
  activeApi.listener.on('connected', () => {
    if (!connectedAt) connectedAt = Date.now();
    emit({
      event: 'connected',
      account_id: account,
      text: mode === 'web' ? 'Zalo đã kết nối (song song với Zalo PC).' : 'Zalo đã kết nối.',
    });
    startPresence();
  });
  if (mode === 'pc') {
    activeApi.listener.userAgent = ZALO_PC_USER_AGENT;
  }
  activeApi.listener.start({ retryOnClose: true });
}

async function syncInitialMetadata(activeApi) {
  const friendsRequest = activeApi.getAllFriends(20_000).catch(() => null);
  const groupsRequest = activeApi.getAllGroups().catch(() => null);
  try {
    const ownProfile = await activeApi.fetchAccountInfo();
    const profile = ownProfile?.profile ?? ownProfile;
    if (profile && activeApi === api) {
      recordContact(account, profile.displayName || profile.zaloName || account, profile.avatar || '', { accountProfile: true });
    }
  } catch {
    // Ignore own profile fetch failure.
  }

  let partialMetadataFailure = false;
  try {
    const friends = await friendsRequest;
    if (!friends) throw new Error('Friends unavailable');
    if (activeApi === api) {
      const applyFriends = () => {
        for (const friend of friends ?? []) {
          const id = String(friend.userId);
          const title = String(friend.displayName || friend.zaloName || friend.username || id).trim() || id;
          const avatarUrl = sanitizeMediaUrl(friend.avatar || '');
          const lastTs = hiddenActivity.has(id) ? 0 : normalizeTimestampMs(friend.lastActionTime);
          if (lastTs > 0) boundedSet(lastActiveTimes, id, lastTs, MAX_CACHE_ENTRIES);
          recordContact(id, title, avatarUrl, { cover: friend.cover || friend.bgavatar });
          emit({
            event: 'thread',
            thread_id: id,
            thread_type: 0,
            title,
            avatar_url: avatarUrl,
            cover_url: covers.get(id) || '',
            timestamp: latestThreadTs.get(`0:${id}`) || 0,
            unread_count: 0,
            online: onlineFriends.has(id),
            last_active_ts: lastTs,
          });
          if (lastTs > 0 || onlineFriends.has(id)) {
            const presenceEv = buildPresenceEvent(id, onlineFriends.has(id), lastTs);
            if (presenceEv) emit(presenceEv);
          }
        }
      };
      if (messageStore) saveCache(() => messageStore.transaction(applyFriends));
      else applyFriends();
    }
  } catch {
    partialMetadataFailure = true;
  }

  try {
    const groups = await groupsRequest;
    if (!groups) throw new Error('Groups unavailable');
    if (activeApi === api) {
      const allGroupIds = Object.keys(groups?.gridVerMap ?? {});
      const failedBatches = await fetchGroupBatches(activeApi, allGroupIds);
      if (failedBatches > 0) partialMetadataFailure = true;
    }
  } catch {
    partialMetadataFailure = true;
  }

  if (activeApi === api) {
    initialMetadataSynced = !partialMetadataFailure;
    if (partialMetadataFailure) {
      emit({ event: 'status', text: 'Chưa tải được đầy đủ danh bạ Zalo; tin mới vẫn hiện khi nhận.' });
    }
  }
}

async function restoreLocalMessages(gen) {
  photos?.close();
  photos = await startZaloPhotos(account).catch(() => undefined);
  if (shuttingDown || gen !== loginGeneration) {
    photos?.close();
    return;
  }
  closeCache();
  cacheErrorReported = false;
  try {
    await mkdir(process.env.CHATHUB_DATA, { recursive: true });
    messageStore = openMessageStore(process.env.CHATHUB_DATA, account);
    replayingCache = true;
    try {
      for (const event of messageStore.events()) {
        if (event.event === 'contact') {
          recordContact(event.id, event.name, event.avatar_url, { cover: event.cover_url });
        } else if (event.event === 'thread') {
          if (event.thread_type === 1) {
            if (event.title) boundedSet(names, String(event.thread_id), String(event.title), MAX_CACHE_ENTRIES);
            if (event.avatar_url) boundedSet(avatars, String(event.thread_id), String(event.avatar_url), MAX_CACHE_ENTRIES);
          } else {
            recordContact(event.thread_id, event.title, event.avatar_url);
          }
          emit({
            ...event,
            timestamp: normalizeTimestampMs(event.timestamp),
            unread_count: 0,
            online: false,
          });
        }
      }
      for (const message of messageStore.startup()) handleMessageEvent(message, true);
    } finally {
      replayingCache = false;
    }
  } catch {
    closeCache();
    reportCacheError();
  }
}

async function connect(command) {
  if (connecting || api) return;
  connecting = true;
  webFallbackInProgress = false;
  initialMetadataSynced = false;
  qrCancelled = false;
  connectStartedAt = Date.now();
  connectedAt = 0;
  const myGen = ++loginGeneration;
  emit({ event: 'status', text: 'Zalo: đang kết nối…' });
  let qrRetries = 0;
  let qrDeclined = false;
  let qrExpiredLimit = false;
  try {
    history?.close();
    await phoneSync?.close().catch(() => {});
    await callSignaling?.close().catch(() => {});
    history = undefined;
    phoneSync = undefined;
    callSignaling = undefined;
    savedSession = undefined;
    resetCaches();

    let restored = false;
    if (command.cmd === 'resume') {
      const { chathub_phone_pending, chathub_account_id, ...credentials } = command.session;
      restored = typeof chathub_account_id === 'string' && /^\d{1,40}$/.test(chathub_account_id);
      if (restored) {
        if (account !== chathub_account_id) knownMutes.clear();
        account = chathub_account_id;
      }
      const [login] = await Promise.all([
        zalo.login({ ...credentials, userAgent: ZALO_PC_USER_AGENT }).then(value => ({ value }), error => ({ error })),
        restored && restoreLocalMessages(myGen),
      ]);
      if (!login.value) throw login.error;
      if (restored && String(login.value.getOwnId()) !== account) throw new Error('Zalo account mismatch');
      api = login.value;
      savedSession = command.session;
    } else {
      await mkdir(process.env.CHATHUB_DATA, { recursive: true });
      const qrPath = join(process.env.CHATHUB_DATA, 'zalo-qr.png');
      const qrTmpPath = join(process.env.CHATHUB_DATA, 'zalo-qr.png.tmp');
      api = await zalo.loginQR({ qrPath }, (event) => {
        if (qrCancelled || myGen !== loginGeneration) {
          event.actions?.abort?.();
          return;
        }
        if (event.type === LoginQRCallbackEventType.QRCodeGenerated) {
          qrCancel = event.actions?.abort || null;
          writeFile(qrTmpPath, Buffer.from(event.data.image.replace(/^data:image\/\w+;base64,/, ''), 'base64'))
            .then(async () => {
              if (qrCancelled || myGen !== loginGeneration) {
                await rm(qrTmpPath, { force: true }).catch(() => {});
                await rm(qrPath, { force: true }).catch(() => {});
                return;
              }
              await rename(qrTmpPath, qrPath);
              if (qrCancelled || myGen !== loginGeneration) {
                await rm(qrPath, { force: true }).catch(() => {});
                return;
              }
              emit({ event: 'qr', path: qrPath, text: 'Dùng Zalo trên điện thoại quét mã, rồi xác nhận đăng nhập.' });
            })
            .catch(() => {
              if (!qrCancelled && myGen === loginGeneration) {
                emit({ event: 'error', text: 'Không lưu được mã QR Zalo.' });
              }
            });
        } else if (event.type === LoginQRCallbackEventType.QRCodeExpired) {
          qrCancel = event.actions?.abort || null;
          if (qrRetries >= MAX_QR_RETRIES) {
            qrExpiredLimit = true;
            event.actions?.abort?.();
          } else {
            qrRetries++;
            emit({ event: 'status', text: `Mã QR hết hạn; đang tạo lại (${qrRetries}/${MAX_QR_RETRIES})…` });
            event.actions?.retry?.();
          }
        } else if (event.type === LoginQRCallbackEventType.QRCodeScanned) {
          qrCancel = event.actions?.abort || null;
          emit({ event: 'status', text: 'Đã quét QR; xác nhận trên điện thoại.' });
        } else if (event.type === LoginQRCallbackEventType.QRCodeDeclined) {
          qrDeclined = true;
          qrCancel = null;
          // Settle zca-js loginQR promise cleanly instead of hanging forever.
          event.actions?.abort?.();
        } else if (event.type === LoginQRCallbackEventType.GotLoginInfo) {
          qrCancel = null;
          savedSession = event.data;
          emit({ event: 'session', session: event.data });
        }
      });
      if (qrCancelled || myGen !== loginGeneration) {
        api = undefined;
        return;
      }
    }

    qrCancel = null;
    if (account !== String(api.getOwnId())) knownMutes.clear();
    account = String(api.getOwnId());
    if (!restored || !messageStore) await restoreLocalMessages(myGen);
    if (shuttingDown || myGen !== loginGeneration) return;
    if (savedSession && savedSession.chathub_account_id !== account) {
      savedSession = { ...savedSession, chathub_account_id: account };
      emit({ event: 'session', session: savedSession });
    }

    const activeApi = api;
    await attachAndStartZaloSession(activeApi, myGen, 'pc');
    emit({ event: 'status', text: 'Zalo đã đăng nhập; đang mở kênh nhận tin…' });
    await syncInitialMetadata(activeApi);
  } catch (err) {
    qrCancel = null;
    if (qrDeclined) {
      emit({ event: 'error', text: 'Bạn đã từ chối đăng nhập Zalo trên điện thoại.' });
    } else if (qrExpiredLimit) {
      emit({ event: 'error', text: 'Mã QR Zalo đã hết hạn quá số lần tạo lại. Bấm kết nối Zalo để thử lại.' });
    } else if (err?.name === 'ZaloApiLoginQRAborted') {
      emit({ event: 'status', text: 'Đã hủy đăng nhập Zalo.' });
    } else {
      emit({
        event: api ? 'status' : 'error',
        text: api
          ? 'Chưa tải được đầy đủ danh bạ Zalo; tin mới vẫn hiện khi nhận.'
          : 'Không đăng nhập được Zalo. Kiểm tra mạng, QR hoặc kết nối lại.',
      });
    }
  } finally {
    qrCancel = null;
    connecting = false;
  }
}

async function gracefulShutdown() {
  if (shuttingDown) return;
  shuttingDown = true;
  photos?.close();
  qrCancelled = true;
  clearTimeout(profileBatchTimer);
  profileBatchTimer = undefined;
  stopPresence();
  try {
    qrCancel?.();
  } catch {}
  qrCancel = null;
  rejectPendingSessionSaves();
  history?.close();
  history = undefined;
  await phoneSync?.close().catch(() => {});
  phoneSync = undefined;
  await callSignaling?.close().catch(() => {});
  callSignaling = undefined;
  try {
    api?.listener.stop();
  } catch {}
  api = undefined;
  closeCache();
  await new Promise((resolve) => {
    const t = setTimeout(resolve, 150);
    t.unref();
    if (process.stdout.writableLength === 0) {
      clearTimeout(t);
      resolve();
    } else {
      process.stdout.once('drain', () => {
        clearTimeout(t);
        resolve();
      });
    }
  });
  process.exit(0);
}

async function handle(command) {
  if (command.cmd === 'session_saved') {
    validateAccount(command, account);
    sessionSaves.get(command.request_id)?.(command.success === true);
    return;
  }
  if (command.cmd === 'cancel_login') {
    qrCancelled = true;
    const cancel = qrCancel;
    qrCancel = null;
    try {
      cancel?.();
    } catch {}
    if (process.env.CHATHUB_DATA) {
      await rm(join(process.env.CHATHUB_DATA, 'zalo-qr.png'), { force: true }).catch(() => {});
      await rm(join(process.env.CHATHUB_DATA, 'zalo-qr.png.tmp'), { force: true }).catch(() => {});
    }
    emit({ event: 'status', text: 'Đã hủy đăng nhập Zalo.' });
    return;
  }
  if (command.cmd === 'login' || command.cmd === 'resume') return connect(command);
  if (command.cmd === 'retry_phone_sync') {
    try {
      validateAccount(command, account);
      if (!phoneSync) {
        emit({
          event: 'zalo_sync',
          stage: 'failed',
          message: 'Zalo chưa kết nối để đồng bộ bản sao điện thoại.',
          reason: 'OFFLINE',
          can_retry: true,
          imported_threads: 0,
          imported_messages: 0,
        });
        emit({ event: 'status', text: 'Zalo: chưa kết nối để thử lại đồng bộ điện thoại.' });
        return;
      }
      await phoneSync.retry({ repair: command.repair === true });
    } catch {
      emit({
        event: 'zalo_sync',
        stage: 'failed',
        message: 'Tài khoản Zalo không khớp hoặc chưa kết nối để đồng bộ điện thoại.',
        reason: 'ACCOUNT_MISMATCH',
        can_retry: true,
        imported_threads: 0,
        imported_messages: 0,
      });
      emit({ event: 'status', text: 'Zalo: không thể thử lại đồng bộ điện thoại vì tài khoản chưa sẵn sàng.' });
    }
    return;
  }
  if (command.cmd === 'viewed_messages') {
    try {
      validateAccount(command, account);
      const {thread_id: threadId, thread_type: type, message_ids: ids} = command;
      if (!api || ![0, 1].includes(type) || !/^\d{1,40}$/.test(threadId) ||
          !Array.isArray(ids) || ids.length > 50) return;
      const messages = [...new Set(ids)].filter(id => typeof id === 'string' && /^\d{1,40}$/.test(id))
        .map(id => {
          const cached = messageStore?.getMessage(threadId, type, id);
          return cached ? seenMessageParams(cached, threadId, type, account)
            : recentSeenParams.get(`${type}:${threadId}:${id}`);
        }).filter(Boolean);
      if (messages.length) await api.sendSeenEvent(messages, type);
    } catch {
      // Visibility and this best-effort receipt do not affect message sync.
    }
    return;
  }
  if (command.cmd === 'recall_message') {
    const {thread_id: thread, thread_type: type, message_id: id} = command;
    try {
      validateAccount(command, account);
      const source = messageStore?.getMessage(thread, type, id) || recentReplySources.get(`${type}:${thread}:${id}`);
      const payload = undoForSend(command, source);
      const active = api;
      await withDeadline(() => active.undo(payload, thread, type), 30_000);
      if (active !== api || command.account_id !== account) return;
      handleMessageEvent({threadId: thread, type, isSelf: true,
        data: {uidFrom: account, msgId: id, ts: source.data.ts, msgType: 'chat.undo', content: '[Tin nhắn đã được thu hồi]'}}, true);
    } catch {
      emit({event:'recall_error',text:'Zalo chưa xác nhận thu hồi. Kiểm tra thời hạn và chờ tin gốc đồng bộ rồi thử lại.'});
    }
    return;
  }
  if (command.cmd === 'set_thread_mute') {
    const source = api;
    try {
      validateAccount(command, account);
      const {thread_id, thread_type, enabled} = command;
      if (!source || !/^\d{1,40}$/.test(thread_id) || ![0,1].includes(thread_type) || typeof enabled !== 'boolean')
        throw new Error('Invalid mute target');
      ++muteVersion;
      await withDeadline(() => source.setMute({
        action: enabled ? MuteAction.MUTE : MuteAction.UNMUTE, duration:MuteDuration.FOREVER,
      }, thread_id, thread_type), 12000);
      if (source !== api) return;
      const row = {thread_id,thread_type,mute_until:enabled ? -1 : 0};
      const key = thread_type + ':' + thread_id;
      if (enabled) knownMutes.set(key,row);
      else knownMutes.delete(key);
      emit({event:'thread_mute', ...row});
    } catch {
      if (source === api) emit({event:'status',text:'Zalo: chưa xác nhận thay đổi thông báo.'});
    }
    if (source && source === api) void refreshMutes(source);
    return;
  }
  if (command.cmd === 'refresh_presence') {
    try {
      validateAccount(command, account);
      if (command.thread_type === 0) void refreshPeerActivity(String(command.thread_id));
    } catch {}
    return;
  }
  if (command.cmd === 'fetch_history' || command.cmd === 'fetch_older') {
    try {
      validateAccount(command, account);
      if (!api || !history) throw new Error('Offline');
      if (command.cmd === 'fetch_history') {
        if (command.thread_type === 0) {
          ensureUserProfile(command.thread_id, true);
          void refreshPeerActivity(String(command.thread_id));
        }
        const cachedPage = readCache({
          thread_id: command.thread_id,
          thread_type: command.thread_type,
          before: Date.now() + CLOCK_SKEW_MS,
          limit: 100,
        });
        replayingCache = true;
        try {
          for (const message of cachedPage?.messages || []) handleMessageEvent(message, true);
        } finally {
          replayingCache = false;
        }
        await Promise.all([
          phoneSync?.openThread(command.thread_id, command.thread_type).catch(() => {}),
          command.thread_type === 1 ? history.openGroup(command.thread_id) : undefined,
        ]);
      } else {
        await history.load(command);
      }
    } catch {
      if (command.cmd === 'fetch_older') {
        emit({
          event: 'history_page',
          thread_id: command.thread_id,
          request_id: command.request_id,
          error: 'Zalo chưa kết nối đúng tài khoản. Đang giữ nguyên tin đã nhận.',
        });
      }
    }
    return;
  }
  if (
    command.cmd === 'start_call' ||
    command.cmd === 'answer_call' ||
    command.cmd === 'reject_call' ||
    command.cmd === 'end_call' ||
    command.cmd === 'set_call_mute' ||
    command.cmd === 'set_call_camera' ||
    command.cmd === 'set_call_screen_share'
  ) {
    const callId = String(command.call_id || '');
    const threadId = String(command.thread_id || '');
    try {
      if (!api || !callSignaling) throw new Error('Offline');
      validateAccount(command, account);
    } catch {
      if (command.cmd === 'start_call' || command.cmd === 'answer_call') {
        emit({
          event: 'call_status',
          call_id: callId,
          thread_id: threadId,
          ok: false,
          state: 'failed',
          detail: 'Zalo chưa kết nối để thực hiện cuộc gọi thoại.',
          message: 'Zalo chưa kết nối để thực hiện cuộc gọi thoại.',
        });
      } else if (command.cmd === 'reject_call' || command.cmd === 'end_call') {
        emit({
          event: 'call_ended',
          call_id: callId,
          thread_id: threadId,
          reason: 'offline',
          detail: '',
          message: '',
        });
      }
      return;
    }
    if (command.cmd === 'start_call') await callSignaling.startCall(command);
    else if (command.cmd === 'answer_call') await callSignaling.answerCall(command);
    else if (command.cmd === 'reject_call') await callSignaling.rejectCall(command);
    else if (command.cmd === 'end_call') await callSignaling.endCall(command);
    else if (command.cmd === 'set_call_mute') await callSignaling.setCallMute(command);
    else if (command.cmd === 'set_call_camera') await callSignaling.setCallCamera(command);
    else if (command.cmd === 'set_call_screen_share') await callSignaling.setCallScreenShare(command);
    return;
  }
  if (command.cmd === 'send_attachment') {
    const reqId = String(command.request_id || command.client_id || '');
    const filePath = typeof command.file_path === 'string' ? command.file_path : '';
    let sentId = '';
    try {
      validateSendAttachment(command);
      if (!api) throw new Error('Offline');
      validateAccount(command, account);
      const threadType = Number(command.thread_type) || 0;
      const caption = typeof command.text === 'string' ? command.text : '';
      const quote = resolveQuote(command);
      if (quote && !caption.trim()) throw new Error('Zalo replies require text');
      const result = await withDeadline(
        () => api.sendMessage({ msg: caption, attachments: [filePath], quote }, command.thread_id, threadType),
        90_000
      );
      const id = result?.message?.msgId || result?.attachment?.[0]?.msgId;
      if (!id || String(id) === '0') throw new Error('No confirmation');
      sentId = String(id);
    } catch {
      sentId = '';
    } finally {
      if (filePath && process.env.CHATHUB_DATA) {
        const uploadsRoot = resolve(join(process.env.CHATHUB_DATA, 'uploads')) + sep;
        const resolvedFile = resolve(filePath);
        if (resolvedFile.toLowerCase().startsWith(uploadsRoot.toLowerCase())) {
          await rm(resolvedFile, { force: true }).catch(() => {});
        }
      }
    }
    if (sentId) {
      emit({ event: 'sent', request_id: reqId, client_id: reqId, id: sentId });
    } else {
      emit({
        event: 'send_error',
        request_id: reqId,
        client_id: reqId,
        text: 'Chưa xác nhận gửi tệp Zalo. Kiểm tra hội thoại trước khi thử lại.',
      });
    }
    return;
  }
  if (command.cmd === 'send') {
    try {
      validateSend(command);
      if (!api) throw new Error('Offline');
      validateAccount(command, account);
      const quote = resolveQuote(command);
      const body = quote ? { msg: command.text, quote } : command.text;
      const result = await withDeadline(() => api.sendMessage(body, command.thread_id, command.thread_type), 60_000);
      const id = result?.message?.msgId;
      if (!id || String(id) === '0') throw new Error('No confirmation');
      saveCache(() =>
        messageStore?.put(
          {
            type: command.thread_type,
            threadId: command.thread_id,
            isSelf: true,
            data: {
              msgId: String(id),
              cliMsgId: result.message.cliMsgId ?? result.message.clientId,
              uidFrom: account,
              ts: Date.now(),
              msgType: 'webchat',
              content: command.text,
              quote: quote && {
                globalMsgId: quote.msgId, cliMsgId: quote.cliMsgId, ownerId: quote.uidFrom,
                fromD: command.quote.sender, msg: command.quote.text,
              },
              dName: '',
            },
          },
          false
        )
      );
      emit({ event: 'sent', request_id: command.request_id, id: String(id) });
    } catch {
      emit({
        event: 'send_error',
        request_id: String(command.request_id ?? ''),
        text: 'Chưa xác nhận gửi Zalo. Bản nháp được giữ; kiểm tra hội thoại trước khi gửi lại.',
      });
    }
  } else if (command.cmd === 'shutdown') {
    await gracefulShutdown();
  } else {
    emit({ event: 'error', text: 'Lệnh Zalo không hợp lệ.' });
  }
}

process.on('unhandledRejection', () => {
  if (!shuttingDown) emit({ event: 'status', text: 'Zalo vừa bỏ qua một lỗi bất đồng bộ tạm thời.' });
});
process.on('uncaughtException', () => {
  if (!shuttingDown) {
    emit({ event: 'error', text: 'Bộ kết nối Zalo gặp lỗi không mong muốn; vui lòng kết nối lại.' });
    void gracefulShutdown();
  }
});

const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
input.on('line', (line) => {
  if (line.length > 2_000_000) return emit({ event: 'error', text: 'Lệnh Zalo quá lớn.' });
  try {
    void handle(JSON.parse(line)).catch(() => emit({ event: 'error', text: 'Không xử lý được lệnh Zalo.' }));
  } catch {
    emit({ event: 'error', text: 'Lệnh Zalo không hợp lệ.' });
  }
});
input.on('close', () => {
  void gracefulShutdown();
});
emit({ event: 'ready' });
