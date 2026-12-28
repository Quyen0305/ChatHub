import { DatabaseSync } from 'node:sqlite';
import { join } from 'node:path';
import { extractZaloContent, normalizeTimestampMs } from './normalize.mjs';

const CLOCK_SKEW_MS = 86_400_000;

// Separate from the verified phone archive: append live/server messages without rewriting it.
export function openMessageStore(root, account, { maxPerThread = 5_000, maxTotal = 200_000 } = {}) {
  if (!/^\d{1,40}$/.test(account)) throw new Error('Invalid account');
  const db = new DatabaseSync(join(root, `zalo-messages-${account}.db`), { enableDoubleQuotedStringLiterals: false });
  try {
    db.exec(`PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=5000; PRAGMA temp_store=MEMORY;
      CREATE TABLE IF NOT EXISTS messages(thread TEXT NOT NULL,type INTEGER NOT NULL,id TEXT NOT NULL,ts INTEGER NOT NULL,body TEXT NOT NULL,expires INTEGER NOT NULL,PRIMARY KEY(thread,type,id));
      CREATE INDEX IF NOT EXISTS message_time ON messages(thread,type,ts);
      CREATE TABLE IF NOT EXISTS metadata(kind TEXT NOT NULL,id TEXT NOT NULL,body TEXT NOT NULL,PRIMARY KEY(kind,id));`);
  } catch (error) {
    db.close();
    throw error;
  }

  db.prepare('DELETE FROM messages WHERE expires>0 AND expires<=?').run(Date.now());
  const insert = db.prepare(
    `INSERT INTO messages VALUES(?,?,?,?,?,?) ON CONFLICT(thread,type,id) DO UPDATE SET ts=excluded.ts,body=excluded.body,expires=excluded.expires
     WHERE ? AND json_extract(messages.body, '$.data.msgType') IS NOT 'chat.undo'`
  );
  const metadata = db.prepare('INSERT INTO metadata VALUES(?,?,?) ON CONFLICT(kind,id) DO UPDATE SET body=excluded.body');
  const getOne = db.prepare('SELECT ts,body,expires FROM messages WHERE thread=? AND type=? AND id=?');
  const getUndo = db.prepare(`SELECT body,expires FROM messages WHERE thread=? AND type=? AND id=?
    AND json_extract(body, '$.data.msgType')='chat.undo'`);
  const fillUndo = db.prepare('UPDATE messages SET ts=?, body=?, expires=? WHERE thread=? AND type=? AND id=?');
  const identity = (value) => /^\d{1,40}$/.test(String(value || ''));
  const senderIdentity = (value) => {
    if (value === undefined || value === null || value === '') return true;
    return /^-?\d{1,40}$/.test(String(value));
  };

  function transaction(fn) {
    db.exec('BEGIN IMMEDIATE');
    try {
      const result = fn();
      db.exec('COMMIT');
      return result;
    } catch (err) {
      try {
        db.exec('ROLLBACK');
      } catch {}
      throw err;
    }
  }

  function prune() {
    if (Number.isSafeInteger(maxPerThread) && maxPerThread > 0 &&
        db.prepare('SELECT 1 FROM messages GROUP BY thread,type HAVING count(*) > ? LIMIT 1').get(maxPerThread)) {
      db.prepare(
        `DELETE FROM messages WHERE rowid IN (
          SELECT rowid FROM (
            SELECT rowid, ROW_NUMBER() OVER (PARTITION BY thread, type ORDER BY ts DESC, length(id) DESC, id DESC) AS rn
            FROM messages
          ) WHERE rn > ?
        )`
      ).run(maxPerThread);
    }
    if (Number.isSafeInteger(maxTotal) && maxTotal > 0 &&
        db.prepare('SELECT count(*) AS n FROM messages').get().n > maxTotal) {
      db.prepare(
        `DELETE FROM messages WHERE rowid IN (
          SELECT rowid FROM messages ORDER BY ts DESC, length(id) DESC, id DESC LIMIT -1 OFFSET ?
        )`
      ).run(maxTotal);
    }
  }

  try {
    prune();
  } catch {
    // Non-fatal best-effort retention pruning on startup.
  }

  function serializeMessage(message) {
    const d = message?.data;
    const ts = normalizeTimestampMs(d?.ts);
    const threadId = String(message?.threadId ?? '');
    const msgId = String(d?.msgId ?? '');
    const uidFrom = d?.uidFrom === undefined || d?.uidFrom === null ? '' : String(d.uidFrom);
    if (
      !identity(threadId) ||
      ![0, 1].includes(message?.type) ||
      !identity(msgId) ||
      msgId === '0' ||
      !senderIdentity(uidFrom) ||
      !Number.isSafeInteger(ts) ||
      ts <= 0
    ) {
      return null;
    }
    const ttl = Number(d.ttl) || 0;
    const expires = ttl > 0 ? ts + ttl : 0;
    if (!Number.isSafeInteger(expires)) return null;
    const dataPayload = {
      msgId,
      uidFrom,
      ts,
      ttl,
      content: d.content,
      msgType: d.msgType,
      dName: d.dName,
    };
    if (d.cliMsgId !== undefined && d.cliMsgId !== null) dataPayload.cliMsgId = String(d.cliMsgId);
    if (d.idTo !== undefined && d.idTo !== null) dataPayload.idTo = String(d.idTo);
    if (d.quote !== undefined) dataPayload.quote = d.quote;
    if (d.mentions !== undefined) dataPayload.mentions = d.mentions;
    if (d.propertyExt !== undefined) dataPayload.propertyExt = d.propertyExt;
    if (d.st !== undefined) dataPayload.st = d.st;
    if (d.at !== undefined) dataPayload.at = d.at;
    if (d.cmd !== undefined) dataPayload.cmd = d.cmd;
    const body = JSON.stringify({
      type: message.type,
      threadId,
      isSelf: Boolean(message.isSelf),
      data: dataPayload,
    });
    if (Buffer.byteLength(body) > 1024 * 1024) return null;
    return { threadId, type: message.type, msgId, ts, body, expires };
  }

  function recalledCopy(message) {
    const row = getUndo.get(String(message.threadId), message.type, String(message.data.msgId));
    if (!row) return;
    const copy = JSON.parse(row.body);
    if (row.expires && row.expires <= Date.now()) delete copy.recalled_text;
    return copy;
  }

  function put(message, replace = true) {
    const record = serializeMessage(message);
    if (!record) return false;
    if (message.data.msgType === 'chat.undo' && markRecalled(record.threadId, record.type, record.msgId)) return false;
    const result = insert.run(record.threadId, record.type, record.msgId, record.ts, record.body, record.expires, replace ? 1 : 0);
    if (result.changes > 0) return true;
    const earlierUndo = recalledCopy(message);
    if (earlierUndo) {
      const { text, call } = extractZaloContent(message.data);
      if (!earlierUndo.recalled_text && !message.isSelf && !call && text &&
          (!record.expires || record.expires > Date.now())) {
        const copy = JSON.parse(record.body);
        copy.recalled_text = text;
        copy.data = { ...copy.data, msgType: 'chat.undo', content: '[Tin nhắn đã được thu hồi]' };
        fillUndo.run(record.ts, JSON.stringify(copy), record.expires, record.threadId, record.type, record.msgId);
      }
      return false;
    }
    return !replace;
  }

  function putMany(messages, replace = true) {
    if (!Array.isArray(messages) || !messages.length) return 0;
    return transaction(() => {
      let count = 0;
      for (const message of messages) {
        if (put(message, replace)) count++;
      }
      return count;
    });
  }

  function putEvent(event) {
    if (!['contact', 'thread'].includes(event.event)) return false;
    const id = event.event === 'contact' ? event.id : event.thread_id;
    if (!identity(id)) return false;
    const kind = event.event === 'thread' ? `thread:${event.thread_type}` : 'contact';
    metadata.run(kind, String(id), JSON.stringify(event));
    return true;
  }

  function putEvents(events) {
    if (!Array.isArray(events) || !events.length) return 0;
    return transaction(() => {
      let count = 0;
      for (const event of events) {
        if (putEvent(event)) count++;
      }
      return count;
    });
  }

  function markRecalled(threadId, type, msgId) {
    if (!identity(threadId) || ![0, 1].includes(type) || !identity(msgId)) return false;
    const row = getOne.get(String(threadId), type, String(msgId));
    if (!row) return false;
    const parsed = JSON.parse(row.body);
    if (parsed.data.msgType === 'chat.undo') return true;
    const { text, call } = extractZaloContent(parsed.data);
    if (!call && text && !parsed.isSelf && (!row.expires || row.expires > Date.now())) parsed.recalled_text = text;
    parsed.data = { ...parsed.data, msgType: 'chat.undo', content: '[Tin nhắn đã được thu hồi]' };
    insert.run(String(threadId), type, String(msgId), row.ts, JSON.stringify(parsed), row.expires, 1);
    return true;
  }

  function page(c) {
    if (!identity(c.thread_id) || ![0, 1].includes(c.thread_type) || !Number.isSafeInteger(c.before) || c.before <= 0) {
      throw new Error('Invalid message boundary');
    }
    const limit = Math.min(300, Math.max(1, c.limit || 100));
    const newer = Boolean(c.newer);
    const order = newer ? 'ASC' : 'DESC';
    const op = newer ? '>' : '<';
    const ref = identity(c.reference_id) ? String(c.reference_id) : null;
    const tied = ref ? `OR (ts=? AND (length(id) ${op} ? OR (length(id)=? AND id ${op} ?)))` : '';
    const args = [c.thread_id, c.thread_type, Date.now(), c.before];
    if (ref) args.push(c.before, ref.length, ref.length, ref);
    args.push(limit + 1);
    const rows = db
      .prepare(
        `SELECT body FROM messages WHERE thread=? AND type=? AND (expires=0 OR expires>?) AND (ts ${
          ref ? op : newer ? '>' : '<='
        } ? ${tied}) ORDER BY ts ${order},length(id) ${order},id ${order} LIMIT ?`
      )
      .all(...args);
    return { messages: rows.slice(0, limit).map((row) => JSON.parse(row.body)), has_more: rows.length > limit };
  }

  function latest() {
    const now = Date.now();
    const rows = db
      .prepare(
        `SELECT m.body FROM (SELECT DISTINCT thread,type FROM messages) AS t
          JOIN messages AS m ON m.rowid=(
            SELECT rowid FROM messages WHERE thread=t.thread AND type=t.type
              AND (expires=0 OR expires>?) AND ts<=?
            ORDER BY ts DESC,length(id) DESC,id DESC LIMIT 1
          ) ORDER BY m.ts DESC`
      )
      .all(now, now + CLOCK_SKEW_MS);
    return rows.map((row) => JSON.parse(row.body));
  }

  function* startup() {
    let remaining = 2 << 20;
    let rank = 0;
    for (const last of latest()) {
      yield last;
      if (++rank > 8 || remaining <= 0) continue;
      const recent = page({ thread_id: last.threadId, thread_type: last.type,
        before: last.data.ts, reference_id: last.data.msgId, limit: rank === 1 ? 49 : 15 });
      for (const message of recent.messages) {
        remaining -= Buffer.byteLength(JSON.stringify(message));
        if (remaining < 0) break;
        yield message;
      }
    }
  }

  return {
    startup,
    recalledCopy,
    getMessage(threadId, type, msgId) {
      const row = getOne.get(threadId, type, msgId);
      return row && (!row.expires || row.expires > Date.now()) ? JSON.parse(row.body) : undefined;
    },
    put,
    putMany,
    putEvent,
    putEvents,
    markRecalled,
    transaction,
    prune,
    events: () => db.prepare('SELECT body FROM metadata').all().map((row) => JSON.parse(row.body)),
    latest,
    page,
    close() {
      db.close();
    },
  };
}
