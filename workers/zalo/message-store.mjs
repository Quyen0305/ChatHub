import {DatabaseSync} from 'node:sqlite';
import {join} from 'node:path';

// Separate from the verified phone archive: append live/server messages without rewriting it.
export function openMessageStore(root, account) {
  if (!/^\d{1,40}$/.test(account)) throw new Error('Invalid account');
  const db = new DatabaseSync(join(root,`zalo-messages-${account}.db`),{enableDoubleQuotedStringLiterals:false});
  try {
    db.exec(`PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
      CREATE TABLE IF NOT EXISTS messages(thread TEXT NOT NULL,type INTEGER NOT NULL,id TEXT NOT NULL,ts INTEGER NOT NULL,body TEXT NOT NULL,expires INTEGER NOT NULL,PRIMARY KEY(thread,type,id));
      CREATE INDEX IF NOT EXISTS message_time ON messages(thread,type,ts);
      CREATE TABLE IF NOT EXISTS metadata(kind TEXT NOT NULL,id TEXT NOT NULL,body TEXT NOT NULL,PRIMARY KEY(kind,id));`);
  } catch (error) {db.close();throw error;}
  db.prepare('DELETE FROM messages WHERE expires>0 AND expires<=?').run(Date.now());
  const insert = db.prepare('INSERT INTO messages VALUES(?,?,?,?,?,?) ON CONFLICT(thread,type,id) DO UPDATE SET ts=excluded.ts,body=excluded.body,expires=excluded.expires WHERE ?');
  const metadata = db.prepare('INSERT INTO metadata VALUES(?,?,?) ON CONFLICT(kind,id) DO UPDATE SET body=excluded.body');
  const identity = value => /^\d{1,40}$/.test(String(value || ''));
  function page(c) {
    if (!identity(c.thread_id) || ![0,1].includes(c.thread_type) || !Number.isSafeInteger(c.before) || c.before<=0) throw new Error('Invalid message boundary');
    const limit=Math.min(300,Math.max(1,c.limit||100)), newer=Boolean(c.newer), order=newer?'ASC':'DESC',op=newer?'>':'<';
    const ref=identity(c.reference_id)?String(c.reference_id):null;
    const tied=ref?`OR (ts=? AND (length(id) ${op} ? OR (length(id)=? AND id ${op} ?)))`:'';
    const args=[c.thread_id,c.thread_type,Date.now(),c.before];if(ref)args.push(c.before,ref.length,ref.length,ref);args.push(limit+1);
    const rows=db.prepare(`SELECT body FROM messages WHERE thread=? AND type=? AND (expires=0 OR expires>?) AND (ts ${ref?op:newer?'>':'<='} ? ${tied}) ORDER BY ts ${order},length(id) ${order},id ${order} LIMIT ?`).all(...args);
    return {messages:rows.slice(0,limit).map(row=>JSON.parse(row.body)),has_more:rows.length>limit};
  }
  return {
    put(message, replace=true) {
      const d=message?.data,ts=Number(d?.ts);
      if (!identity(message?.threadId)||![0,1].includes(message?.type)||!identity(d?.msgId)||!identity(d?.uidFrom)||!Number.isSafeInteger(ts)||ts<=0) throw new Error('Invalid message');
      const ttl=Number(d.ttl)||0,expires=ttl>0?ts+ttl:0;
      if(!Number.isSafeInteger(expires))throw new Error('Invalid message expiry');
      const body=JSON.stringify({type:message.type,threadId:String(message.threadId),isSelf:Boolean(message.isSelf),data:{msgId:String(d.msgId),uidFrom:String(d.uidFrom),ts,ttl,content:d.content,msgType:d.msgType,dName:d.dName}});
      if(Buffer.byteLength(body)>1024*1024)throw new Error('Message size limit');
      insert.run(String(message.threadId),message.type,String(d.msgId),ts,body,expires,replace?1:0);
    },
    putEvent(event) {
      if(!['contact','thread'].includes(event.event))return;
      const id=event.event==='contact'?event.id:event.thread_id;
      if(!identity(id))return;
      const kind=event.event==='thread'?`thread:${event.thread_type}`:'contact';
      metadata.run(kind,String(id),JSON.stringify(event));
    },
    events:()=>db.prepare('SELECT body FROM metadata').all().map(row=>JSON.parse(row.body)),
    latest:()=>db.prepare('SELECT thread,type FROM messages GROUP BY thread,type').all().flatMap(row=>page({thread_id:row.thread,thread_type:row.type,before:Date.now()+86400_000,limit:1}).messages),
    page,
    close(){db.close();},
  };
}
