// Read Zalo PC's download index only. Neither filenames nor remote URLs are
// accepted from the browser. Each login gets new random loopback URLs.
import { createServer } from 'node:http';
import { randomUUID } from 'node:crypto';
import { open, realpath, stat } from 'node:fs/promises';
import { join, resolve, sep } from 'node:path';
import { spawn } from 'node:child_process';

const MAX_IMAGE = 24 * 1024 * 1024;
const numeric = value => typeof value === 'string' && /^\d{1,40}$/.test(value);

async function readUnder(root, relative, limit) {
  const path = await realpath(join(root, relative));
  if (!path.startsWith(root + sep)) throw new Error('Outside media directory');
  const file = await open(path, 'r');
  try {
    const info = await file.stat();
    if (!info.isFile() || !info.size || info.size > limit) throw new Error('Invalid image size');
    const bytes = Buffer.alloc(info.size);
    let offset = 0;
    while (offset < bytes.length) {
      const {bytesRead} = await file.read(bytes, offset, bytes.length - offset);
      if (!bytesRead) throw new Error('Short image read');
      offset += bytesRead;
    }
    return bytes;
  } finally {
    await file.close();
  }
}

async function photoIndex(root) {
  const index = new Map();
  for (const folder of ['picture', 'resource']) {
    try {
      const bytes = await readUnder(root, join(folder,'.rescache'), 16 << 20);
      const records = JSON.parse(bytes.toString('utf8')).data;
      for (const file of Object.keys(records)) {
        // Observed on Zalo PC: picture uses global message IDs. resource
        // uses the client ID, sender and recipient within the chat directory.
        const hit = folder === 'picture'
          ? /^(\d{1,40}(?:_group)?)\\z(\d{1,40})_[a-f0-9]{32}\.(?:jxl|jpg|png)$/i.exec(file)
          : /^(g?\d{1,40})\\(?:picture|Cache)\\(\d{1,40}_\d{1,40}_g?\d{1,40})_(?:([tnho])|[a-f0-9]{32}\.(?:jxl|jpg|png))$/i.exec(file);
        if (!hit) continue;
        const key = hit[1] + ':' + hit[2];
        const row = index.get(key) || {};
        row[hit[3] || 'full'] = join(folder, ...file.split('\\'));
        index.set(key, row);
      }
    } catch { /* PC cache can be absent or currently being rewritten. */ }
  }
  return index;
}

function localSources(index, account, m) {
  const {thread_id:id, sender_id:from, cli_msg_id:cli} = m;
  if (!numeric(id) || !numeric(m.id) || !numeric(from)) return {};
  const group = m.thread_type === 1;
  if (!group && from !== account && from !== id) return {};
  const saved = index.get(id + (group ? '_group:' : ':') + m.id);
  const dir = group ? 'g' + id : id;
  const to = group ? dir : from === account ? id : account;
  const resource = numeric(cli) && cli !== '0' && index.get(dir + ':' + [cli, from, to].join('_'));
  return { ...resource, ...saved };
}

function mime(bytes) {
  if (bytes[0] === 255 && bytes[1] === 216 && bytes[2] === 255) return 'image/jpeg';
  if (bytes.readUInt32BE(0) === 0x89504e47) return 'image/png';
  if (bytes.toString('ascii',0,3) === 'GIF') return 'image/gif';
  if (bytes.toString('ascii',0,4) === 'RIFF' && bytes.toString('ascii',8,12) === 'WEBP') return 'image/webp';
  if (bytes.readUInt16BE(0) === 0xff0a || bytes.toString('ascii',4,8) === 'JXL ') return 'image/jxl';
  throw new Error('Unsupported image');
}

async function jpegXL(bytes, preview, signal, ffmpeg) {
  return new Promise((resolve, reject) => {
    const args = ['-hide_banner','-loglevel','error','-threads','1','-max_pixels','48000000',
      '-f','jpegxl_pipe','-i','pipe:0','-frames:v','1'];
    if (preview) args.push('-vf','scale=360:360:force_original_aspect_ratio=decrease');
    args.push('-threads','1','-q:v',preview?'4':'2','-f','image2pipe','-vcodec','mjpeg','pipe:1');
    const child = spawn(ffmpeg,args,{windowsHide:true,stdio:['pipe','pipe','ignore'],
      signal:AbortSignal.any([signal,AbortSignal.timeout(12000)])});
    const chunks=[];
    let size=0;
    child.once('error',reject);
    child.stdin.on('error',()=>{});
    child.stdout.on('data',chunk=>{
      size+=chunk.length;
      if(size>MAX_IMAGE) child.kill();
      else chunks.push(chunk);
    });
    child.on('close',code=>{
      if (code || !size || size>MAX_IMAGE) return reject(new Error('JPEG XL decode failed'));
      resolve(Buffer.concat(chunks));
    });
    child.stdin.end(bytes);
  });
}

function cdn(value) {
  try {
    const u=new URL(value);
    if (u.protocol==='https:' && !u.username && !u.password && !u.port &&
        /^[a-z0-9-]+(?:\.[a-z0-9-]+)*\.za?dn\.vn$/i.test(u.hostname)) return u.href;
  } catch {}
}

async function download(url, signal) {
  const deadline=AbortSignal.any([signal,AbortSignal.timeout(9000)]);
  for (let i=0; i<4; i++) {
    const target=cdn(url);
    if (!target) break;
    const res=await fetch(target,{signal:deadline,redirect:'manual',headers:{referer:'https://chat.zalo.me/',accept:'image/*'}});
    if ([301,302,303,307,308].includes(res.status) && res.headers.has('location')) {
      await res.body?.cancel();
      url=new URL(res.headers.get('location'),target).href;
      continue;
    }
    if(res.status!==200 || Number(res.headers.get('content-length'))>MAX_IMAGE) {
      await res.body?.cancel();
      break;
    }
    const chunks=[];
    let size=0;
    for await (const chunk of res.body) {
      size+=chunk.length;
      if(size>MAX_IMAGE) throw new Error('Image too large');
      chunks.push(chunk);
    }
    return Buffer.concat(chunks);
  }
  throw new Error('Image unavailable');
}

export async function startZaloPhotos(account, {
  mediaRoot = process.env.CHATHUB_ZALO_MEDIA || 'D:\\Zalo Data\\media',
  ffmpeg = process.env.CHATHUB_FFMPEG || 'ffmpeg.exe',
} = {}) {
  if (!numeric(account)) throw new Error('Invalid account');
  const root = resolve(mediaRoot, account, 'ZaloDownloads');
  let index = new Map();
  if (await stat(root).then(s=>s.isDirectory(),()=>false)) index = await photoIndex(root);
  const entries = new Map(), paths = new Map(), cache = new Map(), loading = new Map();
  const stop = new AbortController();
  const queued = [];
  let size = 0, active = 0;
  async function load(row, preview) {
    const {full,n,t,h,o} = row.local;
    const sources = preview ? [t,n,h,o,full,...row.small,...row.large] :
      [full,o,h,n,...row.large,t,...row.small];
    for (const source of new Set(sources.filter(Boolean))) {
      stop.signal.throwIfAborted();
      try {
        let data = source.startsWith('https://') ? await download(source,stop.signal)
          : await readUnder(root,source,MAX_IMAGE);
        if (mime(data)==='image/jxl') data=await jpegXL(data,preview,stop.signal,ffmpeg);
        return {data,type:mime(data)};
      } catch { /* A thumbnail or the other copy may still exist. */ }
    }
    throw new Error('No readable copy');
  }

  async function getImage(key,row,preview) {
    if (cache.has(key)) return cache.get(key);
    if (loading.has(key)) return loading.get(key);
    if (queued.length>=64) throw new Error('Busy');
    const work = (async()=>{
      if (active>=4) await new Promise(resolve=>queued.push(resolve));
      else active++;
      try {
        const result = await load(row,preview);
        if (entries.get(row.token)===row && result.data.length<=8<<20) {
          while(size+result.data.length>48<<20 || cache.size>=512) {
            const first=cache.keys().next().value;
            size-=cache.get(first).data.length;
            cache.delete(first);
          }
          cache.set(key,result);
          size+=result.data.length;
        }
        return result;
      } finally {
        if (queued.length) queued.shift()();
        else active--;
      }
    })();
    loading.set(key,work);
    try {return await work;} finally {loading.delete(key);}
  }

  const server = createServer(async (req,res)=>{
    const match = /^\/photo\/([a-f0-9-]{36})\/(thumb|full)$/.exec(req.url);
    const row = match && entries.get(match[1]);
    if (!row || req.headers.host!==address || req.method!=='GET') return res.writeHead(404).end();
    try {
      const image=await getImage(req.url,row,match[2]==='thumb');
      if (entries.get(row.token)!==row) return res.writeHead(404).end();
      if (/^http:\/\/127\.0\.0\.1:\d+$/.test(req.headers.origin || '')) {
        res.setHeader('Access-Control-Allow-Origin', req.headers.origin);
        res.setHeader('Vary','Origin');
      }
      res.writeHead(200,{'Content-Type':image.type,'X-Content-Type-Options':'nosniff',
        'Cache-Control':'private, no-store','Content-Length':image.data.length});
      res.end(image.data);
    } catch { res.writeHead(404).end(); }
  });
  let address;
  await new Promise((resolve,reject)=>{
    server.once('error',reject);
    server.listen(0,'127.0.0.1',resolve);
  });
  server.unref();
  address = '127.0.0.1:'+server.address().port;
  function remove(key) {
    const token = paths.get(key);
    paths.delete(key);
    entries.delete(token);
    for (const kind of ['full','thumb']) {
      const url='/photo/'+token+'/'+kind;
      if (cache.has(url)) {
        size-=cache.get(url).data.length;
        cache.delete(url);
      }
    }
  }
  return {
    attach(m) {
      if (m.attachments?.length!==1 || m.attachments[0].kind!=='image') return;
      const att=m.attachments[0];
      const local=localSources(index,account,m);
      const key=[m.thread_type,m.thread_id,m.id].join(':');
      const existing=entries.get(paths.get(key));
      const large=[att.url,att.hd_url].map(cdn).filter(Boolean);
      const small=[cdn(att.preview_url)].filter(Boolean);
      if (!existing && !Object.keys(local).length && !large.some(url=>/\.jxl(?:[?#]|$)/i.test(url)) && !cdn(att.hd_url)) return;
      if (!existing && entries.size>=50000) remove(paths.keys().next().value);
      const token=existing?.token || randomUUID();
      const row=existing || {token,local,large:[],small:[]};
      if (Object.keys(local).length) row.local=local;
      row.large=[...new Set([...large,...row.large])].slice(0,4);
      row.small=[...new Set([...small,...row.small])].slice(0,3);
      entries.set(token,row);
      paths.set(key,token);
      const url='http://'+address+'/photo/'+token;
      att.url=url+'/full';
      att.preview_url=url+'/thumb';
    },
    forget(m) { remove([m.thread_type,m.thread_id,m.id].join(':')); },
    close() {
      stop.abort();
      server.close();
      server.closeAllConnections();
      entries.clear(); paths.clear(); cache.clear(); index.clear();
    },
  };
}
