// Zalo's listener history cursor is a message ID across all chats of one type.
// Keep requests serial per stream; never treat a page from another group as end.

function compareMsg(a, b) {
  const tsDiff = Number(a?.data?.ts || 0) - Number(b?.data?.ts || 0);
  if (tsDiff !== 0) return tsDiff;
  const aid = String(a?.data?.msgId || '');
  const bid = String(b?.data?.msgId || '');
  if (/^\d{1,40}$/.test(aid) && /^\d{1,40}$/.test(bid)) {
    const ba = BigInt(aid);
    const bb = BigInt(bid);
    return ba < bb ? -1 : ba > bb ? 1 : 0;
  }
  return aid < bid ? -1 : aid > bid ? 1 : 0;
}

function matchesBoundary(m, c) {
  const ts = Number(m?.data?.ts);
  if (!Number.isFinite(ts)) return false;
  const ref = c.reference_id;
  const idStr = String(m?.data?.msgId || '');
  if (ts === c.before && /^\d{1,40}$/.test(ref || '') && /^\d{1,40}$/.test(idStr)) {
    return c.newer ? BigInt(idStr) > BigInt(ref) : BigInt(idStr) < BigInt(ref);
  }
  return c.newer ? ts > c.before : ts <= c.before;
}

export function attachHistory(
  api,
  receive,
  emit,
  {
    timeoutMs = 20_000,
    abandonCooldownMs = 15_000,
    reconnectBackfillMs = 1_500,
    reconnectBackfillCooldownMs = 15_000,
    archive = () => undefined,
    cache = () => undefined,
    phonePending = () => false,
  } = {}
) {
  const pending = new Map();
  const opened = new Set();
  const opening = new Set();
  const abandoned = new Map();
  let forwardScan;
  let started = false;
  let startup = Promise.resolve();
  let busy = false;
  let mediaJob;
  let latestRequest = 0;
  // Zalo pages are shared by all conversations of a type. Keep a short,
  // account-local window so opening another gallery can reuse the same scan.
  const galleryPages = new Map();
  let galleryRows = 0;
  let generation = 0;
  function rememberPage(type, cursor, rows) {
    const key = type + ':' + (cursor || '');
    galleryRows -= galleryPages.get(key)?.rows.length || 0;
    galleryPages.delete(key);
    if (rows.length > 2000) return;
    galleryPages.set(key, { rows, at: Date.now() });
    galleryRows += rows.length;
    while (galleryRows > 2000 || galleryPages.size > 64) {
      const oldest = galleryPages.keys().next().value;
      galleryRows -= galleryPages.get(oldest).rows.length;
      galleryPages.delete(oldest);
    }
  }
  let closed = false;
  let disconnectedAt = 0;
  let lastBackfillAt = 0;

  function page(type, cursor, waitMs = timeoutMs) {
    return new Promise((resolve, reject) => {
      if (closed || pending.has(type)) return reject(new Error('History stream unavailable'));
      const abandonedAt = abandoned.get(type);
      if (abandonedAt !== undefined) {
        if (Date.now() - abandonedAt < abandonCooldownMs) {
          return reject(new Error('History stream unavailable'));
        }
        abandoned.delete(type);
      }
      const timer = setTimeout(() => {
        pending.delete(type);
        abandoned.set(type, Date.now());
        reject(new Error('History timeout'));
      }, Math.max(1, waitMs));
      pending.set(type, { resolve, reject, timer, cursor });
      try {
        api.listener.requestOldMessages(type, cursor);
      } catch (e) {
        clearTimeout(timer);
        pending.delete(type);
        reject(e);
      }
    });
  }

  function onMessages(messages, type) {
    if (!Array.isArray(messages) || ![0, 1].includes(type)) return;
    if (abandoned.delete(type)) {
      for (const message of messages) receive(message);
      return;
    }
    const request = pending.get(type);
    if (request) {
      clearTimeout(request.timer);
      pending.delete(type);
      rememberPage(type, request.cursor, messages);
      request.resolve(messages);
    } else {
      for (const message of messages) receive(message);
    }
  }

  function reset() {
    generation++;
    galleryPages.clear();
    galleryRows = 0;
    // Transport reconnect is still the same login. Track gap duration for bounded catch-up backfill.
    if (started && !closed && !disconnectedAt) {
      disconnectedAt = Date.now();
    }
    abandoned.clear();
    forwardScan = undefined;
    for (const p of pending.values()) {
      clearTimeout(p.timer);
      p.reject(new Error('History disconnected'));
    }
    pending.clear();
  }

  function syncRecent() {
    if (closed || busy) return Promise.resolve();
    return Promise.all(
      [0, 1].map(async (type) => {
        if (closed || pending.has(type)) return;
        try {
          const messages = await page(type, null);
          for (const message of messages) receive(message);
        } catch {
          // Best-effort catch-up on reconnect.
        }
      })
    );
  }

  function start() {
    if (closed) return;
    if (started) {
      const now = Date.now();
      if (
        disconnectedAt > 0 &&
        now - disconnectedAt >= reconnectBackfillMs &&
        now - lastBackfillAt >= reconnectBackfillCooldownMs
      ) {
        disconnectedAt = 0;
        lastBackfillAt = now;
        void syncRecent();
      } else {
        disconnectedAt = 0;
      }
      return;
    }
    started = true;
    disconnectedAt = 0;
    startup = Promise.all(
      [0, 1].map(async (type) => {
        const messages = await page(type, null);
        for (const message of messages) receive(message);
      })
    ).then(
      () => {},
      () => emit({ event: 'status', text: 'Zalo: chưa lấy được đủ lịch sử ban đầu; cuộn lên để tải tiếp.' })
    );
    try {
      api.listener.requestOldReactions(0, null);
      api.listener.requestOldReactions(1, null);
    } catch {}
  }

  api.listener.on('old_messages', onMessages);
  api.listener.on('cipher_key', start);
  api.listener.on('disconnected', reset);
  api.listener.on('closed', reset);

  async function openGroup(id) {
    if (!id || opened.has(id) || opening.has(id) || closed) return;
    opening.add(id);
    try {
      const result = await api.getGroupChatHistory(id, 100);
      if (closed) return;
      const groupMsgs = Array.isArray(result?.groupMsgs) ? result.groupMsgs : [];
      for (const message of groupMsgs) receive(message);
      opened.add(id);
    } catch {
      emit({ event: 'status', text: 'Zalo: chưa tải được lịch sử nhóm; sẽ thử tiếp khi cuộn lên.' });
    } finally {
      opening.delete(id);
    }
  }

  // A full local page can straddle missing server messages. Walk both histories
  // independently for the gallery, without advancing the chat's scroll cursor.
  async function loadMedia(c, job) {
    const active = () => !closed && job.request === latestRequest && job.generation === generation;
    const finish = (fields) => emit({
      event: 'history_page', thread_id: c.thread_id, request_id: c.request_id, ...fields,
    });
    const deliver = (m) => receive(m, { history_page: true, request_id: c.request_id });
    if (!c.cursor) {
      const query = { ...c, limit:300 };
      const cached = cache()?.page(query);
      const phone = await archive()?.page(query);
      if (!active()) return;
      const rows = [...(phone?.messages || []), ...(cached?.messages || [])]
        .filter(m => matchesBoundary(m, c)).sort((a, b) => compareMsg(b, a));
      const ids = new Set();
      let last;
      for (const row of rows) {
        const id = String(row.data.msgId);
        if (ids.size >= query.limit && !ids.has(id)) break;
        ids.add(id);
        deliver(row);
        last = row.data;
      }
      if (last) {
        const more = cached?.has_more || phone?.has_more || rows.some(m => !ids.has(String(m.data.msgId)));
        finish({ before: Number(last.ts), reference_id: String(last.msgId), has_more: true, cursor: more ? '' : 'server' });
        return;
      }
    }
    await startup;
    let cursor = c.cursor?.split(':')[1] || null;
    const deadline = Date.now() + 90000;
    for (let n = 0; n < 10 && Date.now() < deadline; n++) {
      if (!active()) return;
      const cached = galleryPages.get(c.thread_type + ':' + (cursor || ''));
      let rows;
      if (cached && Date.now() - cached.at < (cursor ? 300000 : 15000)) {
        rows = cached.rows;
      } else {
        try {
          rows = await page(c.thread_type, cursor, Math.min(timeoutMs, deadline - Date.now()));
        } catch (err) {
          if (!active()) return;
          // Keep progress across intervening pages that belong to other chats.
          if (n && cursor) {
            finish({before:c.before,cursor:'server:'+cursor,has_more:true});
            return;
          }
          throw err;
        }
      }
      if (!active()) return;
      if (!rows.length) {
        finish(phonePending()
          ? { error: 'Đang đồng bộ lịch sử điện thoại. Hãy tải tiếp khi đồng bộ xong.' }
          : { has_more: false });
        return;
      }
      // The cursor is shared across chats. Ignore system entries without a
      // usable ID and a repeated boundary, but still deliver all older rows.
      const valid = rows.filter(m => /^[1-9]\d{0,39}$/.test(String(m?.data?.msgId || '')));
      const older = cursor ? valid.filter(m => BigInt(m.data.msgId) < BigInt(cursor)) : valid;
      if (!older.length) {
        if (!valid.length) {
          galleryPages.delete(c.thread_type + ':' + (cursor || ''));
          finish({error:'Zalo chưa trả về mốc tải ảnh hợp lệ. Hãy thử lại.'});
        } else if (valid.every(m => String(m.data.msgId) === cursor)) {
          finish({has_more:false});
        } else {
          galleryPages.delete(c.thread_type + ':' + (cursor || ''));
          finish({error:'Zalo chưa trả thêm tin cũ. Hãy thử lại.'});
        }
        return;
      }
      const next = older.map(m => String(m.data.msgId)).reduce((a,b) => BigInt(a)<BigInt(b)?a:b);
      cursor = next;
      const matches = older.filter(m => String(m.threadId) === c.thread_id);
      if (matches.length) {
        for (const message of matches) deliver(message);
        break;
      }
    }
    finish({ before: c.before, cursor: 'server:' + cursor, has_more: true });
  }

  async function load(c) {
    const media = String(c.request_id).startsWith('media-');
    let local;
    const merged = [];
    const deliver = (message) =>
      local ? merged.push(message) : receive(message, { history_page: true, request_id: c.request_id });

    const finish = (fields) => {
      if (local) {
        const candidates = new Map(local.messages.map((m) => [String(m.data.msgId), m]));
        for (const m of merged) candidates.set(String(m.data.msgId), m);
        const messages = [...candidates.values()].filter((m) => matchesBoundary(m, c)).sort(compareMsg);
        if (!c.newer) messages.reverse();
        const selected = messages.slice(0, 100);
        if (fields.error && selected.length) {
          emit({ event: 'status', text: 'Zalo: đang hiển thị lịch sử điện thoại; chưa lấy được trang máy chủ.' });
          fields = { has_more: true, cursor: c.cursor || '' };
        }
        if (!fields.error) {
          for (const message of selected) receive(message, { history_page: true, request_id: c.request_id });
          let nextCursor = fields.cursor || '';
          if (messages.length > 100) {
            const selectedIds = new Set(selected.map((m) => String(m.data.msgId)));
            const includedServer = merged.filter((m) => selectedIds.has(String(m.data.msgId)));
            const droppedServer = merged.filter((m) => !selectedIds.has(String(m.data.msgId)));
            if (!droppedServer.length) {
              nextCursor = fields.cursor || c.cursor || '';
            } else if (
              !c.newer &&
              includedServer.length > 0 &&
              includedServer.every((m) => /^\d{1,40}$/.test(String(m.data.msgId))) &&
              droppedServer.every((m) => /^\d{1,40}$/.test(String(m.data.msgId)))
            ) {
              const minIncluded = includedServer
                .map((m) => String(m.data.msgId))
                .reduce((a, b) => (BigInt(a) < BigInt(b) ? a : b));
              const allDroppedOlder = droppedServer.every((m) => BigInt(String(m.data.msgId)) < BigInt(minIncluded));
              nextCursor = allDroppedOlder ? minIncluded : c.cursor || '';
            } else {
              nextCursor = c.cursor || '';
            }
          }
          fields = {
            ...fields,
            before: selected.length ? Math.min(...selected.map((m) => Number(m.data.ts))) : c.before,
            after: c.newer ? Math.max(c.before, ...selected.map((m) => Number(m.data.ts))) : 0,
            has_more: Boolean(fields.has_more || local.has_more || messages.length > 100),
            cursor: nextCursor,
          };
        }
      }
      if (!fields.error && phonePending()) fields.has_more = true;
      emit({ event: 'history_page', thread_id: c.thread_id, request_id: c.request_id, ...fields });
    };

    if (
      ![0, 1].includes(c.thread_type) ||
      !c.thread_id ||
      !c.request_id ||
      !Number.isSafeInteger(c.before) ||
      c.before <= 0 ||
      c.before > Date.now() + 86_400_000 ||
      (c.cursor && !(media ? /^server(:\d{1,40})?$/ : /^\d{1,40}$/).test(c.cursor))
    ) {
      finish({ error: 'Yêu cầu lịch sử Zalo không hợp lệ.' });
      return;
    }
    // A released gallery can still have one untagged socket response in
    // flight. Drain that response before issuing another request.
    const request = ++latestRequest;
    if (mediaJob) {
      await mediaJob.finished.catch(() => {});
      if (closed || request !== latestRequest) return;
    }
    if (busy) {
      finish({ error: 'Zalo đang tải lịch sử. Chờ một chút để tải tiếp.' });
      return;
    }
    busy = true;
    try {
      if (media) {
        const job = { generation, request };
        mediaJob = job;
        job.finished = loadMedia(c, job);
        try {
          await job.finished;
        } finally {
          if (mediaJob === job) mediaJob = undefined;
        }
        return;
      }
      let cached;
      let phone;
      try {
        cached = cache()?.page(c);
      } catch {
        emit({ event: 'status', text: 'Zalo: chưa đọc được bộ lưu bổ sung; đang dùng lịch sử điện thoại và máy chủ.' });
      }
      local = cached;
      try {
        phone = await archive()?.page(c);
      } catch {
        emit({ event: 'status', text: 'Zalo: chưa đọc được bản sao điện thoại; đang dùng tin đã lưu và lịch sử máy chủ.' });
      }
      if (cached || phone) {
        const rows = new Map([...(phone?.messages || []), ...(cached?.messages || [])].map((m) => [String(m.data.msgId), m]));
        const messages = [...rows.values()].filter((m) => matchesBoundary(m, c)).sort(compareMsg);
        if (!c.newer) messages.reverse();
        local = {
          messages: messages.slice(0, 100),
          has_more: Boolean(cached?.has_more || phone?.has_more || messages.length > 100),
        };
      }

      // Local-first fast path: if cache/phone already fills a full 100-message page,
      // serve immediately without blocking on up to 100 server WebSocket round-trips.
      if (local && local.messages.length >= 100) {
        finish({
          before: Math.min(...local.messages.map((m) => Number(m.data.ts))),
          after: c.newer ? Math.max(c.before, ...local.messages.map((m) => Number(m.data.ts))) : 0,
          has_more: true,
          cursor: c.cursor || '',
        });
        return;
      }

      await startup;
      const resume = c.newer && forwardScan?.thread === c.thread_id && forwardScan?.before === c.before;
      let cursor = resume ? forwardScan.cursor : c.newer ? null : c.cursor || null;
      let collectedMap = new Map((resume ? forwardScan.messages : []).map((m) => [String(m.data.msgId), m]));
      let forwardTruncated = resume ? Boolean(forwardScan.truncated) : false;
      const deadline = Date.now() + 90_000;

      for (let n = 0; n < 100 && Date.now() < deadline; n++) {
        const messages = await page(c.thread_type, cursor, Math.min(timeoutMs, deadline - Date.now()));
        if (!messages.length) {
          const collected = [...collectedMap.values()].sort(compareMsg).slice(0, 100);
          for (const message of collected) deliver(message);
          finish({
            before: collected.length ? Math.min(...collected.map((m) => Number(m.data.ts))) : c.before,
            has_more: c.newer ? forwardTruncated : false,
            cursor: cursor || '',
            after: c.newer ? Math.max(c.before, ...collected.map((m) => Number(m.data.ts))) : 0,
          });
          if (c.newer) forwardScan = undefined;
          return;
        }
        const ids = messages.map((m) => String(m?.data?.msgId || ''));
        if (ids.some((id) => !/^\d{1,40}$/.test(id))) throw new Error('Invalid history cursor');
        const next = ids.reduce((a, b) => (BigInt(a) < BigInt(b) ? a : b));
        if (cursor && BigInt(next) >= BigInt(cursor)) throw new Error('History cursor stalled');

        const matchingSet = new Set();
        const matching = [];
        for (const m of messages) {
          if (String(m.threadId) === c.thread_id && matchesBoundary(m, c)) {
            matchingSet.add(m);
            matching.push(m);
          }
        }
        for (const message of messages) {
          if (!matchingSet.has(message)) receive(message);
        }

        if (c.newer) {
          for (const m of matching) collectedMap.set(String(m.data.msgId), m);
          const sorted = [...collectedMap.values()].sort(compareMsg);
          if (sorted.length > 100) {
            forwardTruncated = true;
            collectedMap = new Map(sorted.slice(0, 100).map((m) => [String(m.data.msgId), m]));
          }
          const minTs = Math.min(...messages.map((m) => Number(m.data?.ts) || Infinity));
          const hasRef = /^\d{1,40}$/.test(c.reference_id || '');
          const reachedBoundary =
            minTs < c.before || (minTs === c.before && (!hasRef || BigInt(next) <= BigInt(c.reference_id)));
          if (reachedBoundary) {
            const collected = [...collectedMap.values()].sort(compareMsg);
            for (const message of collected) deliver(message);
            finish({
              after: Math.max(c.before, ...collected.map((m) => Number(m.data.ts))),
              has_more: forwardTruncated,
            });
            forwardScan = undefined;
            return;
          }
        } else if (matching.length) {
          matching.sort((a, b) => compareMsg(b, a));
          const selected = matching.slice(0, 100);
          for (const message of selected) deliver(message);
          const nextCursor =
            matching.length > 100
              ? selected.map((m) => String(m.data.msgId)).reduce((a, b) => (BigInt(a) < BigInt(b) ? a : b))
              : next;
          finish({
            before: Math.min(...selected.map((m) => Number(m.data.ts))),
            has_more: true,
            cursor: nextCursor,
          });
          return;
        }
        cursor = next;
        if (c.newer) {
          forwardScan = {
            thread: c.thread_id,
            before: c.before,
            cursor,
            messages: [...collectedMap.values()],
            truncated: forwardTruncated,
          };
        }
      }
      if (c.newer) {
        finish({ error: 'Zalo đang tìm phần tin tiếp theo trong lịch sử. Cuộn tiếp để tìm thêm.' });
      } else {
        finish({ before: c.before, cursor: cursor || '', has_more: true });
      }
    } catch (err) {
      if (media && request !== latestRequest) return;
      const timeout = err?.message === 'History timeout' || err?.message === 'History stream unavailable';
      finish({ error: media && timeout
        ? 'Zalo phản hồi chậm. Ảnh đã tải vẫn xem được. Hãy thử tiếp sau ít giây.'
        : 'Chưa lấy được trang lịch sử Zalo tiếp theo. Các tin đang xem được giữ nguyên.' });
    } finally {
      busy = false;
    }
  }

  return {
    load,
    openGroup,
    syncRecent,
    ready: () => startup,
    close() {
      closed = true;
      reset();
      api.listener.off('old_messages', onMessages);
      api.listener.off('cipher_key', start);
      api.listener.off('disconnected', reset);
      api.listener.off('closed', reset);
    },
  };
}
