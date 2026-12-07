'use strict';

/*
 * 打包前拉取 linux-amd64 与 linux-arm64 两份官方 frps 二进制，
 * 校验官方 SHA-256 后 gzip 压缩为 vendor/frps/linux-<arch>/frps.gz（合计约 12.5 MB），
 * 由 electron-builder 的 extraResources 打进三端安装包（安装后位于 resources/frps/linux-<arch>/frps.gz）。
 *
 * 部署到 Linux 服务器时直接 SFTP 上传 .gz 并在远端 gzip -dc 解压，
 * 让国内无代理用户首次初始化服务器彻底离线、0 外部下载依赖。
 */

const fs = require('node:fs');
const path = require('node:path');
const https = require('node:https');
const zlib = require('node:zlib');
const crypto = require('node:crypto');

const FRP_VERSION = '0.61.0';
const MIRROR_PREFIXES = ['https://ghfast.top/', 'https://ghproxy.net/', 'https://gh-proxy.com/'];

const ARCH_TARGETS = {
  amd64: {
    archive: `frp_${FRP_VERSION}_linux_amd64.tar.gz`,
    sha256: '720a9fe2a3299346572544909a78c023344c88bde13c55b921e298e8c5ded21f',
  },
  arm64: {
    archive: `frp_${FRP_VERSION}_linux_arm64.tar.gz`,
    sha256: '8d54b8faae5df02268bd784f78a155494893c6eb00070a185022198c1997ec7f',
  },
};

const root = path.join(__dirname, '..');
const outBase = path.join(root, 'vendor', 'frps');
const force = process.argv.includes('--force');

function downloadBuffer(url, redirects = 0) {
  return new Promise((resolve, reject) => {
    if (redirects > 5) return reject(new Error('重定向次数过多'));
    const req = https.get(url, { headers: { 'User-Agent': 'FRP-Console-Build' }, timeout: 60000 }, (res) => {
      const status = res.statusCode || 0;
      if (status >= 300 && status < 400 && res.headers.location) {
        res.resume();
        return downloadBuffer(new URL(res.headers.location, url).toString(), redirects + 1).then(resolve, reject);
      }
      if (status !== 200) {
        res.resume();
        return reject(new Error(`HTTP ${status}: ${url}`));
      }
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () => resolve(Buffer.concat(chunks)));
      res.on('error', reject);
    });
    req.on('timeout', () => req.destroy(new Error(`下载超时: ${url}`)));
    req.on('error', reject);
  });
}

function extractFrpsFromTarGz(buffer) {
  const tar = zlib.gunzipSync(buffer);
  let offset = 0;
  while (offset + 512 <= tar.length) {
    const header = tar.subarray(offset, offset + 512);
    if (header.every((b) => b === 0)) break;
    const name = header.subarray(0, 100).toString('utf8').replace(/\0[\s\S]*$/, '');
    const prefix = header.subarray(345, 500).toString('utf8').replace(/\0[\s\S]*$/, '');
    const full = prefix ? `${prefix}/${name}` : name;
    const sizeText = header.subarray(124, 136).toString('utf8').replace(/\0[\s\S]*$/, '').trim();
    const size = parseInt(sizeText, 8) || 0;
    const type = String.fromCharCode(header[156] || 48);
    const dataStart = offset + 512;
    if ((type === '0' || type === '\0' || type === '') && path.posix.basename(full) === 'frps') {
      const data = tar.subarray(dataStart, dataStart + size);
      if (data.length !== size) throw new Error('tar.gz 成员长度异常');
      return data;
    }
    offset = dataStart + Math.ceil(size / 512) * 512;
  }
  throw new Error('压缩包里未找到 frps');
}

function isReady(arch) {
  const dir = path.join(outBase, `linux-${arch}`);
  const gz = path.join(dir, 'frps.gz');
  const stamp = path.join(dir, '.frps-version');
  try {
    if (!fs.existsSync(gz) || fs.statSync(gz).size < 2 * 1024 * 1024) return false;
    return fs.existsSync(stamp) && fs.readFileSync(stamp, 'utf8').trim() === `${FRP_VERSION}:${arch}`;
  } catch {
    return false;
  }
}

async function prepareArch(arch) {
  if (!force && isReady(arch)) {
    const sizeMb = (fs.statSync(path.join(outBase, `linux-${arch}`, 'frps.gz')).size / 1048576).toFixed(2);
    console.log(`[frps:linux-${arch}] 已就绪 (${sizeMb} MB)，跳过`);
    return;
  }
  const spec = ARCH_TARGETS[arch];
  const localSrc = path.join(root, 'vendor', 'frp-src', spec.archive);
  let raw = null;
  if (fs.existsSync(localSrc)) {
    const candidate = fs.readFileSync(localSrc);
    if (crypto.createHash('sha256').update(candidate).digest('hex') === spec.sha256) {
      raw = candidate;
      console.log(`[frps:linux-${arch}] 复用本地归档 ${spec.archive}`);
    }
  }
  if (!raw) {
    const primary = `https://github.com/fatedier/frp/releases/download/v${FRP_VERSION}/${spec.archive}`;
    const envMirror = String(process.env.FRP_DOWNLOAD_MIRROR || '').trim().replace(/\/+$/, '');
    const urls = [
      ...(envMirror && envMirror.startsWith('https://') ? [`${envMirror}/${primary}`] : []),
      primary,
      ...MIRROR_PREFIXES.map((m) => `${m}${primary}`),
    ];
    let lastErr = null;
    for (const u of urls) {
      try {
        console.log(`[frps:linux-${arch}] 下载 ${u}`);
        const buf = await downloadBuffer(u);
        const hash = crypto.createHash('sha256').update(buf).digest('hex');
        if (hash !== spec.sha256) {
          throw new Error(`SHA-256 不匹配（期望 ${spec.sha256}，实际 ${hash}）`);
        }
        raw = buf;
        break;
      } catch (e) {
        lastErr = e;
        console.warn(`[frps:linux-${arch}] 源失败：${e.message}`);
      }
    }
    if (!raw) throw lastErr || new Error(`无法获取 ${spec.archive}`);
  }

  const frpsBin = extractFrpsFromTarGz(raw);
  const gz = zlib.gzipSync(frpsBin, { level: 9 });
  const dir = path.join(outBase, `linux-${arch}`);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, 'frps.gz'), gz);
  fs.writeFileSync(path.join(dir, '.frps-version'), `${FRP_VERSION}:${arch}\n`, 'utf8');
  console.log(`[frps:linux-${arch}] 已生成 frps.gz (${(gz.length / 1048576).toFixed(2)} MB)`);
}

async function main() {
  for (const arch of Object.keys(ARCH_TARGETS)) {
    await prepareArch(arch);
  }
}

main().catch((err) => {
  console.error('[frps] 准备失败：', err && err.message ? err.message : err);
  process.exit(1);
});
