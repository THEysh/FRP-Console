'use strict';

/*
 * 打包前把目标平台的 frpc 二进制取到 vendor/frpc/，由 electron-builder 的 extraResources
 * 打进安装包（安装后位于 <安装目录>/resources/frpc/frpc[.exe]）。
 *
 * 支持参数：
 *   --platform=<win32|linux|darwin>  目标平台（默认当前宿主机）
 *   --arch=<x64|arm64>               目标架构（默认当前宿主机）
 *   --force                          即使已存在也重新准备
 */

const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const https = require('node:https');
const crypto = require('node:crypto');
const { execFileSync } = require('node:child_process');

const FRP_VERSION = '0.61.0';
const MIRROR = (process.env.FRP_DOWNLOAD_MIRROR || '').trim();
const MIRROR_PREFIXES = ['https://ghfast.top/', 'https://ghproxy.net/', 'https://gh-proxy.com/'];

/* 官方 frp_sha256_checksums.txt (v0.61.0) 锁定校验和。
 * 走第三方镜像下载时同样必须严格比对 sha256，不符即拒绝落盘。 */
const TARGETS = {
  'win32-x64': {
    archive: `frp_${FRP_VERSION}_windows_amd64.zip`,
    sha256: 'ab7ae0633df538b35d0490212eabfd6d3a0051e9e446ae0053c9f63921a8c46e',
    binName: 'frpc.exe',
    isZip: true,
  },
  'win32-arm64': {
    archive: `frp_${FRP_VERSION}_windows_arm64.zip`,
    sha256: '939f3f3c78be9221a9bc3a2380c1168fb5797ba66504d7188890bf93838ee6d5',
    binName: 'frpc.exe',
    isZip: true,
  },
  'linux-x64': {
    archive: `frp_${FRP_VERSION}_linux_amd64.tar.gz`,
    sha256: '720a9fe2a3299346572544909a78c023344c88bde13c55b921e298e8c5ded21f',
    binName: 'frpc',
    isZip: false,
  },
  'linux-arm64': {
    archive: `frp_${FRP_VERSION}_linux_arm64.tar.gz`,
    sha256: '8d54b8faae5df02268bd784f78a155494893c6eb00070a185022198c1997ec7f',
    binName: 'frpc',
    isZip: false,
  },
  'darwin-x64': {
    archive: `frp_${FRP_VERSION}_darwin_amd64.tar.gz`,
    sha256: '731bab6f15ac2dcfc63d9b3c2040ee68c465f8520c5369a8a6f37c467568280b',
    binName: 'frpc',
    isZip: false,
  },
  'darwin-arm64': {
    archive: `frp_${FRP_VERSION}_darwin_arm64.tar.gz`,
    sha256: 'dafa23f2424ec1926f689a4d36d37e6e5b0050858755d2977a9e6171e1c8fb25',
    binName: 'frpc',
    isZip: false,
  },
};

function readArg(flag, fallback) {
  const prefix = `--${flag}=`;
  const hit = process.argv.find((a) => a.startsWith(prefix));
  if (hit) return hit.slice(prefix.length).trim();
  const idx = process.argv.indexOf(`--${flag}`);
  if (idx >= 0 && process.argv[idx + 1]) return String(process.argv[idx + 1]).trim();
  return fallback;
}

const targetPlatform = readArg('platform', process.platform);
const targetArch = readArg('arch', process.arch);
const targetKey = `${targetPlatform}-${targetArch}`;
const spec = TARGETS[targetKey];
if (!spec) {
  console.error(`[frpc] 不支持的目标平台/架构：${targetKey}（可选：${Object.keys(TARGETS).join(', ')}）`);
  process.exit(1);
}

const URL_PRIMARY = `https://github.com/fatedier/frp/releases/download/v${FRP_VERSION}/${spec.archive}`;
const root = path.join(__dirname, '..');
const outDir = path.join(root, 'vendor', 'frpc');
const outFile = path.join(outDir, spec.binName);
const stampFile = path.join(outDir, '.frpc-target');
const BUNDLED_ARCHIVE = path.join(root, 'vendor', 'frp-src', spec.archive);
const force = process.argv.includes('--force');

function existsMatching(file) {
  try {
    if (!fs.statSync(file).isFile() || fs.statSync(file).size < 5 * 1024 * 1024) return false;
    if (!fs.existsSync(stampFile)) return targetKey === 'win32-x64' && spec.binName === 'frpc.exe';
    return fs.readFileSync(stampFile, 'utf8').trim() === `${FRP_VERSION}:${targetKey}`;
  } catch {
    return false;
  }
}

function log(message) {
  console.log(`[frpc:${targetKey}] ${message}`);
}

function sha256(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

function download(url, target, redirects = 0) {
  return new Promise((resolve, reject) => {
    if (redirects > 5) return reject(new Error('重定向次数过多'));
    const request = https.get(url, { timeout: 60000 }, (response) => {
      const status = response.statusCode || 0;
      if (status >= 300 && status < 400 && response.headers.location) {
        response.resume();
        const next = new URL(response.headers.location, url).toString();
        return download(next, target, redirects + 1).then(resolve, reject);
      }
      if (status !== 200) {
        response.resume();
        return reject(new Error(`HTTP ${status}：${url}`));
      }
      const total = Number(response.headers['content-length'] || 0);
      let received = 0;
      let lastPrint = 0;
      const file = fs.createWriteStream(target);
      response.on('data', (chunk) => {
        received += chunk.length;
        if (total && Date.now() - lastPrint > 800) {
          lastPrint = Date.now();
          log(`下载 ${(received / 1024 / 1024).toFixed(1)} / ${(total / 1024 / 1024).toFixed(1)} MB`);
        }
      });
      response.pipe(file);
      file.on('finish', () => file.close(() => resolve(target)));
      file.on('error', reject);
    });
    request.on('timeout', () => request.destroy(new Error('下载超时')));
    request.on('error', reject);
  });
}

function extract(archivePath, destDir) {
  fs.mkdirSync(destDir, { recursive: true });
  if (spec.isZip) {
    if (process.platform === 'win32') {
      const esc = (p) => String(p).replace(/'/g, "''");
      // 优先用 .NET ZipFile（与原 CI 确定性流程一致，不依赖 Expand-Archive / tar 的环境差异）
      try {
        execFileSync('powershell.exe', [
          '-NoProfile', '-NonInteractive', '-Command',
          `Add-Type -AssemblyName System.IO.Compression.FileSystem; [System.IO.Compression.ZipFile]::ExtractToDirectory('${esc(archivePath)}', '${esc(destDir)}')`,
        ], { stdio: 'inherit' });
        return;
      } catch (e) {
        log(`.NET ZipFile 解压失败（${e.message}），改用 Expand-Archive`);
      }
      execFileSync('powershell.exe', [
        '-NoProfile', '-NonInteractive', '-Command',
        `Expand-Archive -LiteralPath '${esc(archivePath)}' -DestinationPath '${esc(destDir)}' -Force`,
      ], { stdio: 'inherit' });
      return;
    }
    execFileSync('unzip', ['-oq', archivePath, '-d', destDir], { stdio: 'inherit' });
    return;
  }
  const tarArgs = process.platform === 'win32'
    ? ['--force-local', '-xzf', archivePath, '-C', destDir]
    : ['-xzf', archivePath, '-C', destDir];
  execFileSync('tar', tarArgs, { stdio: 'inherit' });
}

function findFrpc(dir) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      const hit = findFrpc(full);
      if (hit) return hit;
    } else if (entry.name.toLowerCase() === spec.binName) {
      return full;
    }
  }
  return '';
}

function unpackAndInstall(work, archivePath) {
  log('解压…');
  const unpacked = path.join(work, 'unpacked');
  extract(archivePath, unpacked);
  const found = findFrpc(unpacked);
  if (!found) throw new Error(`压缩包里没找到 ${spec.binName}：${unpacked}`);

  fs.mkdirSync(outDir, { recursive: true });
  // 清理异平台残留二进制，防止 extraResources 把另一平台的 frpc 一起打进包
  for (const name of ['frpc', 'frpc.exe']) {
    if (name !== spec.binName) {
      try { fs.rmSync(path.join(outDir, name), { force: true }); } catch { /* ignore */ }
    }
  }
  fs.copyFileSync(found, outFile);
  if (!spec.isZip) {
    try { fs.chmodSync(outFile, 0o755); } catch { /* ignore on win32 */ }
  }
  const binSize = fs.statSync(outFile).size;
  if (binSize < 5 * 1024 * 1024) throw new Error(`解压出的 ${spec.binName} 大小异常：${binSize} 字节`);
  fs.writeFileSync(stampFile, `${FRP_VERSION}:${targetKey}\n`, 'utf8');
  log(`完成：${path.relative(root, outFile)}（${(binSize / 1024 / 1024).toFixed(1)} MB）`);

  try {
    fs.rmSync(work, { recursive: true, force: true });
  } catch {
    /* 临时目录清不掉不影响结果 */
  }
}

(async () => {
  if (existsMatching(outFile) && !force) {
    log(`已存在，跳过：${path.relative(root, outFile)}（${(fs.statSync(outFile).size / 1024 / 1024).toFixed(1)} MB）`);
    return;
  }

  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'frpc-fetch-'));
  const archivePath = path.join(work, spec.archive);

  if (fs.existsSync(BUNDLED_ARCHIVE)) {
    const digest = sha256(BUNDLED_ARCHIVE);
    if (digest !== spec.sha256) {
      throw new Error(`仓库自带的 ${path.relative(root, BUNDLED_ARCHIVE)} 校验失败（${digest}），请重新放置官方压缩包`);
    }
    log(`使用仓库自带压缩包：${path.relative(root, BUNDLED_ARCHIVE)}（sha256 校验通过）`);
    fs.copyFileSync(BUNDLED_ARCHIVE, archivePath);
    unpackAndInstall(work, archivePath);
    return;
  }

  const urls = [
    URL_PRIMARY,
    MIRROR ? `${MIRROR.replace(/\/$/, '')}/${URL_PRIMARY}` : '',
    ...MIRROR_PREFIXES.map((prefix) => `${prefix}${URL_PRIMARY}`),
  ].filter(Boolean);

  let lastError = null;
  const verifyArchive = () => {
    const digest = sha256(archivePath);
    if (digest !== spec.sha256) return { ok: false, error: `sha256 不匹配：${digest}` };
    return { ok: true };
  };

  outer: for (const url of urls) {
    for (let attempt = 1; attempt <= 5; attempt += 1) {
      try {
        log(`下载 ${url}${attempt > 1 ? `（第 ${attempt} 次尝试）` : ''}`);
        await download(url, archivePath);
        const verdict = verifyArchive();
        if (!verdict.ok) throw new Error(verdict.error);
        lastError = null;
        break outer;
      } catch (e) {
        lastError = e;
        log(`失败：${e.message}`);
        try { fs.rmSync(archivePath, { force: true }); } catch { /* ignore */ }
        if (attempt < 5) await new Promise((r) => setTimeout(r, Math.min(24, attempt * 3) * 1000));
      }
    }
  }

  if (lastError) {
    log('node 下载全部失败，改用系统 curl 再试一轮');
    const curlBins = process.platform === 'win32' ? ['curl.exe', 'curl'] : ['curl'];
    for (const url of urls) {
      for (const bin of curlBins) {
        try {
          log(`curl 下载 ${url}`);
          execFileSync(bin, ['-fsSL', '--retry', '3', '--retry-delay', '3', '--max-time', '300', '-o', archivePath, url], {
            stdio: ['ignore', 'ignore', 'pipe'],
            timeout: 360000,
          });
          const verdict = verifyArchive();
          if (!verdict.ok) throw new Error(verdict.error);
          lastError = null;
          break;
        } catch (e) {
          lastError = e;
          log(`curl 失败（${bin}）：${String((e && e.message) || e).slice(0, 200)}`);
          try { fs.rmSync(archivePath, { force: true }); } catch { /* ignore */ }
        }
      }
      if (!lastError) break;
    }
  }
  if (lastError) {
    throw new Error(
      `下载 ${spec.archive} 失败：${lastError.message}\n` +
      `可以手动下载后把 ${spec.binName} 放到 ${path.relative(root, outFile)}\n` +
      `或设置 FRP_DOWNLOAD_MIRROR=https://ghproxy.net/ 走代理`,
    );
  }

  log(`校验通过（sha256 ${spec.sha256.slice(0, 12)}…）`);
  unpackAndInstall(work, archivePath);
})().catch((error) => {
  console.error(`[frpc] ${error.message}`);
  process.exit(1);
});
