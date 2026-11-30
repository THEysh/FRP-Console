'use strict';
/* 密文库 safeStorage 异步迁移回归（1.2.245）：
 * 同步 API 在 Electron 45 废弃、46 删除，这里锁定「异步 encrypt/decrypt + base64 往返 +
 * has* 只看密文存在」的行为，用有状态的 safeStorage 替身 + 临时 userData 目录隔离。 */
const test = require('node:test');
const assert = require('node:assert/strict');
const os = require('node:os');
const path = require('node:path');
const fs = require('node:fs');
const Module = require('node:module');

let tmpUserData = '';
let settings;
let availFlag = true;

test.before(() => {
  tmpUserData = fs.mkdtempSync(path.join(os.tmpdir(), 'frp-ss-verify-'));
  const originalLoad = Module._load;
  Module._load = function patched(request, parent, isMain) {
    if (request === 'electron') {
      return {
        app: { getPath: () => tmpUserData, getAppPath: () => tmpUserData, getName: () => 'frp-console-test' },
        safeStorage: {
          isAsyncEncryptionAvailable: async () => availFlag,
          encryptStringAsync: async (plain) => Buffer.from(String(plain), 'utf8'),
          decryptStringAsync: async (buf) => ({ result: buf.toString('utf8'), shouldReEncrypt: false }),
        },
      };
    }
    return originalLoad.call(this, request, parent, isMain);
  };
  settings = require('../../src/main/settings');
  Module._load = originalLoad;
});

test.after(() => {
  if (tmpUserData) { try { fs.rmSync(tmpUserData, { recursive: true, force: true }); } catch { /* ignore */ } }
});

test('safeStorage 瞬时不可用时不永久缓存 false，恢复后可正常加密读写', async () => {
  availFlag = false;
  const failSave = await settings.saveServerSecret('srv-retry', 'secret1');
  assert.equal(failSave.ok, false);
  availFlag = true;
  const okSave = await settings.saveServerSecret('srv-retry', 'secret1');
  assert.equal(okSave.ok, true);
  assert.equal(await settings.readServerSecret('srv-retry'), 'secret1');
});

test('服务器密文库：save → has(presence) → read 往返一致', async () => {
  const save = await settings.saveServerSecret('srv-1', '密码p@ss');
  assert.equal(save.ok, true);
  assert.equal(settings.hasServerSecret('srv-1'), true, 'hasServerSecret 只看密文存在');
  assert.equal(await settings.readServerSecret('srv-1'), '密码p@ss');
});

test('连接密文库：conn: 前缀键往返一致', async () => {
  const save = await settings.saveConnectionSecret('conn-1', 'connPass');
  assert.equal(save.ok, true);
  assert.equal(settings.hasConnectionSecret('conn-1'), true);
  assert.equal(await settings.readConnectionSecret('conn-1'), 'connPass');
});

test('Cloudflare token 密文库：往返一致', async () => {
  const save = await settings.saveCloudflareToken('cf-token-123');
  assert.equal(save.ok, true);
  assert.equal(settings.hasCloudflareToken(), true);
  assert.equal(await settings.readCloudflareToken(), 'cf-token-123');
});

test('清除后 presence 立即变 false（缓存随写入同步更新）', async () => {
  await settings.saveServerSecret('srv-x', 'tmp');
  assert.equal(settings.hasServerSecret('srv-x'), true);
  settings.clearServerSecret('srv-x');
  assert.equal(settings.hasServerSecret('srv-x'), false);
});

test('空密码保存等价于清除', async () => {
  await settings.saveServerSecret('srv-y', 'abc');
  assert.equal(settings.hasServerSecret('srv-y'), true);
  await settings.saveServerSecret('srv-y', '');
  assert.equal(settings.hasServerSecret('srv-y'), false);
});
