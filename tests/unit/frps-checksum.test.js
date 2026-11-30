'use strict';
/* frps 下载校验和：parseChecksum 解析官方 frp_<ver>_checksums.txt，
 * mirrorPrefix 只放行 https 镜像。校验和是供应链防线，错了会拒掉合法下载。 */
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const frps = require('../../src/main/frpsBinary');

test('parseChecksum：从 checksums.txt 里取到对应文件的 sha256', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'frp-sums-'));
  const file = path.join(dir, 'checksums.txt');
  const sum = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855';
  fs.writeFileSync(file, [
    'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  frp_0.61.0_linux_arm64.tar.gz',
    `${sum}  frp_0.61.0_linux_amd64.tar.gz`,
  ].join('\n'));
  try {
    assert.equal(frps.parseChecksum(file, 'frp_0.61.0_linux_amd64.tar.gz'), sum);
    assert.equal(frps.parseChecksum(file, 'missing.tar.gz'), '');
    assert.equal(frps.parseChecksum(path.join(dir, 'nope.txt'), 'x'), '');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('mirrorPrefix：只放行 https，非 https 一律当没配置', () => {
  const prev = process.env.FRP_DOWNLOAD_MIRROR;
  try {
    process.env.FRP_DOWNLOAD_MIRROR = 'https://ghproxy.net/';
    assert.equal(frps.mirrorPrefix(), 'https://ghproxy.net');
    process.env.FRP_DOWNLOAD_MIRROR = 'http://evil.example/';
    assert.equal(frps.mirrorPrefix(), '');
    process.env.FRP_DOWNLOAD_MIRROR = 'ftp://evil.example';
    assert.equal(frps.mirrorPrefix(), '');
    delete process.env.FRP_DOWNLOAD_MIRROR;
    assert.equal(frps.mirrorPrefix(), '');
  } finally {
    if (prev === undefined) delete process.env.FRP_DOWNLOAD_MIRROR;
    else process.env.FRP_DOWNLOAD_MIRROR = prev;
  }
});
