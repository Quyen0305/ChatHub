import { open, stat } from 'node:fs/promises';

const ZALO_REACTION_MAP = {
  '/-heart': '❤️',
  '/-strong': '👍',
  ':>': '😆',
  ':o': '😮',
  ':-((': '😢',
  ':-h': '😠',
  ':-*': '😘',
  ":')": '😂',
  '/-shit': '💩',
  '/-rose': '🌹',
  '/-break': '💔',
  '/-weak': '👎',
  ';xx': '😍',
  ';-/': '😕',
  ';-)': '😉',
  '/-fade': '🥀',
  '/-li': '☀️',
  '/-bd': '🎂',
  '/-bome': '💣',
  '/-ok': '👌',
  '/-v': '✌️',
  '/-thanks': '🙏',
  '/-punch': '👊',
  '/-share': '↪️',
  '_()_': '🙏',
  '/-no': '🙅',
  '/-bad': '👎',
  '/-loveu': '🤟',
  '--b': '😓',
  ':((': '😭',
  'x-)': '😎',
  '8-)': '🤓',
  ';-d': '😁',
  'b-)': '😎',
  ':--|': '😐',
  'p-(': '😔',
  ':-bye': '👋',
  '|-)': '😴',
  ':wipe': '😅',
  ':-dig': '😤',
  '&-(': '😖',
  ':handclap': '👏',
  '>-|': '😡',
  ':-f': '🤬',
  ':-l': '😠',
  ':-r': '😠',
  ';-x': '🤫',
  ':-o': '😲',
  ';-s': '😳',
  ';-a': '😱',
  ':-<': '😞',
  ':))': '🤣',
  '$-)': '🤑',
  '/-beer': '🍺',
};

function safeIdString(value) {
  if (value === null || value === undefined) return '';
  if (typeof value === 'object' && typeof value.toFixed === 'function') return value.toFixed(0);
  return String(value);
}

function tryParseJsonObject(value) {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  if (!trimmed.startsWith('{') || !trimmed.endsWith('}')) return null;
  try {
    const parsed = JSON.parse(trimmed);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function formatByteSize(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return '';
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function formatDurationMs(ms) {
  const n = Number(ms);
  if (!Number.isFinite(n) || n <= 0) return '';
  const totalSec = Math.max(1, Math.round(n / 1000));
  const min = Math.floor(totalSec / 60);
  const sec = String(totalSec % 60).padStart(2, '0');
  return `${min}:${sec}`;
}

function formatCallDurationSec(seconds) {
  const total = Math.max(0, Math.round(Number(seconds) || 0));
  const hrs = Math.floor(total / 3600);
  const mins = Math.floor((total % 3600) / 60);
  const secs = total % 60;
  if (hrs > 0) {
    return `${hrs}:${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
  }
  return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
}

function extractZaloCall(msgType, c, params) {
  const action = typeof c?.action === 'string' ? c.action.trim().toLowerCase() : '';
  const lowerType = String(msgType || '').toLowerCase();
  const isCallAction =
    action === 'recommened.misscall' ||
    action === 'recommened.calltime' ||
    action === 'recommened.calling' ||
    action === 'recommened.receivecall' ||
    action === 'recommender.call' ||
    action === 'recommended.call' ||
    /^recommen[a-z]*\.(miss|receive)?call(ing|time)?$/.test(action);
  const isCallMsgType = lowerType.includes('call');
  if (!isCallAction && !isCallMsgType) return null;

  const title = typeof c?.title === 'string' ? c.title.trim() : '';
  const desc = typeof c?.description === 'string' ? c.description.trim() : '';
  const rawType = params?.calltype ?? params?.callType ?? params?.call_type ?? c?.calltype ?? c?.callType ?? c?.call_type;
  const isVideo =
    rawType === 1 ||
    rawType === '1' ||
    String(rawType || '').toLowerCase() === 'video' ||
    Boolean(params?.isVideo ?? c?.isVideo) ||
    /video/i.test(lowerType) ||
    /video/i.test(action) ||
    /video/i.test(title) ||
    /video/i.test(desc);
  const mode = isVideo ? 'video' : 'audio';

  const rawDurMs = params?.duration_ms ?? params?.durationMs ?? c?.duration_ms ?? c?.durationMs;
  const rawDurSec = params?.duration ?? params?.call_duration ?? c?.duration ?? c?.call_duration;
  let durationSec = 0;
  if (rawDurMs !== undefined && rawDurMs !== null && rawDurMs !== '') {
    const ms = Number(rawDurMs);
    if (Number.isFinite(ms) && ms > 0) durationSec = Math.round(ms / 1000);
  } else if (rawDurSec !== undefined && rawDurSec !== null && rawDurSec !== '') {
    const sec = Number(rawDurSec);
    if (Number.isFinite(sec) && sec > 0) durationSec = Math.round(sec);
  }

  const rawReason = params?.reason ?? c?.reason;
  const reason = rawReason !== undefined && rawReason !== null && rawReason !== '' ? Number(rawReason) : NaN;
  const rawStatus = String(params?.status ?? c?.status ?? '').trim().toUpperCase();
  const hintText = `${rawStatus} ${title} ${desc}`;

  let state;
  if (reason === 3 || reason === 4 || reason === 5 || /reject|cancel|declin|từ chối|đã hủy/i.test(hintText)) {
    state = 'rejected';
    durationSec = 0;
  } else if (
    action === 'recommened.misscall' ||
    rawStatus === 'MISSCALL' ||
    rawStatus === 'MISSED' ||
    reason === 1 ||
    reason === 2 ||
    /miss|nhỡ|không trả lời|máy bận/i.test(hintText)
  ) {
    state = 'missed';
    durationSec = 0;
  } else if (rawStatus === 'ONGOING' || action.includes('ongoing')) {
    state = 'ongoing';
  } else if (action === 'recommened.calltime' || rawStatus === 'CALLTIME' || rawStatus === 'ENDED' || durationSec > 0) {
    state = 'ended';
  } else if (action === 'recommened.calling' || action === 'recommened.receivecall' || rawStatus === 'STARTED') {
    state = 'started';
  } else {
    state = 'ended';
  }

  const kindLabel = mode === 'video' ? 'Cuộc gọi video' : 'Cuộc gọi thoại';
  let text;
  if (state === 'missed') {
    text = `${kindLabel} nhỡ`;
  } else if (state === 'rejected') {
    text = `${kindLabel} bị từ chối`;
  } else if (state === 'ongoing') {
    text = `${kindLabel} đang diễn ra`;
  } else if (state === 'started') {
    text = `Đã bắt đầu ${kindLabel.toLowerCase()}`;
  } else {
    text = durationSec > 0 ? `${kindLabel} (${formatCallDurationSec(durationSec)})` : `${kindLabel} đã kết thúc`;
  }

  return {
    text,
    call: {
      mode,
      state,
      duration_sec: durationSec,
    },
  };
}

export function mapZaloReactionIcon(icon) {
  if (typeof icon !== 'string') return '';
  const trimmed = icon.trim();
  if (!trimmed) return '';
  return ZALO_REACTION_MAP[trimmed] || trimmed;
}

const ZALO_MEDIA_HOSTS = ['zdn.vn', 'zadn.vn', 'zalo.me', 'zaloapp.com', 'zaloapp.com.vn'];

export function sanitizeMediaUrl(raw) {
  if (typeof raw !== 'string') return '';
  const trimmed = raw.trim();
  if (!trimmed || !/^https?:\/\//i.test(trimmed)) return '';
  let u;
  try {
    u = new URL(trimmed);
  } catch {
    return '';
  }
  if (!u.hostname) return '';
  if (u.protocol === 'http:') {
    const host = u.hostname.toLowerCase();
    if (ZALO_MEDIA_HOSTS.some((h) => host === h || host.endsWith('.' + h))) {
      u.protocol = 'https:';
    }
  }
  return u.href;
}

function pickFirstValidUrl(...candidates) {
  for (const c of candidates) {
    const clean = sanitizeMediaUrl(c);
    if (clean) return clean;
  }
  return '';
}

export function isStartupCatchupMessage(msgTs, connectStartedAt, connectedAt = 0) {
  const ts = normalizeTimestampMs(msgTs);
  if (ts <= 0) return false;
  if (connectStartedAt > 0 && ts < connectStartedAt - 10_000) return true;
  if (connectedAt > 0 && Date.now() - connectedAt < 4_000 && ts < connectedAt) return true;
  return false;
}

export function normalizeTimestampMs(ts) {
  const n = Number(ts);
  if (!Number.isFinite(n) || n <= 0) return 0;
  // Convert 10-digit Unix seconds (2001..2286) to 13-digit ms without disturbing small synthetic test timestamps.
  if (n >= 1_000_000_000 && n < 10_000_000_000) return Math.round(n * 1000);
  if (n >= 1_000_000_000_000_000) return Math.round(n / 1000);
  return Math.round(n);
}

export function readImageDimensions(buf) {
  if (!Buffer.isBuffer(buf) || buf.length < 10) return null;
  // PNG: 8-byte signature + IHDR chunk (width @ 16, height @ 20)
  if (
    buf.length >= 24 &&
    buf[0] === 0x89 &&
    buf[1] === 0x50 &&
    buf[2] === 0x4e &&
    buf[3] === 0x47 &&
    buf[4] === 0x0d &&
    buf[5] === 0x0a &&
    buf[6] === 0x1a &&
    buf[7] === 0x0a
  ) {
    const width = buf.readUInt32BE(16);
    const height = buf.readUInt32BE(20);
    if (width > 0 && height > 0) return { width, height };
    return null;
  }
  // GIF87a / GIF89a: width @ 6 (LE), height @ 8 (LE)
  if (
    buf.length >= 10 &&
    buf[0] === 0x47 &&
    buf[1] === 0x49 &&
    buf[2] === 0x46 &&
    buf[3] === 0x38 &&
    (buf[4] === 0x37 || buf[4] === 0x39) &&
    buf[5] === 0x61
  ) {
    const width = buf.readUInt16LE(6);
    const height = buf.readUInt16LE(8);
    if (width > 0 && height > 0) return { width, height };
    return null;
  }
  // WebP: RIFF....WEBP (VP8 / VP8L / VP8X)
  if (
    buf.length >= 30 &&
    buf.toString('ascii', 0, 4) === 'RIFF' &&
    buf.toString('ascii', 8, 12) === 'WEBP'
  ) {
    const chunk = buf.toString('ascii', 12, 16);
    if (chunk === 'VP8 ' && buf[23] === 0x9d && buf[24] === 0x01 && buf[25] === 0x2a) {
      const width = buf.readUInt16LE(26) & 0x3fff;
      const height = buf.readUInt16LE(28) & 0x3fff;
      if (width > 0 && height > 0) return { width, height };
    } else if (chunk === 'VP8L' && buf[20] === 0x2f) {
      const bits = buf.readUInt32LE(21);
      const width = (bits & 0x3fff) + 1;
      const height = ((bits >> 14) & 0x3fff) + 1;
      if (width > 0 && height > 0) return { width, height };
    } else if (chunk === 'VP8X') {
      const width = buf.readUIntLE(24, 3) + 1;
      const height = buf.readUIntLE(27, 3) + 1;
      if (width > 0 && height > 0) return { width, height };
    }
    return null;
  }
  // JPEG: SOI (FF D8), scan segments until SOF0..SOF15 (excluding DHT C4, JPG C8, DAC CC)
  if (buf.length >= 4 && buf[0] === 0xff && buf[1] === 0xd8) {
    let offset = 2;
    while (offset + 3 < buf.length) {
      if (buf[offset] !== 0xff) {
        offset++;
        continue;
      }
      while (offset < buf.length && buf[offset] === 0xff) offset++;
      if (offset >= buf.length) break;
      const marker = buf[offset++];
      // Standalone markers without length
      if (marker === 0xd8 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) continue;
      // EOI or SOS (image scan data begins)
      if (marker === 0xd9 || marker === 0xda) break;
      if (offset + 1 >= buf.length) break;
      const segLen = buf.readUInt16BE(offset);
      if (segLen < 2 || offset + segLen > buf.length) break;
      const isSof =
        (marker >= 0xc0 && marker <= 0xc3) ||
        (marker >= 0xc5 && marker <= 0xc7) ||
        (marker >= 0xc9 && marker <= 0xcb) ||
        (marker >= 0xcd && marker <= 0xcf);
      if (isSof && segLen >= 7) {
        const height = buf.readUInt16BE(offset + 3);
        const width = buf.readUInt16BE(offset + 5);
        if (width > 0 && height > 0) return { width, height };
        return null;
      }
      offset += segLen;
    }
  }
  return null;
}

export async function imageMetadataGetter(filePath) {
  const info = await stat(filePath);
  const readSize = Math.min(info.size, 256 * 1024);
  if (readSize <= 0) return null;
  const fh = await open(filePath, 'r');
  try {
    const buf = Buffer.alloc(readSize);
    const { bytesRead } = await fh.read(buf, 0, readSize, 0);
    const dims = readImageDimensions(buf.subarray(0, bytesRead));
    if (!dims) return { width: 1, height: 1, size: info.size };
    return { width: dims.width, height: dims.height, size: info.size };
  } finally {
    await fh.close();
  }
}

export function extractGroupMembers(group, namesMap, avatarsMap, maxMembers = 300) {
  const creatorId = safeIdString(group?.creatorId);
  const adminSet = new Set((Array.isArray(group?.adminIds) ? group.adminIds : []).map(safeIdString).filter(Boolean));
  const byId = new Map();
  const addMember = (rawId, name, avatar) => {
    const id = safeIdString(rawId).split('_')[0];
    if (!id || id === '0') return;
    const role = id === creatorId ? 'owner' : adminSet.has(id) ? 'admin' : 'member';
    const existing = byId.get(id);
    const cleanName = String(name || '').trim();
    const cleanAvatar = String(avatar || '').trim();
    const resolvedName = (cleanName && cleanName !== id ? cleanName : '') || existing?.name || namesMap?.get(id) || id;
    const resolvedAvatar = cleanAvatar || existing?.avatar_url || avatarsMap?.get(id) || '';
    byId.set(id, { id, name: resolvedName, avatar_url: resolvedAvatar, role });
  };
  for (const mem of Array.isArray(group?.currentMems) ? group.currentMems : []) {
    if (mem?.id) addMember(mem.id, mem.dName || mem.zaloName || '', mem.avatar || mem.avatar_25 || '');
  }
  for (const mid of Array.isArray(group?.memberIds) ? group.memberIds : []) addMember(mid, '', '');
  for (const mv of Array.isArray(group?.memVerList) ? group.memVerList : []) addMember(mv, '', '');
  for (const aid of adminSet) addMember(aid, '', '');
  if (creatorId) addMember(creatorId, '', '');

  const members = [...byId.values()].slice(0, maxMembers);
  const totalMember = Number(group?.totalMember);
  const member_count = Number.isSafeInteger(totalMember) && totalMember > 0 ? Math.max(totalMember, members.length) : members.length;
  return { members, member_count, allIds: [...byId.keys()] };
}

export function buildPresenceEvent(id, online, lastActiveTs = 0) {
  const uid = safeIdString(id);
  if (!uid) return null;
  const normalizedTs = normalizeTimestampMs(lastActiveTs);
  const isOnline = Boolean(online);
  return {
    event: 'presence',
    thread_id: uid,
    id: uid,
    online: isOnline,
    state: isOnline ? 'online' : 'unknown',
    last_active_ts: normalizedTs,
    ...(isOnline ? { until: Date.now() + 90_000 } : {}),
  };
}

export function normalizeTyping(typing, ownId, namesMap) {
  const thread_id = safeIdString(typing?.threadId);
  const sender_id = safeIdString(typing?.data?.uid);
  if (!thread_id || !sender_id || sender_id === ownId || typing.isSelf) return null;
  const sender = namesMap?.get(sender_id) || sender_id;
  return { event: 'typing', thread_id, sender_id, sender, active: true };
}

export function normalizeReceipts(receipts, status, ownId) {
  if (!Array.isArray(receipts) || !['read', 'delivered'].includes(status)) return [];
  return receipts.flatMap((receipt) => {
    const d = receipt?.data;
    const thread_id = safeIdString(receipt?.threadId);
    // Same server msgId used by live messages and phone history; realMsgId is E2EE metadata.
    const id = safeIdString(d?.msgId);
    if (!thread_id || !id) return [];
    const recipients = status === 'delivered' ? d?.deliveredUids
      : d?.seenUids ?? (receipt.type === 0 && d?.idTo ? [d.idTo] : []);
    if (!Array.isArray(recipients)) return [];
    const uniqueSenders = [...new Set(recipients.map(safeIdString).filter((uid) => uid && uid !== ownId))];
    return uniqueSenders.map((sender_id) => ({
      event: 'receipt',
      thread_id,
      sender_id,
      status,
      message_ids: [id],
    }));
  });
}

export function seenMessageParams(message, threadId, type, account) {
  const data = message?.data;
  if (!data || ![0, 1].includes(type) || message.type !== type || String(message.threadId) !== threadId ||
      message.isSelf || String(data.uidFrom) === account || String(data.uidFrom) === '0' ||
      ['chat.delete', 'chat.undo'].includes(data.msgType)) return null;
  const msgId = safeIdString(data.msgId);
  const cliMsgId = safeIdString(data.cliMsgId);
  const uidFrom = safeIdString(data.uidFrom);
  const idTo = safeIdString(data.idTo);
  if (![msgId, cliMsgId, uidFrom, idTo].every(id => /^\d{1,40}$/.test(id)) ||
      (type === 0 ? uidFrom !== threadId || idTo !== account : idTo !== threadId) ||
      !data.msgType || !normalizeTimestampMs(data.ts)) return null;
  return { msgId, cliMsgId, uidFrom, idTo, msgType: data.msgType, st: data.st, at: data.at, cmd: data.cmd, ts: data.ts };
}

export function normalizeOnlineFriends(snapshot, ownId) {
  if (!Array.isArray(snapshot?.onlines)) return null;
  // status contains custom text. Membership in onlines is online evidence.
  return [...new Set(snapshot.onlines.map((friend) => safeIdString(friend?.userId)).filter((id) => id && id !== ownId))];
}

function extractAttachmentItem(item, msgType) {
  if (!item || typeof item !== 'object') return null;
  const params = tryParseJsonObject(item.params) || item.params;
  const href = pickFirstValidUrl(item.hdUrl, item.oriUrl, item.normalUrl, item.href, item.rawUrl,
    params?.hdUrl, params?.oriUrl, params?.normalUrl);
  const thumb = pickFirstValidUrl(item.thumb, item.thumbUrl, params?.thumbUrl);
  const title = (typeof item.title === 'string' && item.title.trim()) || (typeof item.fileName === 'string' && item.fileName.trim()) || '';
  if (!href && !thumb) return null;
  const image = /\.(jpe?g|png|gif|webp)([?#]|$)/i.test(href);
  if (/\.(mp4|mov|webm|m4v)([?#]|$)/i.test(href) || (msgType === 'chat.video.msg' && !image)) {
    return { kind: 'video', url: href, preview_url: thumb, name: title || 'Video' };
  }
  if (msgType === 'chat.photo' || msgType === 'chat.gif' || msgType === 'chat.doodle' || image) {
    const imgUrl = href || thumb || pickFirstValidUrl(params?.hd);
    return { kind: 'image', url: imgUrl, preview_url: thumb || imgUrl, name: title };
  }
  if (msgType === 'share.file') {
    if (!href) return null;
    return { kind: 'file', url: href, preview_url: thumb, name: title || 'Tệp đính kèm' };
  }
  return { kind: 'link', url: href || thumb, preview_url: thumb, name: title || href || thumb };
}

function isLikelyWebLinkNotFile(url, title, params) {
  if (!url) return false;
  if (params?.fileSize || params?.fileExt || params?.checksum) return false;
  try {
    const u = new URL(url);
    const host = u.hostname.toLowerCase();
    if (ZALO_MEDIA_HOSTS.some((h) => host === h || host.endsWith('.' + h))) return false;
    const hasFileExt = /\.[a-z0-9]{2,6}$/i.test(u.pathname) && !/\.(html?|php|aspx?|jsp)$/i.test(u.pathname);
    const titleHasExt = Boolean(title && !/^https?:\/\//i.test(title) && /\.[a-z0-9]{2,6}$/i.test(title));
    return !hasFileExt && !titleHasExt;
  } catch {
    return false;
  }
}

export function extractZaloContent(d) {
  const msgType = String(d?.msgType || '');
  let c = d?.content;
  const attachments = [];

  if (msgType === 'chat.undo' || msgType === 'chat.delete') {
    return { text: '[Tin nhắn đã được thu hồi]', attachments };
  }

  if (typeof c === 'string') {
    const trimmed = c.trim();
    if (msgType === 'chat.video.msg' && sanitizeMediaUrl(trimmed)) {
      attachments.push({ kind: 'video', url: sanitizeMediaUrl(trimmed), preview_url: '', name: 'Video' });
      return { text: '[Video]', attachments };
    }
    if (msgType === 'chat.photo' || msgType === 'chat.gif') {
      const cleanUrl = sanitizeMediaUrl(trimmed);
      if (cleanUrl) {
        attachments.push({ kind: 'image', url: cleanUrl, preview_url: cleanUrl, name: '' });
        return { text: '[Hình ảnh]', attachments };
      }
    }
    // In Zalo history/archive, non-text content is frequently delivered as a JSON string.
    if (msgType && msgType !== 'webchat') {
      const parsed = tryParseJsonObject(trimmed);
      if (parsed) {
        c = parsed;
      } else {
        const stringCall = extractZaloCall(msgType, { title: trimmed }, null);
        if (stringCall) return { text: stringCall.text, attachments, call: stringCall.call };
        return { text: c, attachments };
      }
    } else {
      return { text: c, attachments };
    }
  }

  if (c && typeof c === 'object') {
    if ('deleteMsg' in c) {
      return { text: '[Tin nhắn đã được thu hồi]', attachments };
    }
    const params = tryParseJsonObject(c.params) || (c.params && typeof c.params === 'object' ? c.params : null);
    const href = pickFirstValidUrl(
      c.hdUrl,
      c.oriUrl,
      c.normalUrl,
      c.href,
      c.rawUrl,
      params?.hdUrl,
      params?.oriUrl,
      params?.normalUrl
    );
    const thumb = pickFirstValidUrl(c.thumb, c.thumbUrl, params?.thumbUrl);
    const title =
      (typeof c.title === 'string' && c.title.trim()) ||
      (typeof c.fileName === 'string' && c.fileName.trim()) ||
      (typeof params?.fileName === 'string' && params.fileName.trim()) ||
      '';
    const desc = typeof c.description === 'string' ? c.description.trim() : '';
    const action = typeof c.action === 'string' ? c.action.trim() : '';

    if (
      msgType === 'chat.sticker' ||
      ((typeof c.id === 'number' || /^\d+$/.test(String(c.id || ''))) &&
        (typeof c.catId === 'number' || typeof c.cateId === 'number' || msgType.includes('sticker')))
    ) {
      const sid = Number(c.id) || c.id;
      const url =
        pickFirstValidUrl(c.stickerWebpUrl, c.stickerUrl) ||
        (sid ? `https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=${encodeURIComponent(String(sid))}&size=130` : '');
      if (url) {
        attachments.push({
          kind: 'sticker',
          url,
          preview_url: url,
          name: typeof c.text === 'string' && c.text ? c.text : 'Nhãn dán',
        });
      }
      return {
        text: typeof c.text === 'string' && c.text.trim() ? c.text.trim() : '[Nhãn dán]',
        attachments,
        stickerId: sid,
      };
    }

    if (msgType === 'chat.location.new') {
      const lat = c.lat ?? params?.lat;
      const lon = c.lon ?? params?.lon;
      const mapUrl =
        href || (Number.isFinite(Number(lat)) && Number.isFinite(Number(lon)) ? `https://maps.google.com/?q=${lat},${lon}` : '');
      if (mapUrl) {
        attachments.push({ kind: 'link', url: mapUrl, preview_url: thumb, name: title || 'Vị trí' });
      }
      return { text: title ? `[Vị trí] ${title}` : desc ? `[Vị trí] ${desc}` : '[Vị trí]', attachments };
    }

    const callInfo = extractZaloCall(msgType, c, params);
    if (callInfo) {
      return { text: callInfo.text, attachments, call: callInfo.call };
    }

    if (msgType === 'chat.recommended' || msgType === 'chat.webcontent' || msgType === 'chat.webcontent.v2' || msgType === 'chat.link') {
      if (action === 'recommender.userinfo' || action === 'recommened.user') {
        return { text: title ? `[Danh thiếp] ${title}` : '[Danh thiếp]', attachments };
      }
      if (href) {
        attachments.push({
          kind: 'link',
          url: href,
          preview_url: thumb,
          name: title || href,
        });
        return { text: title || desc || href, attachments };
      }
      if (title || desc) {
        return { text: title || desc, attachments };
      }
    }

    if (msgType === 'chat.video.msg') {
      if (href || thumb) {
        attachments.push({ kind: 'video', url: href, preview_url: thumb, name: title || 'Video' });
      }
      if (Array.isArray(c._extraAttachments)) {
        for (const extra of c._extraAttachments) {
          const item = extractAttachmentItem(extra, msgType);
          if (item) attachments.push(item);
        }
      }
      return { text: title || desc || '[Video]', attachments };
    }
    if (
      msgType === 'chat.photo' ||
      msgType === 'chat.gif' ||
      msgType === 'chat.doodle' ||
      ((href || thumb) && /\.(jpe?g|png|gif|webp)(\?|$)/i.test(href || thumb))
    ) {
      const hd = pickFirstValidUrl(params?.hd);
      const imgUrl = href || thumb || hd;
      const previewUrl = thumb || href;
      if (imgUrl) {
        attachments.push({
          kind: 'image',
          url: imgUrl,
          preview_url: previewUrl,
          ...(hd && hd !== imgUrl && hd !== previewUrl ? {hd_url:hd} : {}),
          name: title,
        });
      }
      if (Array.isArray(c._extraAttachments)) {
        for (const extra of c._extraAttachments) {
          const item = extractAttachmentItem(extra, msgType || 'chat.photo');
          if (item) attachments.push(item);
        }
      }
      const caption = desc || title || '[Hình ảnh]';
      return { text: caption, attachments };
    }

    if (msgType === 'chat.voice') {
      if (href) {
        attachments.push({
          kind: 'audio',
          url: href,
          preview_url: '',
          name: 'Tin nhắn thoại',
        });
      }
      const dur = formatDurationMs(params?.duration ?? c.duration);
      return { text: dur ? `[Tin nhắn thoại ${dur}]` : '[Tin nhắn thoại]', attachments };
    }

    if (msgType === 'share.file') {
      if (href && isLikelyWebLinkNotFile(href, title, params)) {
        attachments.push({
          kind: 'link',
          url: href,
          preview_url: thumb,
          name: title || href,
        });
        return { text: title || desc || href, attachments };
      }
      if (href) {
        attachments.push({
          kind: 'file',
          url: href,
          preview_url: thumb,
          name: title || 'Tệp đính kèm',
        });
      }
      const sizeStr = formatByteSize(params?.fileSize ?? c.fileSize);
      const label = title ? `[Tệp] ${title}${sizeStr ? ` (${sizeStr})` : ''}` : '[Tệp đính kèm]';
      return { text: label, attachments };
    }

    if (msgType === 'group.poll') {
      const q = title || desc || params?.question || '';
      return { text: q ? `[Bình chọn] ${q}` : '[Bình chọn]', attachments };
    }

    if (msgType === 'chat.todo') {
      const itemContent = params?.item?.content || title || desc || '';
      return { text: itemContent ? `[Công việc] ${itemContent}` : '[Công việc]', attachments };
    }

    if (msgType === 'chat.ecard') {
      return { text: title || desc || '[Thiệp Zalo]', attachments };
    }

    if (href) {
      attachments.push({
        kind: 'link',
        url: href,
        preview_url: thumb,
        name: title || href,
      });
      return { text: title || desc || href, attachments };
    }
  }

  return { text: '[Tin nhắn không phải văn bản]', attachments };
}

export function normalizeMessage(message) {
  const d = message?.data ?? {};
  const threadId = safeIdString(message?.threadId);
  const msgId = safeIdString(d.msgId);
  if (!threadId || !msgId || msgId === '0') throw new Error('Invalid message identity');
  const senderId = safeIdString(d.uidFrom);
  const senderName = String(d.dName || senderId || '');
  const { text, attachments, call } = extractZaloContent(d);
  let timestamp;
  if (d.ts === undefined || d.ts === null || d.ts === '') {
    timestamp = Date.now();
  } else {
    timestamp = normalizeTimestampMs(d.ts);
  }
  const normalized = {
    event: 'message',
    platform: 'zalo',
    id: msgId,
    thread_id: threadId,
    thread_type: message.type === 1 ? 1 : 0,
    sender_id: senderId,
    sender: senderName,
    text,
    own: Boolean(message.isSelf),
    timestamp,
    attachments,
  };
  if (d.msgType === 'chat.undo' && typeof message.recalled_text === 'string') {
    normalized.recalled_text = message.recalled_text;
  }
  if (call) {
    normalized.call = call;
  }
  if (d.cliMsgId !== undefined && d.cliMsgId !== null && String(d.cliMsgId) !== '') {
    normalized.cli_msg_id = safeIdString(d.cliMsgId);
  }
  if (d.quote && typeof d.quote === 'object') {
    const quoteId = safeIdString(d.quote.globalMsgId || d.quote.cliMsgId);
    const quoteText = typeof d.quote.msg === 'string' ? d.quote.msg : '';
    const quoteSender = String(d.quote.fromD || d.quote.ownerId || '');
    if (quoteId || quoteText) {
      normalized.quote = {
        id: quoteId,
        sender_id: safeIdString(d.quote.ownerId),
        sender: quoteSender,
        text: quoteText,
      };
    }
  }
  return normalized;
}

export function normalizeReactions(reaction) {
  const d = reaction?.data ?? {};
  let content = d?.content;
  if (typeof content === 'string') {
    content = tryParseJsonObject(content);
  }
  const threadId = safeIdString(reaction?.threadId || d.idTo || d.uidFrom);
  if (!threadId) return [];
  const emoji = mapZaloReactionIcon(content?.rIcon ?? '');
  const senderId = safeIdString(d.uidFrom);
  const rMsgs = Array.isArray(content?.rMsg) && content.rMsg.length ? content.rMsg : [null];
  const results = [];
  for (const rMsg of rMsgs) {
    const messageId = safeIdString(rMsg?.gMsgID || rMsg?.cMsgID || d.msgId);
    if (!messageId || messageId === '0') continue;
    results.push({
      event: 'reaction',
      platform: 'zalo',
      thread_id: threadId,
      message_id: messageId,
      sender_id: senderId,
      emoji,
    });
  }
  return results;
}

export function normalizeReaction(reaction) {
  return normalizeReactions(reaction)[0] || null;
}

export function normalizeUndo(undo) {
  const d = undo?.data ?? {};
  const content = typeof d.content === 'string' ? tryParseJsonObject(d.content) : d.content;
  const threadId = safeIdString(undo?.threadId || d.idTo || d.uidFrom);
  const targetId = safeIdString(content?.globalMsgId || d.msgId);
  if (!threadId || !targetId || targetId === '0') return null;
  const parsedTs = normalizeTimestampMs(d.ts);
  return {
    event: 'message',
    platform: 'zalo',
    id: targetId,
    thread_id: threadId,
    thread_type: undo?.isGroup ? 1 : 0,
    sender_id: safeIdString(d.uidFrom),
    sender: String(d.dName || d.uidFrom || ''),
    text: '[Tin nhắn đã được thu hồi]',
    own: Boolean(undo?.isSelf),
    timestamp: parsedTs > 0 ? parsedTs : Date.now(),
    attachments: [],
    recalled: true,
  };
}

// zca-js expects the original message data, including its server/client IDs.
export function undoForSend(command, source) {
  const data = source?.data;
  if (!source?.isSelf || !data || data.msgType === 'chat.undo' ||
      ![0,1].includes(command.thread_type) || source.type !== command.thread_type ||
      String(source.threadId) !== command.thread_id || String(data.msgId) !== command.message_id ||
      !/^[1-9]\d*$/.test(command.message_id) || !/^[1-9]\d*$/.test(String(data.cliMsgId)) ||
      (Number(data.ttl) > 0 && normalizeTimestampMs(data.ts) + Number(data.ttl) <= Date.now())) {
    throw new Error('Original Zalo message unavailable');
  }
  return { msgId: command.message_id, cliMsgId: String(data.cliMsgId) };
}

export function quoteForSend(command, source) {
  if (!command.quote) return undefined;
  const d = source?.data;
  const owner = source?.isSelf ? command.account_id : String(d?.uidFrom ?? '');
  if (!d || String(source.threadId) !== command.thread_id || source.type !== command.thread_type ||
      String(d.msgId) !== command.quote.id || !owner || owner !== command.quote.sender_id ||
      !d.msgType || d.msgType === 'chat.undo' || d.content == null || !Number(d.ts) ||
      (Number(d.ttl) > 0 && normalizeTimestampMs(d.ts) + Number(d.ttl) <= Date.now())) {
    throw new Error('Original Zalo message unavailable');
  }
  return {
    uidFrom: owner, msgId: String(d.msgId), cliMsgId: d.cliMsgId, ts: d.ts,
    msgType: d.msgType, content: d.content, propertyExt: d.propertyExt, ttl: d.ttl ?? 0,
  };
}

export function validateSendAttachment(command) {
  const reqId = command?.request_id || command?.client_id;
  if (
    typeof reqId !== 'string' ||
    !reqId ||
    typeof command?.thread_id !== 'string' ||
    !command.thread_id ||
    ![0, 1].includes(Number(command?.thread_type ?? 0)) ||
    typeof command?.file_path !== 'string' ||
    !command.file_path.trim()
  ) {
    throw new Error('Invalid send_attachment request');
  }
}

export function validateSend(command) {
  if (
    typeof command.request_id !== 'string' ||
    !command.request_id ||
    typeof command.thread_id !== 'string' ||
    !command.thread_id ||
    ![0, 1].includes(command.thread_type) ||
    typeof command.text !== 'string' ||
    !command.text.trim() ||
    [...command.text].length > 10_000
  ) {
    throw new Error('Invalid send request');
  }
}

export function validateAccount(command, account) {
  if (!account || command.account_id !== account) throw new Error('Account mismatch');
}

export async function withDeadline(action, timeoutMs) {
  let timer;
  try {
    return await Promise.race([
      Promise.resolve().then(action),
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error('Unconfirmed delivery deadline')), timeoutMs);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

// zca-js getMute returns separate direct and group lists. setMute uses seconds.
export function normalizeMuteList(data, now = Date.now()) {
  if (!Array.isArray(data?.chatEntries) || !Array.isArray(data?.groupChatEntries)) return null;
  const mutes = new Map();
  for (const [type, rows] of [data.chatEntries, data.groupChatEntries].entries()) {
    for (const row of rows) {
      const id = String(row?.id ?? '');
      if (!/^\d{1,40}$/.test(id)) continue;
      const duration = Number(row.duration);
      const start = normalizeTimestampMs(row.startTime);
      if (duration !== -1 && (!Number.isSafeInteger(duration) || duration <= 0 || !start)) continue;
      const until = duration === -1 ? -1 : start + duration * 1000;
      if (!Number.isSafeInteger(until) || (until !== -1 && until <= now)) continue;
      mutes.set(type + ':' + id, { thread_type:type, thread_id:id, mute_until:until });
    }
  }
  return mutes;
}
