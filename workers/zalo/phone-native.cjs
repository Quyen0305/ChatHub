'use strict';
// Run under Node x64 (for N-API x64 addon) or installed Zalo's runtime; never require Zalo's app bundle.
const crypto = require('node:crypto');
const path = require('node:path');
const readline = require('node:readline');

const addonCache = new Map();
function loadAddon(addonPath) {
  let addon = addonCache.get(addonPath);
  if (!addon) {
    addon = require(addonPath);
    addonCache.set(addonPath, addon);
  }
  return addon;
}

function executeRequest(request) {
  const addon = loadAddon(request.addon);
  if (request.op === 'probe') {
    if (
      typeof addon.decompressAndDecryptDb !== 'function' ||
      typeof addon.decompressAndDecryptDb_V2 !== 'function' ||
      typeof addon.parseBinNet !== 'function'
    ) {
      throw new Error('Incompatible addon');
    }
    return { ok: true };
  }
  if (request.op === 'decode') {
    const key = crypto.privateDecrypt(
      { key: request.privateKey, padding: crypto.constants.RSA_PKCS1_PADDING },
      Buffer.from(request.encryptedKey, 'base64')
    );
    let result;
    try {
      result =
        request.format === 1
          ? addon.decompressAndDecryptDb_V2(
              request.input,
              path.join(request.output, path.sep),
              key.toString('hex').toUpperCase(),
              () => {}
            )
          : addon.decompressAndDecryptDb(request.input, request.output, key.toString('base64'));
    } finally {
      key.fill(0);
    }
    if (result?.result !== 0) throw new Error('Native decoder rejected archive');
    return { ok: true };
  }
  if (request.op === 'parse') {
    return (Array.isArray(request.blobs) ? request.blobs : []).map((blob) => {
      if (!blob) return null;
      try {
        return addon.parseBinNet(Buffer.from(blob, 'base64'));
      } catch {
        return null;
      }
    });
  }
  throw new Error('Unknown native operation');
}

if (process.argv.includes('--pool')) {
  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  rl.on('line', (line) => {
    if (!line || line.length > 32 * 1024 * 1024) return;
    let id = null;
    try {
      const request = JSON.parse(line);
      id = request?.id ?? null;
      const result = executeRequest(request);
      process.stdout.write('\nCHATHUB_NATIVE:' + JSON.stringify({ id, ok: true, result }) + '\n');
    } catch {
      process.stdout.write('\nCHATHUB_NATIVE:' + JSON.stringify({ id, ok: false }) + '\n');
    }
  });
  rl.on('close', () => process.exit(0));
} else {
  let input = '';
  process.stdin.setEncoding('utf8');
  process.stdin.on('data', (chunk) => {
    input += chunk;
    if (input.length > 32 * 1024 * 1024) process.exit(2);
  });
  process.stdin.on('end', () => {
    try {
      const result = executeRequest(JSON.parse(input));
      // Native code writes arbitrary stdout. Parent accepts this unique framed line only.
      process.stdout.write('\nCHATHUB_NATIVE:' + JSON.stringify(result) + '\n');
    } catch {
      process.stdout.write('\nCHATHUB_NATIVE:{"ok":false}\n');
      process.exitCode = 1;
    }
  });
}
