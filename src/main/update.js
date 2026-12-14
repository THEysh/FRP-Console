'use strict';

const { app } = require('electron');

/*
 * 自动更新（electron-updater + NSIS 安装包）
 *
 * 边界：
 *  - 只有「安装版」能自动更新。便携版更新不了自己正在运行的 exe，
 *    开发模式没有 app-update.yml，两者都只回报原因，不发起网络请求。
 *  - 不做启动时自动检查：这个程序对外承诺过「不主动往外发包」，
 *    检查更新由用户点按钮触发（README「安全说明」一节）。
 *  - 下载完不立即安装：等用户点「重启并安装」，避免把正在用的隧道掐掉。
 *
 * 更新源来自 electron-builder 打包时生成的 resources/app-update.yml
 * （package.json 的 build.publish），不需要在这里写 owner/repo。
 */

const RELEASE_PAGE = 'https://github.com/THEysh/FRP-Console/releases/latest';
/* 国内加速更新源（雨云对象存储，仅作加速；桶过期/超流/不可达时自动无感回落到 GitHub 官方源）。 */
const MIRROR_FEED_URL = 'https://frp-console.cn-nb1.rains3.com/releases';
const MIRROR_FEED = { provider: 'generic', url: MIRROR_FEED_URL };
const GITHUB_FEED = { provider: 'github', owner: 'THEysh', repo: 'FRP-Console' };
const MIRROR_CHECK_TIMEOUT_MS = 6000;
/* 检查更新的超时上限：超过就按网络失败处理，别让界面一直转圈 */
const CHECK_TIMEOUT_MS = 20000;

let autoUpdater = null;
let initialized = false;
let onStatus = () => {};
let beforeInstall = async () => {};
/* 已确认存在的新版本号。download() 只认这个，而不是 status.state——
 * 否则一次“检查失败”的 error 也会让界面放行下载，downloadUpdate() 拿不到
 * updateInfo 只会抛更难懂的错误。 */
let availableVersion = '';
let activeSource = 'mirror'; // 'mirror' | 'github'
let suppressError = false;
/* 防止下载进度条在分片/差量更新并发回报时出现瞬间回退；当差量回退到全量下载导致 total 明显变大时重置。 */
let downloadHighPercent = 0;
let downloadLastTotal = 0;

let status = {
  state: 'idle',
  supported: false,
  reason: '',
  currentVersion: '',
  version: '',
  source: '',
  percent: 0,
  transferred: 0,
  total: 0,
  bytesPerSecond: 0,
  message: '',
  checkedAt: 0,
  releaseUrl: RELEASE_PAGE,
};

function snapshot() {
  return { ...status, currentVersion: app.getVersion() };
}

function emit(patch) {
  status = { ...status, ...patch };
  try {
    onStatus(snapshot());
  } catch {
    /* 界面没起来时不能把更新流程带崩 */
  }
  return snapshot();
}

/* 为什么这台机器不能自动更新。返回空串表示支持。 */
function unsupportedReason() {
  // 便携版启动时 electron-builder 会注入这两个环境变量
  if (process.env.PORTABLE_EXECUTABLE_DIR || process.env.PORTABLE_EXECUTABLE_FILE) return 'portable';
  if (!app.isPackaged) return 'dev';
  if (process.platform === 'linux' && !process.env.APPIMAGE) return 'linux-pkg';
  if (process.platform === 'darwin') return 'mac-unsigned';
  return '';
}

function reasonText(reason) {
  if (reason === 'portable') return '便携版不支持自动更新，请到 Release 页下载新版本';
  if (reason === 'dev') return '开发模式（未打包）不检查更新';
  if (reason === 'linux-pkg') return '当前为 Linux deb/rpm 包，请到 Release 页下载新版本更新（AppImage 支持应用内更新）';
  if (reason === 'mac-unsigned') return '当前 macOS 版本暂未签名，请到 Release 页下载新版 DMG 手动覆盖安装';
  return '';
}

/* 把底层的异常翻译成用户能照着做的说法。
 * 顺序有讲究：403 的报错里也可能带着 github.com/.../latest.yml 之类的 URL，
 * 限流判断必须排在“缺少 latest.yml”前面，否则会给出错误的处置建议。 */
function explain(error) {
  const text = (error && (error.message || String(error))) || '未知错误';
  if (/403|rate limit|API rate/i.test(text)) {
    return 'GitHub 接口限流了（未登录请求每小时有限额），过一会儿再试';
  }
  if (/latest\.yml|is not found|404/i.test(text)) {
    return '更新源缺少 latest.yml：发布时要把 latest.yml 和 .blockmap 一起挂到 Release';
  }
  if (/ENOTFOUND|ETIMEDOUT|ECONNREFUSED|ECONNRESET|EAI_AGAIN|socket hang up|net::/i.test(text)) {
    return '连不上更新服务器（GitHub），检查网络或代理后重试';
  }
  if (/sha512|checksum|integrity/i.test(text)) {
    return '更新包校验失败：下载被中断或文件被替换，请重新下载';
  }
  return text;
}

function humanSize(bytes) {
  const n = Number(bytes) || 0;
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(0)} KB`;
  return `${n} B`;
}

function init({ onStatus: statusCallback, beforeInstall: hook } = {}) {
  if (typeof statusCallback === 'function') onStatus = statusCallback;
  if (typeof hook === 'function') beforeInstall = hook;
  if (initialized) return snapshot();
  initialized = true;

  const reason = unsupportedReason();
  if (reason) {
    return emit({ state: 'unsupported', supported: false, reason, message: reasonText(reason) });
  }

  try {
    ({ autoUpdater } = require('electron-updater'));
  } catch (e) {
    return emit({ state: 'error', supported: false, reason: 'module', message: `加载更新模块失败：${explain(e)}` });
  }

  autoUpdater.autoDownload = false;
  autoUpdater.autoInstallOnAppQuit = false;
  autoUpdater.autoRunAppAfterInstall = true;
  autoUpdater.allowPrerelease = false;
  autoUpdater.allowDowngrade = false;
  // 交给统一日志，别让 electron-updater 往控制台刷一堆没人看的东西
  autoUpdater.logger = {
    info: (m) => console.log(`[update] ${m}`),
    warn: (m) => console.log(`[update] ${m}`),
    error: (m) => console.log(`[update] ${m}`),
    debug: () => {},
  };

  autoUpdater.on('checking-for-update', () => {
    downloadHighPercent = 0;
    downloadLastTotal = 0;
    emit({ state: 'checking', message: '正在检查更新…', percent: 0 });
  });
  autoUpdater.on('update-available', (info) => {
    availableVersion = (info && info.version) || '';
    downloadHighPercent = 0;
    downloadLastTotal = 0;
    const srcLabel = activeSource === 'mirror' ? '国内加速源' : 'GitHub 官方源';
    emit({
      state: 'available',
      supported: true,
      reason: '',
      version: availableVersion,
      source: srcLabel,
      percent: 0,
      checkedAt: Date.now(),
      message: `发现新版本 v${availableVersion}（${srcLabel}）`,
    });
  });
  autoUpdater.on('update-not-available', (info) => {
    availableVersion = '';
    const srcLabel = activeSource === 'mirror' ? '国内加速源' : 'GitHub 官方源';
    emit({
      state: 'uptodate',
      supported: true,
      reason: '',
      version: (info && info.version) || app.getVersion(),
      source: srcLabel,
      checkedAt: Date.now(),
      message: '已是最新版本',
    });
  });
  autoUpdater.on('download-progress', (p) => {
    const rawPercent = Math.max(0, Math.min(100, Math.round((p && p.percent) || 0)));
    const total = (p && p.total) || 0;
    let switchedToFull = false;
    // 差量更新失败回退到全量安装包时 total 会突然增大，此时允许进度重新从新包比例起步并明确提示
    if (downloadLastTotal > 0 && total > downloadLastTotal * 1.25) {
      downloadHighPercent = 0;
      switchedToFull = true;
    }
    if (total > 0) downloadLastTotal = total;
    const percent = Math.max(downloadHighPercent, rawPercent);
    downloadHighPercent = percent;
    emit({
      state: 'downloading',
      percent,
      transferred: (p && p.transferred) || 0,
      total,
      bytesPerSecond: (p && p.bytesPerSecond) || 0,
      message: `${switchedToFull ? '已切换完整包下载' : '正在下载'} ${percent}%（${humanSize(p && p.transferred)} / ${humanSize(total)}）`,
    });
  });
  autoUpdater.on('update-downloaded', (info) => {
    downloadHighPercent = 100;
    emit({
      state: 'ready',
      version: (info && info.version) || status.version,
      percent: 100,
      message: `v${(info && info.version) || status.version} 已下载完成，重启后安装`,
    });
  });
  autoUpdater.on('error', (e) => {
    downloadHighPercent = 0;
    downloadLastTotal = 0;
    if (suppressError) return;
    emit({ state: 'error', message: explain(e) });
  });

  return emit({ state: 'idle', supported: true, reason: '', message: '尚未检查更新' });
}

function runCheckWithTimeout(timeoutMs) {
  let timer = null;
  return Promise.race([
    autoUpdater.checkForUpdates(),
    new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error('ETIMEDOUT')), timeoutMs);
      if (timer.unref) timer.unref();
    }),
  ]).finally(() => {
    if (timer) clearTimeout(timer);
  });
}

async function check() {
  if (!initialized) init();
  if (!status.supported) return snapshot();
  if (status.state === 'checking' || status.state === 'downloading') return snapshot();
  emit({ state: 'checking', message: '正在检查更新…', percent: 0 });

  /* 第一优先：雨云对象存储国内加速源（6 秒短超时）；
   * - 若发现新版本（available），直接使用国内加速源；
   * - 若返回「已是最新」（uptodate），再静默向 GitHub 官方源对账一次（6 秒短超时），
   *   防止雨云某次同步失败或桶停更导致用户永远收不到新版本；
   * - 若雨云不可达（桶过期/超流/超时），自动回落到 GitHub 官方源。 */
  let mirrorState = '';
  try {
    activeSource = 'mirror';
    suppressError = true;
    autoUpdater.setFeedURL(MIRROR_FEED);
    await runCheckWithTimeout(MIRROR_CHECK_TIMEOUT_MS);
    mirrorState = status.state;
  } catch (e) {
    console.log(`[update] 国内加速源检查失败，将回落到 GitHub 官方源：${(e && e.message) || e}`);
  } finally {
    suppressError = false;
  }
  if (mirrorState === 'available') return snapshot();

  if (mirrorState === 'uptodate') {
    const mirrorSnap = snapshot();
    try {
      activeSource = 'github';
      suppressError = true;
      autoUpdater.setFeedURL(GITHUB_FEED);
      await runCheckWithTimeout(MIRROR_CHECK_TIMEOUT_MS);
      if (status.state === 'available') return snapshot();
    } catch (e) {
      console.log(`[update] GitHub 官方源对账未完成（保留国内源结果）：${(e && e.message) || e}`);
    } finally {
      suppressError = false;
    }
    activeSource = 'mirror';
    return emit({
      state: 'uptodate',
      version: mirrorSnap.version,
      source: mirrorSnap.source || '国内加速源',
      checkedAt: Date.now(),
      message: '已是最新版本',
    });
  }

  emit({ state: 'checking', message: '国内加速源不可用，正在切换 GitHub 官方源检查…', percent: 0 });
  try {
    activeSource = 'github';
    autoUpdater.setFeedURL(GITHUB_FEED);
    await runCheckWithTimeout(CHECK_TIMEOUT_MS);
  } catch (e) {
    emit({ state: 'error', message: explain(e) });
  }
  return snapshot();
}

async function download() {
  if (!initialized) init();
  if (!status.supported) return snapshot();
  // 只认“确认过的新版本”：检查失败留下的 error 不该放行下载
  if (!availableVersion || status.state === 'downloading') return snapshot();
  const srcLabel = activeSource === 'mirror' ? '国内加速源' : 'GitHub 官方源';
  emit({ state: 'downloading', percent: 0, message: `正在连接${srcLabel}…` });
  if (activeSource === 'mirror') {
    let mirrorErr = null;
    try {
      suppressError = true;
      await autoUpdater.downloadUpdate();
      return snapshot();
    } catch (e) {
      mirrorErr = e;
      console.log(`[update] 国内加速源下载失败，自动切换 GitHub 官方源重试：${(e && e.message) || e}`);
    } finally {
      suppressError = false;
    }
    if (mirrorErr) {
      downloadHighPercent = 0;
      downloadLastTotal = 0;
      emit({ state: 'downloading', percent: 0, source: 'GitHub 官方源', message: '国内加速源下载中断，正在切换 GitHub 官方源重试…' });
      try {
        activeSource = 'github';
        autoUpdater.setFeedURL(GITHUB_FEED);
        await runCheckWithTimeout(CHECK_TIMEOUT_MS);
        if (!availableVersion) return snapshot();
        await autoUpdater.downloadUpdate();
      } catch (e) {
        emit({ state: 'error', message: explain(e) });
      }
      return snapshot();
    }
  }
  try {
    await autoUpdater.downloadUpdate();
  } catch (e) {
    emit({ state: 'error', message: explain(e) });
  }
  return snapshot();
}

async function install() {
  if (!initialized) init();
  if (!status.supported) return { ok: false, error: reasonText(status.reason) || '当前版本不支持自动更新' };
  if (status.state !== 'ready') return { ok: false, error: '更新包还没下载完成' };
  try {
    await beforeInstall();
  } catch {
    /* 收尾失败也要继续装：安装器自己会 taskkill 掉本进程 */
  }
  // 先让 IPC 把响应发回渲染层，再退出——否则界面只会看到“连接中断”
  setImmediate(() => {
    try {
      autoUpdater.quitAndInstall(true, true);
    } catch (e) {
      emit({ state: 'error', message: explain(e) });
    }
  });
  return { ok: true };
}

module.exports = { init, check, download, install, snapshot };
