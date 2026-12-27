import { open, readdir, stat, mkdtemp, mkdir, rm, readFile, writeFile, rename } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { StringDecoder } from 'node:string_decoder';
import { openPhoneArchive } from './phone-archive.mjs';

const FUSE_MARKER = Buffer.from('dL7pKGdnNz796PbbjQWNKmHXBZaB9tsX');
const MAX_NATIVE_STDOUT = 16 * 1024 * 1024;

function backupURL(value) {
  let u;
  try {
    u = new URL(value);
  } catch {
    throw Object.assign(new Error('Invalid backup URL'), { detail: 'DOWNLOAD_URL' });
  }
  if (
    u.protocol !== 'https:' ||
    u.username ||
    u.password ||
    (u.port && u.port !== '443') ||
    !['zalo.me', 'zaloapp.com', 'zadn.vn', 'zdn.vn', 'zaloapp.com.vn'].some(
      (h) => u.hostname === h || u.hostname.endsWith('.' + h)
    )
  ) {
    throw Object.assign(new Error('Invalid backup URL host'), { detail: 'DOWNLOAD_HOST' });
  }
  return u;
}

export async function downloadPhoneBackup(
  url,
  output,
  checksum,
  { cookie, fetch = globalThis.fetch, maxBytes = 512 * 1024 * 1024, signal } = {}
) {
  let stage = 'DOWNLOAD_CHECKSUM_FORMAT';
  try {
    const checksumAlgorithms = { 32: 'md5', 40: 'sha1', 64: 'sha256' };
    if (checksum && (!/^[a-f\d]+$/i.test(checksum) || !checksumAlgorithms[checksum.length])) {
      throw new Error('Unsupported backup checksum');
    }
    const hash = checksum ? createHash(checksumAlgorithms[checksum.length]) : null;
    const deadline = AbortSignal.timeout(10 * 60_000);
    const abort = signal ? AbortSignal.any([signal, deadline]) : deadline;
    let target = backupURL(url);
    let response;
    for (let n = 0; n <= 5; n++) {
      stage = 'DOWNLOAD_COOKIE';
      let cookies = (await cookie?.getCookieString(target.href)) || '';
      // Zalo PC authenticates phone backup downloads using its auth-domain cookie.
      // Restrict this exception to the observed backup service, including redirects.
      if (target.hostname === 'trans-bin.zaloapp.com') {
        const auth = ((await cookie?.getCookieString('https://chat.zalo.me/')) || '')
          .split(/;\s*/)
          .find((c) => c.startsWith('zpw_sek='));
        if (auth) {
          cookies = [...cookies.split(/;\s*/).filter((c) => c && !c.startsWith('zpw_sek=')), auth].join('; ');
        }
      }
      stage = 'DOWNLOAD_NETWORK';
      response = await fetch(target, {
        redirect: 'manual',
        signal: abort,
        headers: { Cookie: cookies, Referer: 'https://chat.zalo.me/' },
      });
      if ([301, 302, 303, 307, 308].includes(response.status)) {
        stage = 'DOWNLOAD_REDIRECT';
        await response.body?.cancel();
        const location = response.headers.get('location');
        if (!location || !location.trim()) {
          throw new Error('Missing backup redirect location');
        }
        target = backupURL(new URL(location, target));
        if (n === 5) throw new Error('Too many backup redirects');
      } else {
        break;
      }
    }
    if (!response.ok) {
      await response.body?.cancel();
      throw Object.assign(new Error('Backup HTTP failure'), { detail: 'DOWNLOAD_HTTP', status: response.status });
    }
    stage = 'DOWNLOAD_BODY';
    if (!response.body) throw new Error('Missing backup body');
    stage = 'DOWNLOAD_SIZE';
    if (Number(response.headers.get('content-length')) > maxBytes) {
      await response.body.cancel();
      throw new Error('Backup size limit');
    }
    stage = 'DOWNLOAD_DISK';
    const file = await open(output, 'wx', 0o600);
    let size = 0;
    let succeeded = false;
    try {
      stage = 'DOWNLOAD_BODY';
      for await (const chunk of response.body) {
        stage = 'DOWNLOAD_SIZE';
        size += chunk.length;
        if (size > maxBytes) throw new Error('Backup size limit');
        hash?.update(chunk);
        stage = 'DOWNLOAD_DISK';
        let offset = 0;
        while (offset < chunk.length) {
          const r = await file.write(chunk, offset, chunk.length - offset);
          if (!r.bytesWritten) throw new Error('Backup disk write failed');
          offset += r.bytesWritten;
        }
        stage = 'DOWNLOAD_BODY';
      }
      stage = 'DOWNLOAD_DISK';
      await file.sync();
      stage = 'DOWNLOAD_EMPTY';
      if (!size) throw new Error('Empty backup');
      stage = 'DOWNLOAD_CHECKSUM';
      if (hash && hash.digest('hex') !== checksum.toLowerCase()) throw new Error('Backup checksum mismatch');
      succeeded = true;
    } finally {
      await file.close();
      if (!succeeded) await rm(output, { force: true }).catch(() => {});
    }
  } catch (e) {
    const detail = ['DOWNLOAD_URL', 'DOWNLOAD_HOST', 'DOWNLOAD_HTTP'].includes(e.detail) ? e.detail : stage;
    throw Object.assign(new Error(detail), {
      detail,
      status: Number.isInteger(e.status) ? e.status : undefined,
    });
  }
}

async function hasLegacyRunAsNodeFuse(exePath) {
  let f;
  try {
    f = await open(exePath, 'r');
    const head = Buffer.alloc(512);
    const { bytesRead: headRead } = await f.read(head, 0, head.length, 0);
    if (headRead < 64 || head.toString('ascii', 0, 2) !== 'MZ') return false;
    const peOff = head.readUInt32LE(60);
    const pe = Buffer.alloc(6);
    const { bytesRead: peRead } = await f.read(pe, 0, 6, peOff);
    if (peRead < 6 || pe.toString('ascii', 0, 4) !== 'PE\0\0' || pe.readUInt16LE(4) !== 0x14c) return false;
    const buffer = Buffer.alloc(1024 * 1024);
    let tail = Buffer.alloc(0);
    let position = 0;
    for (;;) {
      const { bytesRead } = await f.read(buffer, 0, buffer.length, position);
      if (!bytesRead) break;
      position += bytesRead;
      const data = Buffer.concat([tail, buffer.subarray(0, bytesRead)]);
      const at = data.indexOf(FUSE_MARKER);
      if (at >= 0 && data.length >= at + FUSE_MARKER.length + 3) {
        return (
          data[at + FUSE_MARKER.length] === 1 &&
          data[at + FUSE_MARKER.length + 1] > 0 &&
          data[at + FUSE_MARKER.length + 2] === 49
        );
      }
      tail = Buffer.from(data.subarray(Math.max(0, data.length - 80)));
    }
    return false;
  } catch {
    return false;
  } finally {
    await f?.close().catch(() => {});
  }
}

export async function findDecoderCandidates({
  baseDir = join(process.env.LOCALAPPDATA || '', 'Programs', 'Zalo'),
  arch = process.arch,
  nodeExec = process.execPath,
  bundled = fileURLToPath(new URL('../../bin/db-cross-v4-native.node', import.meta.url)),
} = {}) {
  // VNG's signed x64 Node-API module from Zalo 26.12.10.
  if (arch === 'x64' && (await stat(bundled).catch(() => null))?.size === 1849896) {
    const bytes = await readFile(bundled).catch(() => null);
    if (bytes && createHash('sha256').update(bytes).digest('hex') === 'e1e01629d380bbeae2ab1f5cf3d6757d37fbf60775a66ab8ffee4b3a716e1b79') {
      return [{ exe: nodeExec, addon: bundled, mode: 'node-napi', version: 'Zalo-26.12.10' }];
    }
  }
  let entries;
  try {
    entries = await readdir(baseDir, { withFileTypes: true });
  } catch {
    return [];
  }
  const versions = entries
    .filter((d) => d.isDirectory() && /^Zalo-\d+(\.\d+)+$/.test(d.name))
    .map((d) => d.name)
    .sort((a, b) => b.localeCompare(a, undefined, { numeric: true }));

  const x64Candidates = [];
  const legacyCandidates = [];

  for (const version of versions) {
    const root = join(baseDir, version);
    const prebuilt = join(root, 'resources', 'app.asar.unpacked', 'native', 'nativelibs', 'db-cross-v4', 'prebuilt', 'window');
    if (arch === 'x64') {
      const addonX64 = join(prebuilt, 'electron_x86_64', 'db-cross-v4-native.node');
      if (await stat(addonX64).catch(() => null)) {
        x64Candidates.push({ exe: nodeExec, addon: addonX64, mode: 'node-napi', version });
      }
    }
    const addonX86 = join(prebuilt, 'electron_x86', 'db-cross-v4-native.node');
    if (await stat(addonX86).catch(() => null)) {
      legacyCandidates.push({ exe: join(root, 'Zalo.exe'), addon: addonX86, mode: 'electron-x86', version });
    }
  }

  return [...x64Candidates, ...legacyCandidates];
}

export async function sweepStalePhoneStaging(dataRoot, { exclude } = {}) {
  if (!dataRoot) return 0;
  let removed = 0;
  try {
    const entries = await readdir(dataRoot, { withFileTypes: true });
    for (const entry of entries) {
      if (!entry.isDirectory() || !entry.name.startsWith('zalo-phone-')) continue;
      const fullPath = join(dataRoot, entry.name);
      if (exclude && fullPath === exclude) continue;
      await rm(fullPath, { recursive: true, force: true }).catch(() => {});
      removed++;
    }
  } catch {
    // Ignore missing or unreadable data root during best-effort cleanup.
  }
  return removed;
}

export async function publishCacheDir(stagingDir, cacheDir) {
  try {
    await rename(stagingDir, cacheDir);
    return;
  } catch (err) {
    if (!['EEXIST', 'ENOTEMPTY', 'EPERM', 'EACCES'].includes(err?.code)) throw err;
  }
  const backupDir = `${cacheDir}.old-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
  let movedOld = false;
  try {
    await rename(cacheDir, backupDir);
    movedOld = true;
    await rename(stagingDir, cacheDir);
  } catch (err) {
    if (movedOld) {
      await rename(backupDir, cacheDir).catch(() => {});
    }
    throw err;
  }
  await rm(backupDir, { recursive: true, force: true }).catch(() => {});
}

export async function preparePhoneImporter(
  api,
  dataRoot,
  { fetch = globalThis.fetch, findCandidates = findDecoderCandidates, sweepStaging = true } = {}
) {
  const accountId = String(api.getOwnId?.() || '');
  if (accountId && !/^\d{1,40}$/.test(accountId)) throw new Error('Invalid account');
  const cache = accountId ? join(dataRoot, `zalo-history-${accountId}`) : undefined;
  const helper = fileURLToPath(new URL('./phone-native.cjs', import.meta.url));
  const controller = new AbortController();
  const children = new Set();

  let stagingRoot;
  let archive;
  let closed = false;
  let imported = false;
  let published = false;
  let resolvedRuntime;
  let decoderPromise;
  let pool;

  const sweepPromise = sweepStaging && dataRoot ? sweepStalePhoneStaging(dataRoot).catch(() => {}) : Promise.resolve();

  function waitChildExit(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
    return new Promise((resolve) => {
      const done = () => {
        child.off('close', done);
        child.off('error', done);
        resolve();
      };
      child.once('close', done);
      child.once('error', done);
    });
  }

  function childEnv(runtime, workDir) {
    const env = {
      SystemRoot: process.env.SystemRoot,
      WINDIR: process.env.WINDIR,
      PATH: process.env.PATH,
      USERPROFILE: workDir,
      APPDATA: workDir,
      LOCALAPPDATA: workDir,
      TEMP: workDir,
      TMP: workDir,
    };
    if (runtime.mode === 'electron-x86') {
      env.ELECTRON_RUN_AS_NODE = '1';
    }
    return env;
  }

  function runOneShot(request, runtime, workDir) {
    if (closed) return Promise.reject(new Error('Phone importer closed'));
    const cwd = workDir || dataRoot;
    return new Promise((resolve, reject) => {
      const child = spawn(runtime.exe, [helper], {
        windowsHide: true,
        cwd,
        env: childEnv(runtime, cwd),
        stdio: ['pipe', 'pipe', 'pipe'],
      });
      children.add(child);
      const stdoutChunks = [];
      let stdoutBytes = 0;
      let settled = false;
      const timer = setTimeout(() => {
        child.kill();
        finish(new Error('Native import timeout'));
      }, 120_000);
      function finish(error, value) {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        children.delete(child);
        error ? reject(error) : resolve(value);
      }
      child.on('error', () => finish(new Error('Native helper unavailable')));
      child.stdin.on('error', () => {});
      child.stdout.on('data', (chunk) => {
        stdoutBytes += chunk.length;
        if (stdoutBytes > MAX_NATIVE_STDOUT) {
          child.kill();
          finish(new Error('Native output limit'));
        } else {
          stdoutChunks.push(chunk);
        }
      });
      // Drain stderr separately so native addon diagnostics cannot exhaust stdout budget.
      child.stderr.resume();
      child.on('close', (code) => {
        if (code !== 0) return finish(new Error('Native decoder rejected archive'));
        try {
          const output = Buffer.concat(stdoutChunks).toString('utf8');
          const line = output
            .split('\n')
            .filter((s) => s.startsWith('CHATHUB_NATIVE:'))
            .at(-1);
          const parsed = JSON.parse(line.slice(15));
          if (parsed?.ok === false) throw new Error();
          finish(null, parsed);
        } catch {
          finish(new Error('Invalid native result'));
        }
      });
      child.stdin.end(JSON.stringify({ ...request, addon: runtime.addon }));
    });
  }

  async function ensureDecoder() {
    if (resolvedRuntime) return resolvedRuntime;
    if (decoderPromise) return decoderPromise;
    decoderPromise = (async () => {
      const candidates = await findCandidates();
      for (const candidate of candidates) {
        if (closed) throw new Error('Phone importer closed');
        if (candidate.mode === 'electron-x86') {
          const okFuse = await hasLegacyRunAsNodeFuse(candidate.exe);
          if (!okFuse) continue;
        }
        try {
          await runOneShot({ op: 'probe' }, candidate, dataRoot);
          resolvedRuntime = candidate;
          return candidate;
        } catch {
          // Try next candidate (e.g., fallback from x64 N-API to legacy x86 Zalo.exe).
        }
      }
      throw new Error('Không mở được bộ đọc bản sao điện thoại. Hãy giải nén lại toàn bộ ChatHub Portable.');
    })().catch((err) => {
      decoderPromise = undefined;
      throw err;
    });
    return decoderPromise;
  }

  async function closePool() {
    const current = pool;
    pool = undefined;
    if (!current) return;
    current.failAll(new Error('Native pool closed'));
    const exited = current.exited;
    try {
      current.child.stdin.end();
    } catch {}
    current.child.kill();
    await exited;
  }

  function getPool(runtime) {
    if (pool && !pool.dead) return pool;
    const workDir = dataRoot || stagingRoot;
    const child = spawn(runtime.exe, [helper, '--pool'], {
      windowsHide: true,
      cwd: workDir,
      env: childEnv(runtime, workDir),
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    children.add(child);
    const decoder = new StringDecoder('utf8');
    let buffer = '';
    let nextId = 1;
    const pending = new Map();
    const exited = waitChildExit(child);
    const state = {
      child,
      exited,
      dead: false,
      failAll(error) {
        state.dead = true;
        for (const req of pending.values()) {
          clearTimeout(req.timer);
          req.reject(error);
        }
        pending.clear();
      },
      call(request, timeoutMs = 30_000) {
        if (closed || state.dead) return Promise.reject(new Error('Native helper unavailable'));
        const id = nextId++;
        return new Promise((resolve, reject) => {
          const timer = setTimeout(() => {
            pending.delete(id);
            state.failAll(new Error('Native parse timeout'));
            child.kill();
            reject(new Error('Native parse timeout'));
          }, timeoutMs);
          pending.set(id, { resolve, reject, timer });
          try {
            child.stdin.write(JSON.stringify({ id, ...request, addon: runtime.addon }) + '\n');
          } catch (err) {
            clearTimeout(timer);
            pending.delete(id);
            reject(err);
          }
        });
      },
    };
    child.stdin.on('error', () => {});
    child.stderr.resume();
    child.stdout.on('data', (chunk) => {
      buffer += decoder.write(chunk);
      if (buffer.length > MAX_NATIVE_STDOUT) {
        state.failAll(new Error('Native output limit'));
        child.kill();
        return;
      }
      let nl;
      while ((nl = buffer.indexOf('\n')) >= 0) {
        const line = buffer.slice(0, nl).replace(/\r$/, '');
        buffer = buffer.slice(nl + 1);
        if (!line.startsWith('CHATHUB_NATIVE:')) continue;
        try {
          const msg = JSON.parse(line.slice(15));
          const req = pending.get(msg.id);
          if (!req) continue;
          clearTimeout(req.timer);
          pending.delete(msg.id);
          if (msg.ok) req.resolve(msg.result);
          else req.reject(new Error('Native parse failed'));
        } catch {
          // Ignore malformed stdout line from native addon noise.
        }
      }
    });
    child.on('error', () => {
      children.delete(child);
      if (pool === state) pool = undefined;
      state.failAll(new Error('Native helper unavailable'));
    });
    child.on('close', () => {
      children.delete(child);
      if (pool === state) pool = undefined;
      state.failAll(new Error('Native helper exited'));
    });
    pool = state;
    return state;
  }

  async function parseBinNet(blobs, { allowMissingDecoder = false } = {}) {
    if (closed) throw new Error('Phone importer closed');
    let runtime;
    try {
      runtime = await ensureDecoder();
    } catch (err) {
      if (allowMissingDecoder) return blobs.map(() => null);
      throw err;
    }
    try {
      return await getPool(runtime).call({ op: 'parse', blobs });
    } catch {
      if (allowMissingDecoder) return blobs.map(() => null);
      // One retry via isolated one-shot call if pool crashed mid-request.
      return runOneShot({ op: 'parse', blobs }, runtime, stagingRoot || dataRoot);
    }
  }

  const result = {
    ensureDecoder,
    async restore(account) {
      if (!cache) return;
      const path = join(cache, 'manifest.json');
      const info = await stat(path).catch((e) => {
        if (e.code === 'ENOENT') return;
        throw e;
      });
      if (!info) return;
      if (info.size > 16 * 1024 * 1024) throw new Error('Invalid cache manifest');
      const metadata = JSON.parse(await readFile(path, 'utf8'));
      if (metadata.version !== 1 || metadata.account !== String(account) || !metadata.mappings) {
        throw new Error('Archive account mismatch');
      }
      archive = await openPhoneArchive(join(cache, 'decoded'), {
        ...metadata,
        account,
        parseBinNet: (blobs) => parseBinNet(blobs, { allowMissingDecoder: true }),
      });
      return archive;
    },
    async import(data, privateKey, account, { onStage } = {}) {
      if (imported || closed) throw new Error('Phone archive already attempted');
      imported = true;
      let stage = 'BACKUP_METADATA';
      try {
        const runtime = await ensureDecoder();
        const info = typeof data.db_info === 'string' ? JSON.parse(data.db_info) : data.db_info;
        const format = info?.db_format ?? 0;
        if (![0, 1].includes(format)) throw new Error('Định dạng bản sao Zalo chưa được hỗ trợ.');
        const counts = info.origin_db || info.backup_db;
        if (
          !counts ||
          !Number.isSafeInteger(counts.msg_total) ||
          !Number.isSafeInteger(counts.msg_thread) ||
          counts.msg_total <= 0 ||
          counts.msg_thread <= 0
        ) {
          throw new Error('Thông tin bản sao Zalo rỗng hoặc chưa hợp lệ.');
        }
        if (typeof data.encrypted_key !== 'string' || data.encrypted_key.length > 1024) {
          throw new Error('Invalid backup encryption key');
        }
        await sweepPromise;
        await mkdir(dataRoot, { recursive: true });
        stagingRoot = await mkdtemp(join(dataRoot, 'zalo-phone-'));
        const input = join(stagingRoot, 'encrypted.bin');
        const decoded = join(stagingRoot, 'decoded');
        await mkdir(decoded);
        stage = 'BACKUP_DOWNLOAD';
        onStage?.('downloading');
        await downloadPhoneBackup(data.url, input, String(data.checksum_code || data.checksum || ''), {
          cookie: api.getContext().cookie,
          fetch,
          signal: controller.signal,
        });
        stage = 'BACKUP_DECODE';
        onStage?.('decoding');
        await runOneShot(
          {
            op: 'decode',
            format,
            input,
            output: format === 1 ? decoded : join(decoded, 'backup.db'),
            privateKey,
            encryptedKey: data.encrypted_key,
          },
          runtime,
          stagingRoot
        );
        stage = 'ARCHIVE_VALIDATE';
        archive = await openPhoneArchive(decoded, {
          format,
          rawUid: data.uid,
          account,
          expectedMessages: counts.msg_total,
          expectedThreads: counts.msg_thread,
          mapIds: (fids, gids) => api.chatHubMapPhoneIds({ fids, gids }),
          parseBinNet: (blobs) => parseBinNet(blobs, { allowMissingDecoder: false }),
        });
        if (closed) {
          archive.close();
          throw new Error('Phone importer closed');
        }
        const skewBefore = Date.now() + 86_400_000;
        for (const thread of archive.threads) {
          await archive.page({ thread_id: thread.id, thread_type: thread.type, before: skewBefore, limit: 1 });
        }
        // Encrypted transport file is no longer needed after verified import.
        await rm(input, { force: true });
        if (cache) {
          stage = 'CACHE_SAVE';
          const metadata = archive.metadata;
          await writeFile(join(stagingRoot, 'manifest.json'), JSON.stringify(metadata), { flag: 'wx', mode: 0o600 });
          archive.close();
          await closePool();
          await publishCacheDir(stagingRoot, cache);
          stagingRoot = cache;
          published = true;
          archive = await openPhoneArchive(join(cache, 'decoded'), {
            ...metadata,
            account,
            parseBinNet: (blobs) => parseBinNet(blobs, { allowMissingDecoder: true }),
          });
        }
        return archive;
      } catch (e) {
        e.code = stage;
        throw e;
      }
    },
    async close() {
      closed = true;
      controller.abort();
      archive?.close();
      await closePool();
      const active = [...children];
      for (const child of active) child.kill();
      await Promise.allSettled(active.map(waitChildExit));
      if (stagingRoot && !published) {
        await rm(stagingRoot, { recursive: true, force: true }).catch(() => {});
      }
    },
  };
  return result;
}
