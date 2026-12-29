import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, rm, unlink } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { startZaloPhotos } from './photos.mjs';

const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j1ioAAAAASUVORK5CYII=', 'base64');
const photo = () => ({
  id:'789', cli_msg_id:'456', thread_type:1, thread_id:'33', sender_id:'77',
  attachments:[{kind:'image', url:'https://fixture.invalid/missing.jpg'}],
});

test('Zalo PC files are restricted to matching chats and revoked after undo', async t => {
  const mediaRoot = await mkdtemp(join(tmpdir(),'chathub-photos-'));
  const root = join(mediaRoot,'12','ZaloDownloads');
  const filename = 'z789_' + 'a'.repeat(32) + '.jpg';
  await mkdir(join(root,'picture','33_group'),{recursive:true});
  await writeFile(join(root,'picture','.rescache'),JSON.stringify({data:{['33_group\\'+filename]:[1,200]}}));
  await writeFile(join(root,'picture','33_group',filename),png);
  const service = await startZaloPhotos('12',{mediaRoot});
  t.after(async()=>{service.close();await rm(mediaRoot,{recursive:true,force:true});});
  const m=photo();
  service.attach(m);
  const url=m.attachments[0].url;
  assert.match(url,/^http:\/\/127\.0\.0\.1:\d+\/photo\/[a-f0-9-]+\/full$/);
  assert.deepEqual(Buffer.from(await (await fetch(url)).arrayBuffer()),png);
  const origin='http://127.0.0.1:56789';
  assert.equal((await fetch(url,{headers:{origin}})).headers.get('access-control-allow-origin'),origin);
  assert.equal((await fetch(url,{headers:{origin:'https://other.invalid'}})).headers.get('access-control-allow-origin'),null);
  const same=photo();
  service.attach(same);
  assert.equal(same.attachments[0].url,url);
  for(const changes of [{id:'123'}, {thread_id:'34'}, {thread_type:0}, {thread_id:'..'}]) {
    const other={...photo(),...changes};
    service.attach(other);
    assert.equal(other.attachments[0].url,photo().attachments[0].url);
  }
  assert.equal((await fetch(url+'?file=other.jpg')).status,404);
  service.forget(m);
  assert.equal((await fetch(url)).status,404);
});

test('resource thumbnail is a usable fallback only for matching client ID, sender and recipient',async t=>{
  const mediaRoot = await mkdtemp(join(tmpdir(),'chathub-thumb-'));
  const root = join(mediaRoot,'12','ZaloDownloads','resource');
  const path = join(root,'g33','Cache','456_77_g33_t');
  await mkdir(join(root,'g33','Cache'),{recursive:true});
  await writeFile(join(root,'.rescache'),JSON.stringify({data:{'g33\\Cache\\456_77_g33_t':[1,200]}}));
  await writeFile(path,png);
  const service=await startZaloPhotos('12',{mediaRoot});
  t.after(async()=>{service.close();await rm(mediaRoot,{recursive:true,force:true});});
  for(const changes of [{sender_id:'78'}, {cli_msg_id:'457'}, {thread_id:'34'}]) {
    const other={...photo(),...changes};
    service.attach(other);
    assert.equal(other.attachments[0].url,photo().attachments[0].url);
  }
  const m=photo();
  service.attach(m);
  const {url,preview_url}=m.attachments[0];
  for(const link of [url,preview_url]) assert.equal((await fetch(link)).headers.get('content-type'),'image/png');
  await unlink(path);
  assert.equal((await fetch(preview_url)).status,200);
});
