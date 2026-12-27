import { generateKeyPair, createPublicKey } from 'node:crypto';
import { promisify } from 'node:util';
import { hostname } from 'node:os';
import { writeFile, stat, rm, rename } from 'node:fs/promises';
import { join } from 'node:path';
import { preparePhoneImporter } from './phone-transfer.mjs';

const generate = promisify(generateKeyPair);
const CLOCK_SKEW_MS = 86_400_000;
const importReasons = new Set([
  'DOWNLOAD_URL',
  'DOWNLOAD_HOST',
  'DOWNLOAD_CHECKSUM_FORMAT',
  'DOWNLOAD_COOKIE',
  'DOWNLOAD_NETWORK',
  'DOWNLOAD_REDIRECT',
  'DOWNLOAD_HTTP',
  'DOWNLOAD_BODY',
  'DOWNLOAD_SIZE',
  'DOWNLOAD_DISK',
  'DOWNLOAD_EMPTY',
  'DOWNLOAD_CHECKSUM',
  'PENDING_INVALID',
  'SESSION_SAVE',
  'SYNC_V2_UNSUPPORTED',
]);

export function createPhoneTrace(dataRoot, account) {
  let pending = Promise.resolve();
  let events = [];
  const stages = new Set([
    'preparing',
    'restoring',
    'cache_opened',
    'request_blocked',
    'request_sent',
    'request_accepted',
    'request_rejected',
    'control',
    'phone_confirmed',
    'backup_received',
    'imported',
    'import_failed',
    'transfer_resumed',
    'failed',
    'timeout',
    'decode_error',
    'retry_requested',
    'unsupported_v2',
    'closed',
  ]);
  const kinds = new Set(['transfer_msg', 'syncmsgmb', 'transfer_sync2']);
  const actions = new Set(['transfer_after_login', 'user_confirm', 'transfer_error', 'syncmsg_info', 'transfer_status', 'upload_batch']);
  function record(stage, fields = {}) {
    const event = { at: new Date().toISOString(), stage: stages.has(stage) ? stage : 'diagnostic' };
    for (const name of ['code', 'user_action', 'status', 'format', 'threads', 'messages', 'cmd', 'controls']) {
      if (Number.isSafeInteger(fields[name])) event[name] = fields[name];
    }
    for (const name of ['key_match', 'pc_match', 'has_url', 'has_encrypted_key']) {
      if (typeof fields[name] === 'boolean') event[name] = fields[name];
    }
    if (kinds.has(fields.kind)) event.kind = fields.kind;
    if (actions.has(fields.action)) event.action = fields.action;
    if (importReasons.has(fields.reason)) event.reason = fields.reason;
    events.push(event);
    events = events.slice(-64);
    if (dataRoot && /^\d{1,40}$/.test(account)) {
      const body = JSON.stringify({ version: 1, events });
      const target = join(dataRoot, `zalo-sync-diagnostic-${account}.json`);
      const tmp = `${target}.tmp`;
      pending = pending
        .then(async () => {
          await writeFile(tmp, body, { mode: 0o600 });
          await rename(tmp, target);
        })
        .catch(() => rm(tmp, { force: true }).catch(() => {}));
    }
  }
  record.flush = () => pending;
  return record;
}

export function attachPhoneSync(
  api,
  receive,
  emit,
  {
    decodeEventData,
    dataRoot,
    fetch,
    prepare = () => preparePhoneImporter(api, dataRoot, { fetch }),
    timeoutMs = 10 * 60_000,
    trace,
    pendingTransfer,
    savePending,
  } = {}
) {
  const listener = api.listener;
  const account = String(api.getOwnId());
  const pcName = hostname();
  const markerPath = dataRoot && /^\d{1,40}$/.test(account) ? join(dataRoot, `zalo-sync-${account}.json`) : undefined;

  let attempted = false;
  let retried = false;
  let startPending = false;
  let closed = false;
  let state = 'idle';
  let key;
  let importer;
  let archive;
  let timer;
  let tempKey = '';
  let socket;
  let startChain = Promise.resolve();
  let controlChain = Promise.resolve();
  let selected;
  let importedThreads = 0;
  let importedMessages = 0;

  const note = trace || createPhoneTrace(dataRoot, account);
  const status = (text) => emit({ event: 'status', text: 'Zalo: ' + text });
  const emitSync = (stage, message, { reason = '', can_retry = false, imported_threads = importedThreads, imported_messages = importedMessages } = {}) => {
    if (closed) return;
    emit({
      event: 'zalo_sync',
      account_id: account,
      stage,
      message,
      reason,
      can_retry: Boolean(can_retry),
      imported_threads: Number.isSafeInteger(imported_threads) ? imported_threads : 0,
      imported_messages: Number.isSafeInteger(imported_messages) ? imported_messages : 0,
    });
  };

  api.custom('chatHubPullPhone', async ({ ctx, utils, props }) => {
    const params = utils.encodeAES(
      JSON.stringify({
        pc_name: pcName,
        public_key: props.publicKey,
        from_seq_id: 0,
        is_retry: 0,
        min_seq_id: 0,
        temp_key: props.tempKey,
        imei: ctx.imei,
      })
    );
    if (!params) throw new Error('Phone request encryption failed');
    return utils.resolve(
      await utils.request(utils.makeURL(api.zpwServiceMap.file[0] + '/api/message/pull_mobile_msg', { params }), {
        method: 'GET',
      })
    );
  });

  api.custom('chatHubMapPhoneIds', async ({ ctx, utils, props }) => {
    const params = utils.encodeAES(JSON.stringify(props));
    if (!params) throw new Error('ID mapping encryption failed');
    const auth = ((await ctx.cookie?.getCookieString('https://chat.zalo.me/')) || '')
      .split(/;\s*/)
      .find((c) => c.startsWith('zpw_sek=')) || '';
    // Reuse default content-type; adding Content-Type duplicates it in zca-js headers.
    return utils.resolve(
      await utils.request(utils.makeURL('https://zwid.api.zalo.me/api/znoise'), {
        method: 'POST',
        redirect: 'error',
        headers: { Cookie: auth },
        body: new URLSearchParams({ params }).toString(),
      })
    );
  });

  function isValidPendingTransfer(transfer) {
    if (!transfer || typeof transfer !== 'object') return false;
    try {
      return (
        transfer.version === 1 &&
        transfer.account === account &&
        Number.isSafeInteger(transfer.receivedAt) &&
        Date.now() - transfer.receivedAt <= 86_400_000 &&
        transfer.receivedAt <= Date.now() + 300_000 &&
        typeof transfer.privateKey === 'string' &&
        transfer.privateKey.length <= 4096 &&
        Buffer.byteLength(JSON.stringify(transfer)) <= 128 * 1024 &&
        createPublicKey(transfer.privateKey).export({ type: 'spki', format: 'der' }).toString('base64') ===
          transfer.data?.public_key
      );
    } catch {
      return false;
    }
  }

  function fail(text, { stage = 'failed', reason = '', can_retry = true } = {}) {
    if (closed || state === 'done') return;
    state = 'done';
    clearTimeout(timer);
    key = undefined;
    archive?.close();
    archive = undefined;
    note(stage === 'unsupported_v2' ? 'unsupported_v2' : 'failed', reason ? { reason } : undefined);
    emitSync(stage, text, { reason, can_retry });
    status(text + ' Không tự lặp yêu cầu đồng bộ điện thoại.');
    void importer?.close().catch(() => {});
  }

  async function publish(candidate) {
    archive = candidate;
    emitSync('publishing', 'Đang nạp hội thoại từ bản sao điện thoại…', {
      imported_threads: candidate.threads.length,
      imported_messages: candidate.messageCount || 0,
    });
    const skewBefore = Date.now() + CLOCK_SKEW_MS;
    const threads = [...candidate.threads];
    const selectedIndex = selected ? threads.findIndex(t => t.id === selected.id && t.type === selected.type) : -1;
    if (selectedIndex > 0) threads.unshift(...threads.splice(selectedIndex, 1));
    for (let i = 0; i < threads.length; i += 4) {
      if (closed) return;
      await Promise.all(threads.slice(i, i + 4).map(async thread => {
        const limit = selected?.id === thread.id && selected.type === thread.type ? 100 : 1;
        const page = await candidate.page({ thread_id: thread.id, thread_type: thread.type, before: skewBefore, limit });
        if (closed || archive !== candidate) return;
        for (const message of page.messages) receive(message);
        emit({ event: 'history_available', thread_id: thread.id, thread_type: thread.type });
      }));
      if (closed || archive !== candidate) return;
      if (i % 32 === 28 && i + 4 < threads.length) await new Promise(resolve => setImmediate(resolve));
    }
    importedThreads = candidate.threads.length;
    importedMessages = candidate.messageCount || 0;
    state = 'done';
    note('imported', { threads: importedThreads, messages: importedMessages });
    emitSync('ready', 'Đã mở lịch sử lưu trên máy.', {
      can_retry: false,
      imported_threads: importedThreads,
      imported_messages: importedMessages,
    });
    status('đã mở lịch sử lưu trên máy. Cuộn lên để đọc tin cũ; một số loại tin, ảnh/tệp có thể chưa hiển thị đầy đủ.');
  }

  async function clearPending() {
    try {
      await savePending?.(null);
      pendingTransfer = undefined;
    } catch {
      note('import_failed', { reason: 'SESSION_SAVE' });
    }
  }

  async function importTransfer(transfer) {
    state = 'importing';
    clearTimeout(timer);
    try {
      if (!isValidPendingTransfer(transfer)) {
        // Clear stale/expired pending metadata for this account so explicit repair can start fresh.
        if (transfer?.account === account) {
          await clearPending();
        }
        throw Object.assign(new Error('Invalid pending transfer'), { detail: 'PENDING_INVALID' });
      }
      await importer.ensureDecoder?.();
      emitSync('downloading', 'Đang tải và kiểm tra bản sao tin nhắn từ điện thoại…');
      status('đang tải và kiểm tra bản sao tin nhắn từ điện thoại…');
      const candidate = await importer.import(transfer.data, transfer.privateKey, account, {
        onStage: (subStage) => {
          if (closed) return;
          if (subStage === 'downloading') {
            emitSync('downloading', 'Đang tải bản sao tin nhắn từ điện thoại…');
          } else if (subStage === 'decoding') {
            emitSync('decoding', 'Đang giải mã và kiểm tra bản sao tin nhắn…');
          }
        },
      });
      key = undefined;
      if (closed) {
        candidate.close();
        return;
      }
      await clearPending();
      if (closed) {
        candidate.close();
        return;
      }
      await publish(candidate);
    } catch (e) {
      const reason = importReasons.has(e.detail) ? e.detail : undefined;
      note('import_failed', { reason, status: e.status });
      const code = /^[A-Z_]{2,40}$/.test(e.code || '') ? e.code : 'ARCHIVE_READ';
      const displayCode = reason || code;
      fail(`Chưa nhập được bản sao điện thoại (${displayCode}). Tin đang có vẫn được giữ.`, {
        stage: 'failed',
        reason: displayCode,
        can_retry: true,
      });
    }
  }

  async function start(repair = false) {
    if (attempted || closed) return;
    attempted = true;
    startPending = true;
    state = 'preparing';
    note('preparing');
    emitSync('preparing', 'Đang chuẩn bị bộ đồng bộ tin nhắn từ điện thoại…');
    try {
      importer = await prepare();
      if (closed) {
        await importer.close();
        return;
      }
      state = 'restoring';
      note('restoring');
      emitSync('restoring', 'Đang kiểm tra bản lịch sử Zalo đã lưu trên máy…');
      const cached = await importer.restore?.(account);
      if (closed) {
        cached?.close();
        return;
      }
      if (cached) {
        note('cache_opened');
        if (pendingTransfer) await clearPending();
        await publish(cached);
        return;
      }
      if (pendingTransfer) {
        if (repair) {
          // Explicit repair clears stale/expired/failed pending transfer and requests a fresh backup.
          await clearPending();
        } else {
          note('transfer_resumed');
          await importTransfer(pendingTransfer);
          return;
        }
      }
      if (dataRoot) {
        if (!/^\d{1,40}$/.test(account)) throw new Error('Invalid account');
        if (repair && markerPath) {
          await rm(markerPath, { force: true }).catch(() => {});
        } else if (markerPath) {
          const exists = await stat(markerPath).catch((e) => (e.code === 'ENOENT' ? null : Promise.reject(e)));
          if (exists) {
            note('request_blocked');
            fail('Lượt đồng bộ điện thoại trước chưa hoàn tất; chưa có bản lịch sử hợp lệ trên máy.', {
              stage: 'blocked',
              reason: 'PREVIOUS_INCOMPLETE',
              can_retry: true,
            });
            return;
          }
        }
      }
      state = 'preparing';
      await importer.ensureDecoder?.();
      if (closed) return;
      const pair = await generate('rsa', {
        modulusLength: 2048,
        publicKeyEncoding: { type: 'spki', format: 'der' },
        privateKeyEncoding: { type: 'pkcs1', format: 'pem' },
      });
      if (closed) return;
      key = { publicKey: pair.publicKey.toString('base64'), privateKey: pair.privateKey };
      state = 'waiting';
      timer = setTimeout(() => {
        note('timeout');
        fail('Chưa nhận được bản sao từ điện thoại; lịch sử máy chủ và tin mới vẫn hoạt động.', {
          stage: 'failed',
          reason: 'TIMEOUT',
          can_retry: true,
        });
      }, timeoutMs);
      emitSync('awaiting_phone', 'Đang yêu cầu đồng bộ từ điện thoại. Hãy xác nhận trên điện thoại nếu Zalo yêu cầu.');
      status('đang yêu cầu đồng bộ từ điện thoại. Hãy xác nhận trên điện thoại nếu Zalo yêu cầu.');
      note('request_sent');
      await api.chatHubPullPhone({ publicKey: key.publicKey, tempKey });
      note('request_accepted');
      // Only write the one-shot account marker AFTER the phone sync request was actually accepted.
      if (markerPath && !closed) {
        await writeFile(markerPath, JSON.stringify({ version: 1, attempted: true }), { flag: 'w', mode: 0o600 }).catch(
          () => {}
        );
      }
    } catch (e) {
      if (closed || state === 'importing' || state === 'done') return;
      if (state === 'preparing') {
        fail('Không mở được bộ đọc bản sao điện thoại. Hãy giải nén lại toàn bộ ChatHub Portable.', {
          stage: 'failed',
          reason: 'DECODER_UNAVAILABLE',
          can_retry: true,
        });
      } else if (state === 'waiting') {
        const code = Number(e.code);
        note('request_rejected', { code: Number.isSafeInteger(code) ? code : 0 });
        fail(
          'Máy chủ chưa chấp nhận yêu cầu đồng bộ điện thoại' +
            (Number.isSafeInteger(code) ? ` (mã ${code})` : '') +
            '.',
          {
            stage: 'failed',
            reason: Number.isSafeInteger(code) ? `REQUEST_REJECTED_${code}` : 'REQUEST_REJECTED',
            can_retry: true,
          }
        );
      } else {
        fail('Chưa mở được lịch sử lưu trên máy (CACHE_READ); bản lưu vẫn được giữ.', {
          stage: 'failed',
          reason: 'CACHE_READ',
          can_retry: true,
        });
      }
    } finally {
      startPending = false;
    }
  }

  async function control(content) {
    if (closed || !content || !['transfer_msg', 'syncmsgmb', 'transfer_sync2'].includes(content.act_type)) return;
    let data = content.data;
    if (typeof data === 'string') {
      try {
        data = JSON.parse(data);
      } catch {
        return;
      }
    }
    if (!data || typeof data !== 'object') return;
    const rawErrCode = data.error_code !== undefined && data.error_code !== null && data.error_code !== '' ? Number(data.error_code) : undefined;
    note('control', {
      kind: content.act_type,
      action: content.act,
      key_match: Boolean(key && data.public_key === key.publicKey),
      pc_match: data.pc_name === pcName,
      user_action: data.user_action,
      status: data.status,
      code: rawErrCode,
    });
    if (content.act_type === 'transfer_sync2') {
      if (state === 'waiting') {
        fail('Điện thoại đang dùng giao thức đồng bộ Zalo sync-v2 chưa được hỗ trợ; tin mới và lịch sử máy chủ vẫn hoạt động.', {
          stage: 'unsupported_v2',
          reason: 'SYNC_V2_UNSUPPORTED',
          can_retry: true,
        });
      }
      return;
    }
    if (content.act === 'transfer_after_login') {
      if (data.imei === api.getContext().imei && typeof data.temp_key === 'string' && data.temp_key.length <= 1024 && state !== 'done') {
        tempKey = data.temp_key;
      }
      return;
    }
    if (state !== 'waiting' || !key || data.public_key !== key.publicKey) return;
    if (content.act === 'user_confirm' && data.pc_name === pcName) {
      if (data.user_action === 0) {
        fail('Bạn đã từ chối đồng bộ trên điện thoại.', { stage: 'failed', reason: 'USER_DECLINED', can_retry: true });
      } else if (data.user_action === 2) {
        fail('Điện thoại đang khôi phục tin nhắn, chưa thể chuyển bản sao.', {
          stage: 'failed',
          reason: 'PHONE_RESTORING',
          can_retry: true,
        });
      } else if ([1, 3].includes(data.user_action)) {
        note('phone_confirmed');
        emitSync('awaiting_phone', 'Đã xác nhận trên điện thoại, đang chờ tạo bản sao tin nhắn…');
        status('đã xác nhận, đang chờ điện thoại tạo bản sao.');
      }
    } else if (content.act === 'transfer_error' && data.pc_name === pcName) {
      if (Number(data.error_code) !== 0 && data.error_code != null) {
        fail('Điện thoại báo lỗi khi tạo bản sao tin nhắn.', {
          stage: 'failed',
          reason: `PHONE_ERROR_${Number(data.error_code)}`,
          can_retry: true,
        });
      } else if (data.status === 2) {
        emitSync('awaiting_phone', 'Đang chờ điện thoại hoạt động để chuyển bản sao…');
        status('đang chờ điện thoại hoạt động để chuyển bản sao.');
      }
    } else if (content.act === 'syncmsg_info') {
      state = 'importing';
      clearTimeout(timer);
      note('backup_received', { has_url: typeof data.url === 'string', has_encrypted_key: typeof data.encrypted_key === 'string' });
      try {
        const transfer = {
          version: 1,
          account,
          receivedAt: Date.now(),
          privateKey: key.privateKey,
          data: Object.fromEntries(
            ['public_key', 'uid', 'url', 'checksum_code', 'checksum', 'db_info', 'encrypted_key']
              .filter((k) => data[k] !== undefined)
              .map((k) => [k, data[k]])
          ),
        };
        if (Buffer.byteLength(JSON.stringify(transfer)) > 128 * 1024) throw new Error('Transfer metadata limit');
        await savePending?.(transfer);
        pendingTransfer = transfer;
        if (!closed) await importTransfer(transfer);
      } catch {
        note('import_failed', { reason: 'SESSION_SAVE' });
        fail('Chưa lưu được lượt chuyển an toàn (SESSION_SAVE).', {
          stage: 'failed',
          reason: 'SESSION_SAVE',
          can_retry: true,
        });
      }
    }
  }

  async function frame(buffer, cipherKey) {
    if (
      closed ||
      !Buffer.isBuffer(buffer) ||
      buffer.length < 5 ||
      buffer.length > 8 * 1024 * 1024 ||
      buffer[0] !== 1 ||
      ![601, 603].includes(buffer.readUInt16LE(1)) ||
      buffer[3] !== 0
    ) {
      return;
    }
    try {
      const decoded = await decodeEventData(JSON.parse(buffer.subarray(4).toString()), cipherKey);
      for (const item of decoded?.data?.controls || []) await control(item?.content);
    } catch {
      note('decode_error');
    }
  }

  function enqueue(buffer) {
    if (
      closed ||
      ['done', 'importing'].includes(state) ||
      !Buffer.isBuffer(buffer) ||
      buffer.length < 5 ||
      buffer.length > 8 * 1024 * 1024 ||
      buffer[0] !== 1 ||
      ![601, 603].includes(buffer.readUInt16LE(1)) ||
      buffer[3] !== 0
    ) {
      return;
    }
    // Capture cipherKey eagerly at arrival so reconnects or start() latency never corrupt decoding.
    const capturedKey = listener.cipherKey;
    controlChain = controlChain.then(() => frame(buffer, capturedKey)).catch(() => {});
  }

  function observe() {
    if (socket === listener.ws) return;
    socket?.off('message', enqueue);
    socket = listener.ws;
    socket?.on('message', enqueue);
  }

  function onKey() {
    observe();
    const work = start(false);
    startChain = startChain.then(() => work).catch(() => {});
  }

  listener.on('connected', observe);
  listener.on('cipher_key', onKey);
  observe();

  return {
    archive: () => archive,
    pending: () => !['idle', 'done'].includes(state),
    idle: async () => {
      for (;;) {
        const s = startChain;
        const c = controlChain;
        await Promise.all([s, c]);
        if (s === startChain && c === controlChain) break;
      }
      await note.flush?.();
    },
    async retry({ repair = false } = {}) {
      observe();
      if (closed) return false;
      if (archive) {
        emitSync('ready', 'Lịch sử điện thoại đã sẵn sàng trên máy.', { can_retry: false });
        return false;
      }
      if (state === 'idle') {
        emitSync('preparing', 'Zalo đang khởi tạo kênh kết nối; hãy thử lại sau giây lát.', {
          reason: 'NOT_READY',
          can_retry: true,
        });
        return false;
      }
      if (startPending || state !== 'done') {
        emitSync(state === 'importing' ? 'downloading' : 'awaiting_phone', 'Đang có lượt đồng bộ điện thoại đang chạy, vui lòng chờ.', {
          can_retry: false,
        });
        return false;
      }
      if (!listener.ws) {
        emitSync('failed', 'Zalo chưa kết nối WebSocket nên chưa thể yêu cầu đồng bộ điện thoại.', {
          reason: 'OFFLINE',
          can_retry: true,
        });
        status('chưa kết nối WebSocket; hãy đợi Zalo kết nối lại rồi thử đồng bộ điện thoại.');
        return false;
      }
      if (retried && !repair) {
        emitSync('failed', 'Phiên này đã thử sửa đồng bộ điện thoại rồi.', {
          reason: 'ALREADY_RETRIED',
          can_retry: true,
        });
        return false;
      }
      retried = true;
      note('retry_requested');
      await importer?.close().catch(() => {});
      attempted = false;
      const work = start(true);
      startChain = startChain.then(() => work).catch(() => {});
      await work;
      return true;
    },
    async openThread(id, type) {
      selected = { id, type };
      if (!archive || closed) return;
      try {
        const page = await archive.page({ thread_id: id, thread_type: type, before: Date.now() + CLOCK_SKEW_MS, limit: 100 });
        if (!closed) {
          for (const message of page?.messages || []) receive(message);
        }
      } catch {
        status('chưa đọc được thêm lịch sử điện thoại cho hội thoại này; vẫn giữ tin hiện có.');
      }
    },
    async close() {
      closed = true;
      state = 'done';
      clearTimeout(timer);
      key = undefined;
      listener.off('connected', observe);
      listener.off('cipher_key', onKey);
      socket?.off('message', enqueue);
      archive?.close();
      await importer?.close().catch(() => {});
      note('closed');
      await note.flush?.();
    },
  };
}
