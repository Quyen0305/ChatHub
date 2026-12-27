import { DatabaseSync } from 'node:sqlite';
import { readdir, lstat, open } from 'node:fs/promises';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { normalizeTimestampMs } from './normalize.mjs';

const types = {
  0: 'webchat',
  2: 'chat.doodle',
  3: 'chat.photo',
  4: 'chat.photo',
  6: 'chat.voice',
  10: 'chat.sticker',
  12: 'chat.recommended',
  15: 'chat.list.action',
  18: 'chat.location.new',
  19: 'chat.video.msg',
  22: 'share.file',
  23: 'chat.gif',
  24: 'chat.webcontent',
  31: 'chat.photo',
  33: 'chat.delete',
  36: 'chat.undo',
  53: 'chat.webcontent.v2',
};
const excluded = '20,21,25,26,29,32,34,35,45,51,52';
const id = (value) => {
  const s = String(value ?? '');
  if (!/^\d{1,40}$/.test(s)) throw new Error('Invalid archive identity');
  return s;
};
function statement(db, sql) {
  const q = db.prepare(sql);
  q.setReadBigInts(true);
  return q;
}
async function database(path, validate = true) {
  const info = await lstat(path).catch(() => null);
  if (!info?.isFile() || info.isSymbolicLink() || info.size < 100) {
    throw new Error('Invalid archive database');
  }
  const f = await open(path, 'r');
  try {
    const b = Buffer.alloc(16);
    await f.read(b, 0, 16, 0);
    if (b.toString() !== 'SQLite format 3\0') throw new Error('Invalid archive database');
  } finally {
    await f.close();
  }
  const db = new DatabaseSync(pathToFileURL(path).href + '?immutable=1', {
    readOnly: true,
    enableDoubleQuotedStringLiterals: false,
  });
  try {
    if (validate && db.prepare('PRAGMA quick_check').get()?.quick_check !== 'ok') {
      throw new Error('Corrupt archive database');
    }
    return db;
  } catch (e) {
    db.close();
    throw e;
  }
}

export async function openPhoneArchive(
  root,
  { format, rawUid, account, mapIds, parseBinNet, expectedMessages, expectedThreads, mappings }
) {
  if (![0, 1].includes(format)) throw new Error('Unsupported archive format');
  rawUid = id(rawUid);
  account = id(account);
  const descriptors = [];
  const friends = new Set([rawUid]);
  const groups = new Set();
  let messageCount = 0;
  let usableCount = 0;

  const filter = (d) =>
    `${
      format === 1
        ? `MsgStatus > 0 AND CliMsgId IS NOT NULL AND MsgType NOT IN (${excluded})`
        : 'ownerId = ? AND ownerType = ? AND cliMsgId IS NOT NULL'
    } AND CAST(${format === 1 ? 'GlbMsgId' : 'globalMsgId'} AS TEXT) != '0'${
      d.ttl
        ? ` AND (COALESCE(${format === 1 ? 'TTL' : 'ttl'},0) <= 0 OR ${
            format === 1 ? 'TimeStamp + TTL' : 'ts + ttl'
          } > ${Date.now()})`
        : ''
    }`;

  if (format === 1) {
    for (const name of await readdir(root)) {
      const match = /^(group_)?(\d{1,40})\.db$/.exec(name);
      if (name === 'manifest.json') continue;
      if (!match) throw new Error('Unexpected archive database filename');
      const d = { path: join(root, name), plain: match[2], type: match[1] ? 1 : 0 };
      const db = await database(d.path);
      try {
        statement(db, 'SELECT SenderId,GlbMsgId,CliMsgId,MsgContent,TimeStamp,MsgType,BinNet,MsgStatus FROM ChatContent LIMIT 0');
        d.ttl = db.prepare('PRAGMA table_info(ChatContent)').all().some((c) => c.name.toLowerCase() === 'ttl');
        const where = filter(d);
        messageCount += Number(statement(db, 'SELECT count(*) AS n FROM ChatContent').get().n);
        usableCount += Number(statement(db, `SELECT count(*) AS n FROM ChatContent WHERE ${where}`).get().n);
        // Filter by usable rows so excluded/system rows with NULL/-1/0 SenderId never abort import.
        for (const row of statement(db, `SELECT DISTINCT SenderId AS id FROM ChatContent WHERE ${where}`).iterate()) {
          if (row.id === null || row.id === undefined) continue;
          const sid = String(row.id);
          if (sid === '0') continue;
          friends.add(id(sid));
        }
      } finally {
        db.close();
      }
      (d.type ? groups : friends).add(d.plain);
      descriptors.push(d);
      if (descriptors.length % 8 === 0) {
        await new Promise((resolve) => setImmediate(resolve));
      }
    }
  } else {
    const path = join(root, 'backup.db');
    const db = await database(path);
    try {
      statement(db, 'SELECT ownerId,ownerType,fromId,fromName,globalMsgId,cliMsgId,msg,ts,type,attach,userId FROM chats LIMIT 0');
      const ttl = db.prepare('PRAGMA table_info(chats)').all().some((c) => c.name.toLowerCase() === 'ttl');
      messageCount = Number(statement(db, 'SELECT count(*) AS n FROM chats').get().n);
      for (const row of statement(db, 'SELECT ownerId,ownerType FROM threads').iterate()) {
        const type = Number(row.ownerType);
        const plain = id(row.ownerId);
        if (![0, 1].includes(type)) throw new Error('Invalid archive conversation');
        const d = { path, plain, type, ttl };
        const where = filter(d);
        usableCount += Number(statement(db, `SELECT count(*) AS n FROM chats WHERE ${where}`).get(BigInt(plain), type).n);
        for (const srow of statement(db, `SELECT DISTINCT fromId AS id FROM chats WHERE ${where}`).iterate(BigInt(plain), type)) {
          if (srow.id === null || srow.id === undefined) continue;
          const sid = String(srow.id);
          if (sid === '0') continue;
          friends.add(id(sid));
        }
        for (const urow of statement(db, `SELECT DISTINCT userId FROM chats WHERE ${where}`).iterate(BigInt(plain), type)) {
          if (id(urow.userId) !== rawUid) throw new Error('Archive account mismatch');
        }
        (type ? groups : friends).add(plain);
        descriptors.push(d);
      }
    } finally {
      db.close();
    }
  }

  if (!descriptors.length || !messageCount) throw new Error('Empty archive database');
  if (!usableCount) throw new Error('Archive contains no readable messages');
  if (
    !Number.isSafeInteger(messageCount) ||
    (expectedMessages > 0 && messageCount !== expectedMessages) ||
    (expectedThreads > 0 && descriptors.length !== expectedThreads)
  ) {
    throw new Error('Archive count mismatch');
  }

  const fm = new Map();
  const gm = new Map();
  for (const [ids, target, key] of [
    [friends, fm, 'fids'],
    [groups, gm, 'gids'],
  ]) {
    const list = [...ids];
    for (let n = 0; n < list.length; n += 500) {
      const batch = list.slice(n, n + 500);
      // Original IDs in this API are JSON numbers; never round a value to send it.
      if (batch.some((v) => BigInt(v) > BigInt(Number.MAX_SAFE_INTEGER))) {
        throw new Error('Unsafe original ID mapping');
      }
      const result = mappings
        ? { [key]: batch.map((v) => mappings[key]?.[v]) }
        : await mapIds(key === 'fids' ? batch.map(Number) : [], key === 'gids' ? batch.map(Number) : []);
      if (!Array.isArray(result?.[key]) || result[key].length !== batch.length) {
        throw new Error('Archive ID mapping mismatch');
      }
      result[key].forEach((v, i) => {
        if (typeof v === 'number' && !Number.isSafeInteger(v)) throw new Error('Unsafe mapped identity');
        target.set(batch[i], id(key === 'gids' ? String(v).replace(/^g/, '') : v));
      });
    }
  }
  if (fm.get(rawUid) !== account) throw new Error('Archive account mismatch');

  const lookup = new Map();
  for (const d of descriptors) {
    d.thread = (d.type ? gm : fm).get(d.plain);
    lookup.set(`${d.type}:${d.thread}`, d);
  }

  let closed = false;
  async function page(c) {
    if (closed) throw new Error('Archive closed');
    const d = lookup.get(`${c.thread_type}:${c.thread_id}`);
    if (!d) return { messages: [], has_more: false };
    const limit = Math.min(300, Math.max(1, c.limit || 100));
    const ref = /^\d{1,40}$/.test(c.reference_id || '') ? c.reference_id : null;
    if (!Number.isSafeInteger(c.before) || c.before <= 0) throw new Error('Invalid archive boundary');
    const tsCol = format === 1 ? 'TimeStamp' : 'ts';
    const midCol = format === 1 ? 'GlbMsgId' : 'globalMsgId';
    const order = c.newer ? 'ASC' : 'DESC';
    const op = c.newer ? '>' : '<';
    const same = ref
      ? `OR (${tsCol} = ? AND (length(CAST(${midCol} AS TEXT)) ${op} ? OR (length(CAST(${midCol} AS TEXT)) = ? AND CAST(${midCol} AS TEXT) ${op} ?)))`
      : '';
    const where = filter(d);
    const args = format === 1 ? [] : [BigInt(d.plain), d.type];
    args.push(c.before);
    if (ref) args.push(c.before, ref.length, ref.length, ref);
    args.push(limit + 1);

    const db = await database(d.path, false);
    let rowsAll;
    try {
      rowsAll = statement(
        db,
        `SELECT * FROM ${format === 1 ? 'ChatContent' : 'chats'} WHERE ${where} AND (${tsCol} ${
          ref ? op : c.newer ? '>' : '<='
        } ? ${same}) ORDER BY ${tsCol} ${order},length(CAST(${midCol} AS TEXT)) ${order},CAST(${midCol} AS TEXT) ${order} LIMIT ?`
      ).all(...args);
    } finally {
      db.close();
    }
    const has_more = rowsAll.length > limit;
    const rows = rowsAll.slice(0, limit);
    const blobs = format === 1 ? rows.map((r) => (r.BinNet?.length ? Buffer.from(r.BinNet).toString('base64') : null)) : [];
    let parsed = [];
    if (blobs.some(Boolean) && typeof parseBinNet === 'function') {
      parsed = await parseBinNet(blobs);
      if (closed) throw new Error('Archive closed');
    }

    const messages = rows.map((row, i) => {
      const rawSender = format === 1 ? row.SenderId : row.fromId;
      const senderKey = rawSender === null || rawSender === undefined || String(rawSender) === '0' ? rawUid : id(rawSender);
      const sender = fm.get(senderKey);
      if (!sender) throw new Error('Missing sender mapping');
      let extra = {};
      if (format === 1) {
        extra = parsed[i]?.data || {};
      } else {
        try {
          extra = JSON.parse(row.attach || '{}');
        } catch {}
      }
      const rawAttachList = (Array.isArray(extra) ? extra : Array.isArray(extra?.attachs) ? extra.attachs : []).filter(Boolean);
      const attach =
        extra?.attach ||
        rawAttachList[0] ||
        (extra && typeof extra === 'object' && (extra.action || extra.calltype !== undefined || extra.callType !== undefined ||
          extra.href || extra.hdUrl || extra.normalUrl || extra.oriUrl || extra.thumb || extra.rawUrl)
          ? extra
          : null);
      const msgType = format === 1 ? types[Number(row.MsgType)] || 'unsupported' : String(row.type);
      const rawText = String(format === 1 ? row.MsgContent || '' : row.msg || '');
      let content;
      if (msgType === 'webchat') {
        content = rawText;
      } else if (msgType === 'chat.undo' || msgType === 'chat.delete') {
        content = '[Tin nhắn đã được thu hồi]';
      } else if (attach) {
        const extras = rawAttachList.filter(item => item !== attach && JSON.stringify(item) !== JSON.stringify(attach));
        content =
          extras.length && typeof attach === 'object'
            ? { ...attach, _extraAttachments: extras }
            : attach;
      } else {
        content = rawText || '[Tin nhắn có nội dung chưa hỗ trợ]';
      }
      const ts = normalizeTimestampMs(format === 1 ? row.TimeStamp : row.ts);
      if (!Number.isSafeInteger(ts) || ts <= 0) throw new Error('Invalid archive timestamp');
      const ttl = Number((format === 1 ? row.TTL : row.ttl) || 0);
      const cliMsgId = format === 1 ? row.CliMsgId : row.cliMsgId;
      return {
        type: d.type,
        threadId: d.thread,
        isSelf: sender === account,
        data: {
          msgId: id(format === 1 ? row.GlbMsgId : row.globalMsgId),
          cliMsgId: cliMsgId !== null && cliMsgId !== undefined ? String(cliMsgId) : undefined,
          uidFrom: sender,
          dName: format === 0 ? String(row.fromName || '') : '',
          ts,
          ttl,
          msgType,
          content,
          quote: extra?.quote || undefined,
        },
      };
    });
    return { messages, has_more };
  }

  const metadata = {
    version: 1,
    format,
    rawUid,
    account,
    expectedMessages: messageCount,
    expectedThreads: descriptors.length,
    mappings: { fids: Object.fromEntries(fm), gids: Object.fromEntries(gm) },
  };
  return {
    metadata,
    messageCount,
    usableCount,
    threads: descriptors.map((d) => ({ id: d.thread, type: d.type })),
    page,
    close() {
      closed = true;
    },
  };
}
