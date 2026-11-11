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

export function mapZaloReactionIcon(icon) {
  if (typeof icon !== 'string') return '';
  const trimmed = icon.trim();
  if (!trimmed) return '';
  return ZALO_REACTION_MAP[trimmed] || trimmed;
}

export function normalizeTyping(typing, ownId) {
  const thread_id = String(typing?.threadId || '');
  const sender_id = String(typing?.data?.uid || '');
  if (!thread_id || !sender_id || sender_id === ownId || typing.isSelf) return null;
  return {event:'typing',thread_id,sender_id,active:true};
}

export function normalizeReceipts(receipts, status, ownId) {
  if (!Array.isArray(receipts) || !['read','delivered'].includes(status)) return [];
  return receipts.flatMap(receipt => {
    const d = receipt?.data;
    const thread_id = String(receipt?.threadId || '');
    // Same server msgId used by live messages and phone history; realMsgId is E2EE metadata.
    const id = String(d?.msgId || '');
    if (!thread_id || !id) return [];
    const recipients = receipt.type === 1
      ? d[status === 'read' ? 'seenUids' : 'deliveredUids']
      : [status === 'read' ? d.idTo || thread_id : d.deliveredUids?.[0]];
    const sender_id = Array.isArray(recipients) && recipients.map(String).find(uid => uid && uid !== ownId);
    if (!sender_id) return [];
    return [{event:'receipt',thread_id,sender_id,status,message_ids:[id]}];
  });
}

export function normalizeOnlineFriends(snapshot, ownId) {
  if (!Array.isArray(snapshot?.onlines)) return null;
  // status contains custom text. Membership in onlines is online evidence.
  return [...new Set(snapshot.onlines.map(friend => String(friend?.userId || '')).filter(id => id && id !== ownId))];
}

export function extractZaloContent(d) {
  const msgType = String(d?.msgType || '');
  const c = d?.content;
  const attachments = [];

  if (typeof c === 'string') {
    const trimmed = c.trim();
    if (msgType === 'chat.photo' || msgType === 'chat.gif') {
      if (/^https?:\/\//i.test(trimmed)) {
        attachments.push({ kind: 'image', url: trimmed, preview_url: trimmed, name: '' });
        return { text: '[Hình ảnh]', attachments };
      }
    }
    return { text: c, attachments };
  }

  if (c && typeof c === 'object') {
    const href = typeof c.href === 'string' ? c.href.trim() : (typeof c.normalUrl === 'string' ? c.normalUrl.trim() : (typeof c.hdUrl === 'string' ? c.hdUrl.trim() : ''));
    const thumb = typeof c.thumb === 'string' ? c.thumb.trim() : (typeof c.thumbUrl === 'string' ? c.thumbUrl.trim() : '');
    const title = typeof c.title === 'string' ? c.title.trim() : '';
    const desc = typeof c.description === 'string' ? c.description.trim() : '';

    if (msgType === 'chat.sticker' || (typeof c.id === 'number' && (typeof c.catId === 'number' || typeof c.cateId === 'number' || msgType.includes('sticker')))) {
      const sid = c.id;
      const url = typeof c.stickerWebpUrl === 'string' && c.stickerWebpUrl
        ? c.stickerWebpUrl
        : typeof c.stickerUrl === 'string' && c.stickerUrl
          ? c.stickerUrl
          : sid
            ? `https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=${encodeURIComponent(String(sid))}&size=130`
            : '';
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

    if (msgType === 'chat.photo' || msgType === 'chat.gif' || ((href || thumb) && /\.(jpe?g|png|gif|webp)(\?|$)/i.test(href || thumb))) {
      const imgUrl = href || thumb;
      const previewUrl = thumb || href;
      if (imgUrl) {
        attachments.push({
          kind: 'image',
          url: imgUrl,
          preview_url: previewUrl,
          name: title,
        });
      }
      const caption = desc || title || '[Hình ảnh]';
      return { text: caption, attachments };
    }

    if (msgType === 'chat.video.msg') {
      if (href || thumb) {
        attachments.push({
          kind: 'video',
          url: href || thumb,
          preview_url: thumb || href,
          name: title || 'Video',
        });
      }
      return { text: title || desc || '[Video]', attachments };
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
      return { text: '[Tin nhắn thoại]', attachments };
    }

    if (msgType === 'share.file') {
      if (href) {
        attachments.push({
          kind: 'file',
          url: href,
          preview_url: thumb,
          name: title || 'Tệp đính kèm',
        });
      }
      return { text: title ? `[Tệp] ${title}` : '[Tệp đính kèm]', attachments };
    }

    if (href) {
      attachments.push({
        kind: thumb ? 'image' : 'link',
        url: href,
        preview_url: thumb || href,
        name: title || href,
      });
      return { text: title || desc || href, attachments };
    }
  }

  return { text: '[Tin nhắn không phải văn bản]', attachments };
}

export function normalizeMessage(message) {
  const d = message?.data ?? {};
  if (!message?.threadId || !d.msgId) throw new Error('Invalid message identity');
  const senderId = String(d.uidFrom || '');
  const senderName = String(d.dName || d.uidFrom || '');
  const { text, attachments } = extractZaloContent(d);
  return {
    event: 'message',
    platform: 'zalo',
    id: String(d.msgId),
    thread_id: String(message.threadId),
    thread_type: message.type === 1 ? 1 : 0,
    sender_id: senderId,
    sender: senderName,
    text,
    own: Boolean(message.isSelf),
    timestamp: Number(d.ts) || Date.now(),
    attachments,
  };
}

export function normalizeReaction(reaction) {
  const d = reaction?.data ?? {};
  const rMsg = Array.isArray(d?.content?.rMsg) ? d.content.rMsg[0] : null;
  const messageId = String(rMsg?.gMsgID || rMsg?.cMsgID || d.msgId || '');
  const threadId = String(reaction?.threadId || d.idTo || d.uidFrom || '');
  if (!threadId || !messageId) return null;
  const emoji = mapZaloReactionIcon(d?.content?.rIcon ?? '');
  return {
    event: 'reaction',
    platform: 'zalo',
    thread_id: threadId,
    message_id: messageId,
    sender_id: String(d.uidFrom || ''),
    emoji,
  };
}

export function validateSend(command) {
  if (typeof command.request_id !== 'string' || !command.request_id
      || typeof command.thread_id !== 'string' || !command.thread_id
      || ![0, 1].includes(command.thread_type)
      || typeof command.text !== 'string' || !command.text.trim()
      || [...command.text].length > 10_000) throw new Error('Invalid send request');
}

export function validateAccount(command, account) {
  if (!account || command.account_id !== account) throw new Error('Account mismatch');
}
export async function withDeadline(action, timeoutMs) {
  let timer;
  try {
    return await Promise.race([Promise.resolve().then(action), new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error('Unconfirmed delivery deadline')), timeoutMs);
    })]);
  } finally { clearTimeout(timer); }
}
