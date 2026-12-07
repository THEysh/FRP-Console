'use strict';

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const zlib = require('node:zlib');
const { Client } = require('ssh2');
const { parseConfig: frpsParseConfig, summary: frpsSummary } = require('./frpsconfig');
const { stringify: tomlStringify } = require('smol-toml');

/* 从 journalctl 尾巴里挑最能说明问题的那一行：
 * systemd 自己只会写 "Failed with result 'exit-code'."，真正的原因在 frps 那一行
 * （配置解析失败、端口被占、权限不足……）。以前取「最后一条含 error 的行」，
 * 结果永远拿到 systemd 那句，用户看完还是不知道错在哪。 */
function pickFailureLine(logTail) {
  const lines = String(logTail || '')
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);
  if (!lines.length) return '';
  const isDaemon = (l) => /\bfrps\[/.test(l);
  const isCause = (l) => /(unmarshal|invalid|error|cannot|failed to|address already in use|permission denied|no such file|panic)/i.test(l);
  const isSystemdNoise = (l) => /systemd\[\d+\]:/i.test(l);
  const daemonCause = lines.filter((l) => isDaemon(l) && isCause(l)).slice(-1)[0];
  if (daemonCause) return daemonCause;
  const deamonAny = lines.filter(isDaemon).slice(-1)[0];
  if (deamonAny) return deamonAny;
  const anyCause = lines.filter((l) => isCause(l) && !isSystemdNoise(l)).slice(-1)[0];
  if (anyCause) return anyCause;
  const causeOnly = lines.filter((l) => isCause(l)).slice(-1)[0];
  if (causeOnly) return causeOnly;
  /* 什么关键字都没有时，最后一行总比空着强（至少能看出是 frps 退出了）。 */
  return lines.slice(-1)[0] || '';
}

/* systemctl list-unit-files 的输出里，状态为 masked 的那一行就是「被 mask 的单元」。
 * 单独抽出来是为了能单测：这行判断错了，产品会绕过 systemd 裸起进程。 */
function maskedUnitFromUnitFiles(text) {
  for (const line of String(text || '').split(/\r?\n/)) {
    const parts = line.trim().split(/\s+/);
    if (parts.length >= 2 && parts[1] === 'masked' && /^frps?[^\s]*\.service$|^frp-.*\.service$/.test(parts[0])) return parts[0];
  }
  return '';
}

function friendlyError(err) {
  const message = String((err && err.message) || err || '');
  if (/authentication methods failed|authentication failure/i.test(message)) return '用户名或密码错误';
  /* 连接层的三种失败要能区分「端口没开」「被防火墙丢包」「被中间设备掐断」，
   * 否则用户只能看到一句笼统的“无法连接”，不知道该去云控制台还是改 sshd。 */
  if (/ECONNREFUSED|cannot connect/i.test(message)) {
    return 'SSH 端口拒绝连接：对方主机在线，但这个端口没有 sshd 在听（SSH 端口填错，或 sshd 没启动）';
  }
  if (/connection lost before handshake|handshake/i.test(message)) {
    return '连接在握手前被断开：该端口可能不是 SSH 服务，或被防火墙/堡垒机拦截（云厂商安全组代答就是这种表现）';
  }
  if (/ETIMEDOUT|timed out|timeout/i.test(message)) {
    return 'SSH 连接超时：端口不可达，多半是云安全组/防火墙没放行这个端口，或本机 VPN/代理拦了出站';
  }
  if (/ENOTFOUND|EAI_AGAIN/i.test(message)) return '找不到该主机，请检查 IP 或本机 DNS';
  if (/Permission denied/i.test(message)) return '权限不足，请使用有权限的账户';
  return message || '连接失败';
}

function shellQuote(value) {
  return `'${String(value).replace(/'/g, `'\\''`)}'`;
}

/* 远端路径都是 POSIX 的，这里不用 node:path（它在 Windows 上按反斜杠解析）。 */
function posixDirname(p) {
  const s = String(p || '');
  const i = s.lastIndexOf('/');
  return i <= 0 ? '/' : s.slice(0, i);
}

function posixBasename(p) {
  const s = String(p || '');
  const i = s.lastIndexOf('/');
  return i < 0 ? s : s.slice(i + 1);
}

/* nginx 配置的备份统一放这里，不再往 conf.d 里丢：
 * nginx 只 include *.conf、不会加载备份，但「引用扫描」得靠白名单跳过它们
 * （历史上误判过两次），人手还原时也容易挑到旧备份（挑错过一次）。
 * 只保留最近 NGINX_BACKUP_KEEP 份。 */
const NGINX_BACKUP_DIR = '/etc/frp-console/nginx-backups';
const NGINX_BACKUP_KEEP = 10;

/* 备份 / 停用 / 临时文件不参与「证书引用是否还有效」的判断：
 * 它们不会被 nginx 加载，却是我们自己（或用户）生成的副本，会把结论带偏。
 * 1.2.67 删证书时踩过一次（自己的备份挡住删除），1.2.72 体检又踩了一次，所以提成共享常量。 */
const CERT_REF_IGNORED = /\.(bak|disabled|old|orig|save|swp|tmp|rpmnew|rpmsave)([-.]|$)|~$/i;

/* 从 `grep -rnoE 'ssl_certificate…'` 的输出里解析出「哪个文件的哪一行引用了哪个文件」。
 * 只收绝对路径（相对路径在 nginx 里是相对 prefix，判断存在性容易误报）。 */
function parseCertRefs(grepText) {
  const out = [];
  for (const line of String(grepText || '').split('\n')) {
    const m = line.match(/^([^:]+):(\d+):(.*)$/);
    if (!m) continue;
    if (CERT_REF_IGNORED.test(m[1])) continue;
    /* 注释行里的 ssl_certificate 不算引用（真实的 grep 用 ^[[:space:]]*ssl_certificate 已经排掉，
     * 这里再兜一层：值前面出现 # 就跳过）。 */
    const ahead = m[3].slice(0, m[3].indexOf('ssl_certificate'));
    if (ahead.includes('#')) continue;
    const value = (m[3].match(/ssl_certificate(?:_key)?\s+([^;]+);/) || [])[1];
    if (!value) continue;
    const p = value.trim().replace(/^['"]|['"]$/g, '');
    if (!p.startsWith('/')) continue;
    out.push({ path: p, file: m[1], line: Number(m[2]) || 0 });
  }
  return out;
}

/* 批量 `test -e` 的输出里，只认我们打的 MISSING 标记。 */
function parseMissingPaths(text) {
  return String(text || '')
    .split('\n')
    .map((l) => l.trim())
    .filter((l) => l.startsWith('MISSING '))
    .map((l) => l.slice('MISSING '.length))
    .filter(Boolean);
}

/* 从 nginx 配置文本里摘掉「body 中出现任一 needle」的 server { … } 块。
 * 只按大括号配对切 server 块，块外的注释和空行原样保留；
 * 块没闭合（配置本身就是坏的）就整段留着不动，交由 nginx -t 判定。 */
/* ---- nginx 配置合并（1.2.98） ----
 * 以前 writeNginxProxyConfig 每次都「用这一张证书的域名重新生成整份 frp-console.conf」，
 * 于是给 A 域名部署证书会把 B 域名的 443 站点整块抹掉：B 的请求随即落到默认站点，
 * 拿到 A 的证书，浏览器报 ERR_TLS_CERT_ALTNAME_INVALID——看起来像「TLS 被中断/没备案」，
 * 实际是我们自己把它的 vhost 删了。现在改成「按域名替换，其它块原样保留」。 */
const NGINX_CONF_HEADER = [
  '# 由 FRP-Console 生成：nginx 在 80/443 终止 TLS，把 frp 域名的流量反代给 frps 的 HTTP vhost。',
  '# 修改后请执行 nginx -t && systemctl reload nginx。',
].join('\n');

/* 扫出所有顶层 server 块的 [start, end) 与其 server_name 列表。 */
function nginxServerBlockSpans(text) {
  const src = String(text || '');
  const spans = [];
  const re = /(^|\n)[ \t]*server[ \t]*\{/g;
  let m;
  while ((m = re.exec(src)) !== null) {
    const braceAt = src.indexOf('{', m.index + m[0].length - 1);
    if (braceAt < 0) break;
    let depth = 0;
    let i = braceAt;
    for (; i < src.length; i += 1) {
      if (src[i] === '{') depth += 1;
      else if (src[i] === '}') {
        depth -= 1;
        if (depth === 0) { i += 1; break; }
      }
    }
    const chunk = src.slice(m.index, i);
    const names = [];
    const nameRe = /^[ \t]*server_name[ \t]+([^;]+);/gm;
    let nm;
    while ((nm = nameRe.exec(chunk)) !== null) {
      for (const one of nm[1].trim().split(/\s+/)) if (one) names.push(one.toLowerCase());
    }
    spans.push({ start: m.index, end: i, names });
    re.lastIndex = i;
  }
  return spans;
}

/* 摘掉 server_name 命中 domains 的块，再把新块追加到末尾；其它内容（别的域名、
 * 手写的 upstream、注释）原样保留。 */
function mergeNginxConf(existing, { domains = [], blocks = [], header = NGINX_CONF_HEADER } = {}) {
  const wanted = domains.map((d) => String(d || '').trim().toLowerCase()).filter(Boolean);
  let body = String(existing || '');
  const spans = nginxServerBlockSpans(body);
  for (const span of [...spans].reverse()) {
    if (span.names.some((n) => wanted.includes(n))) body = body.slice(0, span.start) + body.slice(span.end);
  }
  let head = body.replace(/\n{3,}/g, '\n\n').trim();
  if (!head) head = header;
  else if (!/# 由 FRP-Console 生成/.test(head)) head = `${header}\n\n${head}`;
  const tail = blocks.filter(Boolean).join('\n\n');
  return `${head}\n\n${tail}\n`.replace(/\n{3,}/g, '\n\n');
}

function removeServerBlocks(text, needles) {
  const list = (needles || []).filter(Boolean);
  const lines = String(text || '').split('\n');
  const out = [];
  let buf = [];
  let depth = 0;
  let inBlock = false;
  let removed = 0;
  for (const line of lines) {
    const opens = (line.match(/\{/g) || []).length;
    const closes = (line.match(/\}/g) || []).length;
    if (!inBlock && /\bserver\s*\{/.test(line)) {
      inBlock = true;
      depth = 0;
      buf = [];
    }
    if (inBlock) {
      buf.push(line);
      depth += opens - closes;
      if (depth <= 0) {
        inBlock = false;
        const body = buf.join('\n');
        if (list.some((n) => body.includes(n))) removed += 1;
        else out.push(...buf);
        buf = [];
      }
      continue;
    }
    out.push(line);
  }
  if (inBlock && buf.length) out.push(...buf);
  return { text: out.join('\n'), removed };
}

function firstLine(value) {
  return String(value || '').split(/\r?\n/).map((line) => line.trim()).filter(Boolean)[0] || '';
}

function normalizeArch(value) {
  const arch = String(value || '').trim().toLowerCase();
  if (arch === 'x86_64' || arch === 'amd64' || arch === 'x64') return 'amd64';
  if (arch === 'aarch64' || arch === 'arm64') return 'arm64';
  return arch;
}

// 进程参数里可能混入 `sh -c "echo ... frps ..."` 之类的包装命令，
// 只接受绝对路径的 .toml/.ini，避免把 `echo` 当成配置路径。
function validConfigPath(value) {
  const raw = String(value || '').trim().replace(/^["']|["']$/g, '');
  return /^\/[^\s]+\.(toml|ini)$/i.test(raw) ? raw : '';
}

const CADDY_CONF_DIR = '/etc/caddy/conf.d';
const CADDY_MANAGED_CONF = '/etc/caddy/conf.d/frp-console.caddy';
const CADDY_MAIN_CONF = '/etc/caddy/Caddyfile';
const CADDY_HEADER = '# FRP-Console managed: 自动 HTTPS 反代规则，请勿手工修改';

function isValidCaddyDomain(value) {
  const d = String(value || '').trim().toLowerCase().replace(/\.+$/, '');
  // 标准 Caddy HTTP-01 不支持通配符，且域名只能含合法标签字符
  if (!d || d.includes('*') || d.length > 253) return false;
  return /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$/.test(d);
}

/* 生成 /etc/caddy/conf.d/frp-console.caddy 内容。
 * routes = [{ domain, upstreamPort }]；自动去重、排序、过滤通配符/非法域名。 */
function renderCaddyRoutes(routes = []) {
  const map = new Map();
  for (const r of Array.isArray(routes) ? routes : []) {
    const domain = String((r && r.domain) || '').trim().toLowerCase().replace(/\.+$/, '');
    const port = Number(r && r.upstreamPort);
    if (!isValidCaddyDomain(domain) || !Number.isInteger(port) || port < 1 || port > 65535) continue;
    map.set(domain, port);
  }
  const domains = [...map.keys()].sort();
  if (!domains.length) return { content: `${CADDY_HEADER}\n`, domains: [] };
  const blocks = domains.map((d) => [
    `${d} {`,
    `    reverse_proxy 127.0.0.1:${map.get(d)}`,
    '}',
  ].join('\n'));
  return {
    content: `${CADDY_HEADER}\n\n${blocks.join('\n\n')}\n`,
    domains,
  };
}

/* 从 frp-console.caddy 提取当前托管的域名列表。 */
function parseCaddyDomains(text) {
  const domains = [];
  for (const raw of String(text || '').split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const m = /^([a-z0-9.-]+)\s*\{$/.exec(line);
    if (m && isValidCaddyDomain(m[1]) && !domains.includes(m[1])) {
      domains.push(m[1]);
    }
  }
  return domains;
}

/* 从 frp-console.caddy 中摘除指定域名块，返回 { text, removed }。 */
function removeCaddyDomainBlock(text, targetDomain) {
  const want = String(targetDomain || '').trim().toLowerCase().replace(/\.+$/, '');
  if (!want) return { text: String(text || ''), removed: false };
  const lines = String(text || '').split(/\r?\n/);
  const out = [];
  let skipping = false;
  let depth = 0;
  let removed = false;
  for (const line of lines) {
    const trimmed = line.trim();
    if (!skipping) {
      const m = /^([a-z0-9.-]+)\s*\{$/.exec(trimmed);
      if (m && m[1].toLowerCase() === want) {
        skipping = true;
        depth = 1;
        removed = true;
        continue;
      }
      out.push(line);
    } else {
      for (const ch of trimmed) {
        if (ch === '{') depth += 1;
        else if (ch === '}') depth -= 1;
      }
      if (depth <= 0) skipping = false;
    }
  }
  const cleaned = `${out.join('\n').replace(/\n{3,}/g, '\n\n').trim()}\n`;
  return { text: cleaned, removed };
}

/* nginx 配置路径白名单：只允许 /etc/nginx/ 或宝塔 vhost 目录。nginx 扫描返回的路径
 * 来自远端机器，先规范化 ./ 与 ../ 再判，否则 /etc/nginx/../../tmp/x 能逃出白名单，
 * 后续 cat / sed 就会动到 nginx 目录之外的任意文件。返回规范化后的路径（调用方拿它去读写）。 */
function validNginxConfPath(value) {
  const raw = String(value || '').trim();
  if (!raw.startsWith('/')) return '';
  const parts = [];
  for (const seg of raw.split('/')) {
    if (seg === '' || seg === '.') continue;
    if (seg === '..') parts.pop();
    else parts.push(seg);
  }
  const resolved = `/${parts.join('/')}`;
  if (resolved.startsWith('/etc/nginx/') || resolved.startsWith('/www/server/panel/vhost/')) return resolved;
  return '';
}

/* 远端证书读取白名单：覆盖 nginx、宝塔、certbot(Let's Encrypt) 与 Caddy 标准证书目录，
 * 规范化 ./ 与 ../ 后校验前缀，防止任意文件读取。 */
function validRemoteCertPath(value) {
  const s = String(value || '').trim();
  if (!s || /[\r\n\0]/.test(s) || !s.startsWith('/')) return '';
  const resolved = path.posix.normalize(s);
  if (
    resolved.startsWith('/etc/nginx/')
    || resolved.startsWith('/www/server/panel/vhost/')
    || resolved.startsWith('/etc/letsencrypt/')
    || resolved.startsWith('/var/lib/caddy/.local/share/caddy/certificates/')
    || resolved.startsWith('/root/.local/share/caddy/certificates/')
  ) {
    return resolved;
  }
  return '';
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

const STATUS_TEXT = { running: '运行中', stopped: '已停止', abnormal: '异常' };

/* systemctl list-units --no-legend 的每一行：
 *   frps.service   loaded active running frp server
 *   ● frpc.service loaded failed failed  frp client
 * 取第一行当“就是它”是不安全的：同一台机器同时装了 frpc 与 frps 时，
 * 按名字排序 frpc 在 frps 前面，于是会把客户端的 unit 当成服务端，
 * 后面 systemctl cat / 重写 unit 就会动错对象。这里按名字排序取“最像 frps”的。
 */
function parseServiceUnits(text) {
  const items = [];
  for (const raw of String(text || '').split(/\r?\n/)) {
    const line = raw.replace(/^[●*·\s]+/, '').trim();
    if (!line) continue;
    const parts = line.split(/\s+/);
    const unit = (parts[0] || '').replace(/\.service$/i, '');
    if (!unit) continue;
    items.push({
      unit,
      load: parts[1] || '',
      active: parts[2] || '',
      sub: parts[3] || '',
      description: parts.slice(4).join(' '),
    });
  }
  return items;
}

/* 给候选 unit 打分：名字直接叫 frps / frps-2 / frps@inst 的最可信；
 * 沾 frpc 的一律排除（那是客户端，重写它会打断用户自己的隧道）；
 * 只写 frp 的属于“名字看不出客户端还是服务端”，要再用 ExecStart 确认。 */
function rankServiceUnits(items) {
  const scored = [];
  for (const item of items) {
    const name = String(item.unit || '').toLowerCase();
    if (/frpc/.test(name)) continue;
    let score = -1;
    if (/^frps/.test(name)) score = 100;
    else if (/frps/.test(name)) score = 80;
    else if (/^frp$|^frp-(server|service)$|^frp-?server$/.test(name)) score = 40;
    else if (/frp/.test(name)) score = 20;
    if (score < 0) continue;
    scored.push({ ...item, score, sure: score >= 80 });
  }
  scored.sort((a, b) => b.score - a.score || a.unit.localeCompare(b.unit));
  return scored;
}


class ServerSession {
  constructor() {
    this.client = null;
    this.connected = false;
    this.host = '';
    this.port = 22;
    this.username = '';
    this.info = null;
    this.configPath = '';
    this.shell = null;
    // 连接代数：每次 connect 自增。旧连接的 close/error/ready 事件可能在新连接
    // 建立后才异步到达，用代数判断「这事件还属于当前连接吗」，避免旧连接的
    // close 把新连接的 connected 误清成 false（进而让新会话无法开 PTY）。
    this._connGen = 0;
    // 在途 connect 的 settle 函数：disconnect() 时调用它把悬挂的 Promise 了结。
    this._pendingConnect = null;
  }

  async connect({ host, port = 22, username, password, timeout = 15000, onHostKey = null }) {
    this.disconnect();
    const gen = ++this._connGen;
    return new Promise((resolve) => {
      let settled = false;
      const done = (result) => {
        if (settled) return;
        settled = true;
        if (this._pendingConnect === done) this._pendingConnect = null;
        resolve(result);
      };
      this._pendingConnect = done;
      const client = new Client();
      this.client = client;
      this.host = host;
      this.port = port;
      this.username = username;
      this._hostKeyVerdict = null;

      client.on('ready', () => {
        if (gen !== this._connGen) return; // 旧连接的迟到事件，忽略
        this.connected = true;
        done({ ok: true });
      });
      client.on('keyboard-interactive', (name, instructions, lang, prompts, finish) => {
        finish(prompts.map(() => password));
      });
      client.on('error', (err) => {
        if (gen !== this._connGen) return;
        this.connected = false;
        /* 主机密钥不一致时，ssh2 报的是 "Host denied (verification failed)"，
         * 对用户毫无信息量 —— 换成「与上次记录不一致 + 两个指纹」。 */
        if (this._hostKeyVerdict && this._hostKeyVerdict.ok === false) {
          const v = this._hostKeyVerdict;
          done({
            ok: false,
            error:
              `主机密钥与上次记录的不一致：\n  上次：${v.previous}\n  现在：${v.fingerprint}\n` +
              '换系统 / 换机器会正常导致这个变化；但也可能是有人劫持了这台机器的 22 端口（中间人）。\n' +
              '确认无误请在界面上「信任新指纹」，否则不要继续。',
            needsTrustHost: { host: this.host, port: this.port, fingerprint: v.fingerprint, previous: v.previous },
          });
          return;
        }
        done({ ok: false, error: friendlyError(err) });
      });
      client.on('close', () => {
        if (gen !== this._connGen) return; // 旧连接的 close 不能清新连接的状态
        this.connected = false;
      });

      try {
        client.connect({
          host,
          port,
          username,
          password,
          tryKeyboard: true,
          readyTimeout: timeout,
          /* 主机密钥固定：首次自动信任并记录，之后必须一致（不一致就拒绝连接）。 */
          hostVerifier: (key) => {
            if (typeof onHostKey !== 'function') return true;
            let verdict = null;
            try {
              verdict = onHostKey(key, { host, port });
            } catch {
              return true; /* 校验器自身出错不该把用户锁在门外 */
            }
            this._hostKeyVerdict = verdict || null;
            return !!(verdict && verdict.ok !== false);
          },
          keepaliveInterval: 10000,
          keepaliveCountMax: 3,
        });
      } catch (err) {
        done({ ok: false, error: friendlyError(err) });
      }
    });
  }

  disconnect() {
    this.closeShell();
    /* 有在途 connect 时先把它 settle 成「已取消」：否则旧 Promise 永远悬挂，
     * 等在 await serverSession.connect() 上的 server:connect 处理器永远不返回，
     * 连 sessionEpoch 的 stale 检查都走不到。 */
    if (this._pendingConnect) {
      const pending = this._pendingConnect;
      this._pendingConnect = null;
      pending({ ok: false, error: '连接已取消', cancelled: true });
    }
    if (this.client) {
      try { this.client.end(); } catch { /* ignore */ }
      try { this.client.destroy(); } catch { /* ignore */ }
    }
    this.client = null;
    this.connected = false;
    this.info = null;
    this._sudoCache = null;
    this._nginxBinCache = undefined;
    this._detectNginxPromise = null;
    this._inspectCache = null;
    // 配置路径属于“这台服务器”，断开后必须清掉：
    // 否则换一台没有 frps.toml 的机器时，会拿上一台服务器的路径去读 / 写。
    this.configPath = '';
  }

  /* ---------------- 交互式终端（真 PTY）----------------
   * exec 是「一问一答」：跑完收集 stdout 一次性返回；
   * shell 是持续双向流：远端开一个真实的登录 shell（bash/zsh 由服务器决定），
   * 终端仿真交给渲染层的 xterm.js，这里只搬运字节和窗口尺寸。
   * 换服务器 / 断开连接时 disconnect() 会把 shell 一起关掉。 */
  openShell({ rows = 30, cols = 100, onData, onClose } = {}) {
    if (!this.connected || !this.client) {
      return Promise.resolve({ ok: false, error: '尚未连接服务器' });
    }
    if (this.shell) {
      return Promise.resolve({ ok: false, error: '终端已经打开' });
    }
    return new Promise((resolve) => {
      let settled = false;
      const done = (result) => {
        if (settled) return;
        settled = true;
        resolve(result);
      };
      try {
        this.client.shell({ term: 'xterm-256color', rows: Number(rows) || 30, cols: Number(cols) || 100 }, (err, stream) => {
          if (err) return done({ ok: false, error: friendlyError(err) });
          this.shell = stream;
          const cleanup = () => {
            if (this.shell === stream) this.shell = null;
            if (onClose) onClose();
          };
          stream.on('data', (chunk) => {
            if (onData) onData(chunk.toString('utf8'));
          });
          // 关闭顺序不定（服务器断 / 用户关 / 网络断），都走同一个 cleanup。
          stream.on('close', cleanup);
          stream.on('exit', cleanup);
          stream.on('error', cleanup);
          done({ ok: true });
        });
      } catch (err) {
        done({ ok: false, error: friendlyError(err) });
      }
    });
  }

  shellWrite(text) {
    if (!this.shell) return false;
    try {
      this.shell.write(String(text));
      return true;
    } catch {
      return false;
    }
  }

  /* vim / htop 的全屏排版依赖 PTY 尺寸，窗口 resize 时同步过去。 */
  shellResize(rows, cols) {
    if (!this.shell) return false;
    try {
      this.shell.setWindow(Number(rows) || 30, Number(cols) || 100, 0, 0);
      return true;
    } catch {
      return false;
    }
  }

  closeShell() {
    const stream = this.shell;
    this.shell = null;
    if (!stream) return false;
    try { stream.close(); } catch { /* ignore */ }
    try { if (typeof stream.end === 'function') stream.end(); } catch { /* ignore */ }
    return true;
  }

  /* exec 的三个加固点：①stdin 传内容，避免 token/私钥进远端 argv（ps 可见）；
   * ②超时/结束时 close 流，别把 SSH channel 挂到远端命令跑完；
   * ③stdout/stderr 各设上限，防单条命令把内存顶爆。 */
  exec(command, timeout = 15000, options = {}) {
    if (!this.connected || !this.client) {
      return Promise.resolve({ ok: false, code: -1, stdout: '', stderr: '尚未连接服务器' });
    }
    const stdinData = options && options.stdin !== undefined && options.stdin !== null ? String(options.stdin) : null;
    const cap = Number(options && options.maxOutputBytes) > 0 ? Number(options.maxOutputBytes) : 4 * 1024 * 1024;
    return new Promise((resolve) => {
      let settled = false;
      let channel = null;
      let stdout = '';
      let stderr = '';
      let stdoutBytes = 0;
      let stderrBytes = 0;
      const closeChannel = () => { if (channel) { try { channel.close(); } catch { /* ignore */ } } };
      const done = (result) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        closeChannel();
        resolve(result);
      };
      const timer = setTimeout(() => done({ ok: false, code: -1, stdout, stderr: '命令执行超时' }), timeout);
      this.client.exec(command, { pty: false }, (err, stream) => {
        if (settled) { if (!err && stream) { try { stream.close(); } catch { /* ignore */ } } return; }
        if (err) return done({ ok: false, code: -1, stdout: '', stderr: friendlyError(err) });
        channel = stream;
        stream.on('data', (data) => {
          if (stdoutBytes >= cap) return;
          const chunk = data.toString('utf8');
          stdoutBytes += Buffer.byteLength(chunk);
          stdout += chunk;
        });
        stream.stderr.on('data', (data) => {
          if (stderrBytes >= cap) return;
          const chunk = data.toString('utf8');
          stderrBytes += Buffer.byteLength(chunk);
          stderr += chunk;
        });
        stream.on('close', (code) => { channel = null; done({ ok: code === 0, code, stdout, stderr }); });
        stream.on('error', (streamErr) => { channel = null; done({ ok: false, code: -1, stdout, stderr: String(streamErr) }); });
        if (stdinData !== null) stream.end(stdinData);
      });
    });
  }


  async sudoSystemctl(action, unit) {
    let result = await this.exec(`systemctl ${action} ${unit}`, 20000);
    if (!result.ok && /Interactive authentication|permission denied|access denied|must be root/i.test(result.stderr || '')) {
      result = await this.exec(`sudo -n systemctl ${action} ${unit}`, 20000);
    }
    return result;
  }

  async dockerCommand(action, name) {
    let result = await this.exec(`docker ${action} ${shellQuote(name)}`, 25000);
    if (!result.ok && /permission denied/i.test(result.stderr || '')) {
      result = await this.exec(`sudo -n docker ${action} ${shellQuote(name)}`, 25000);
    }
    return result;
  }

  async inspect() {
    const MARKERS = new Set([
      'HOSTNAME', 'OS', 'KERNEL', 'ARCH', 'UPTIME', 'SERVICE', 'UNIT_FILES',
      'PROCESS', 'BIN', 'BIN_EXEC', 'VERSION', 'LISTEN', 'DOCKER', 'DOCKER_RESTART',
      'CONFIG', 'UNIT_NAME', 'UNIT_ACTIVE', 'UNIT_ENABLED', 'UNIT_EXEC',
      'CONFIG_STAMP', 'CONFIG_VERIFY', 'NGINX_PROXY', 'CONFIG_CONTENT',
    ]);
    /* 单次 SSH 往返拿齐系统信息、frps 服务/进程/版本/开机自启、配置文件内容与校验结果、
     * nginx 反代标记。常见部署场景从 9~12 次串行 RTT 压到 1 次 RTT（海外机 15s+ → ~1.7s）。 */
    const script = [
      'echo @@HOSTNAME; hostname 2>/dev/null',
      "echo @@OS; (sed -n 's/^PRETTY_NAME=//p' /etc/os-release 2>/dev/null | tr -d '\"') || true",
      'echo @@KERNEL; uname -r 2>/dev/null',
      'echo @@ARCH; uname -m 2>/dev/null',
      'echo @@UPTIME; uptime -p 2>/dev/null || uptime 2>/dev/null',
      'SVC=$(systemctl list-units --type=service --all --no-legend 2>/dev/null | grep -i frp | head -n 20)',
      'echo @@SERVICE; [ -n "$SVC" ] && printf \'%s\\n\' "$SVC"',
      "echo @@UNIT_FILES; systemctl list-unit-files 'frp*.service' --no-legend 2>/dev/null | head -n 20",
      "echo @@PROCESS; for d in /proc/[0-9]*; do [ \"$(cat $d/comm 2>/dev/null)\" = frps ] && echo \"${d##*/} $(tr '\\0' ' ' < $d/cmdline 2>/dev/null)\"; done | head -n 4",
      'BIN=$(command -v frps 2>/dev/null || true)',
      'echo @@BIN; [ -n "$BIN" ] && echo "$BIN"',
      'echo @@BIN_EXEC; [ -n "$BIN" ] && [ -x "$BIN" ] && echo yes || true',
      'echo @@VERSION; [ -n "$BIN" ] && "$BIN" -v 2>/dev/null | head -n 1 || true',
      'echo @@LISTEN; ss -lntp 2>/dev/null | head -n 80',
      "DK=$(docker ps --format '{{.Names}}\\t{{.Image}}\\t{{.Status}}' 2>/dev/null | grep -i frp | head -n 2)",
      'echo @@DOCKER; [ -n "$DK" ] && printf \'%s\\n\' "$DK"',
      "echo @@DOCKER_RESTART; if [ -n \"$DK\" ]; then DKN=$(printf '%s\\n' \"$DK\" | head -n 1 | cut -f1); [ -n \"$DKN\" ] && docker inspect -f '{{.HostConfig.RestartPolicy.Name}}' \"$DKN\" 2>/dev/null || true; fi",
      'CFG=""; for p in /etc/frp/frps.toml /etc/frp/frps.ini /usr/local/frp/frps.toml /opt/frp/frps.toml /root/frp/frps.toml /etc/frps.toml /etc/frps/frps.toml /docker/frp/frps.toml; do [ -f "$p" ] && { CFG="$p"; break; }; done',
      'echo @@CONFIG; [ -n "$CFG" ] && echo "$CFG"',
      "UNIT=$(printf '%s\\n' \"$SVC\" | awk '{print $1}' | grep -Ei '^frps(@[^.]+)?\\.service$' | head -n 1)",
      'echo @@UNIT_NAME; [ -n "$UNIT" ] && echo "$UNIT"',
      'echo @@UNIT_ACTIVE; [ -n "$UNIT" ] && systemctl is-active -- "$UNIT" 2>/dev/null || true',
      'echo @@UNIT_ENABLED; [ -n "$UNIT" ] && systemctl is-enabled -- "$UNIT" 2>/dev/null || true',
      "echo @@UNIT_EXEC; [ -n \"$UNIT\" ] && systemctl cat \"$UNIT\" 2>/dev/null | grep -m1 '^ExecStart=' || true",
      "echo @@CONFIG_STAMP; if [ -n \"$CFG\" ] && [ -f \"$CFG\" ]; then stat -c '%y|%s' \"$CFG\" 2>/dev/null || stat -f '%m|%z' \"$CFG\" 2>/dev/null || true; fi",
      'echo @@CONFIG_VERIFY; if [ -n "$CFG" ] && [ -f "$CFG" ] && [ -n "$BIN" ]; then OUT=$("$BIN" verify -c "$CFG" 2>&1); RC=$?; printf \'%s\\n@@VERIFY_RC:%s\\n\' "$OUT" "$RC"; fi',
      'echo @@NGINX_PROXY; for p in /etc/nginx/conf.d/frp-console.conf /etc/nginx/sites-enabled/frp-console.conf /www/server/panel/vhost/nginx/frp-console.conf /usr/local/nginx/conf/vhost/frp-console.conf /etc/caddy/conf.d/frp-console.caddy; do [ -f "$p" ] && { echo yes; break; }; done',
      'echo @@CONFIG_CONTENT; [ -n "$CFG" ] && [ -f "$CFG" ] && head -c 262144 "$CFG" 2>/dev/null || true',
    ].join('; ');

    const result = await this.exec(script, 20000);
    if (!result.ok && !result.stdout) return { ok: false, error: result.stderr || '读取服务器信息失败' };

    const sections = {};
    let current = '';
    for (const line of (result.stdout || '').split(/\r?\n/)) {
      const match = /^@@(\w+)$/.exec(line.trim());
      if (match && MARKERS.has(match[1])) {
        current = match[1];
        sections[current] = [];
        continue;
      }
      if (current) sections[current].push(line);
    }
    const lines = (key) => (sections[key] || []).map((line) => line.trim()).filter(Boolean);
    const text = (key) => lines(key).join(' ').trim();

    const prefetchedConfigPath = validConfigPath(text('CONFIG'));
    let configPath = prefetchedConfigPath;
    const processLines = lines('PROCESS');
    const pids = [];
    let binaryPath = '';
    for (const line of processLines) {
      const match = /^(\d+)\s+(.*)$/.exec(line);
      if (!match) continue;
      const args = match[2].trim();
      const argv0 = args.split(/\s+/)[0] || '';
      const base = argv0.split('/').pop().toLowerCase();
      if (!/^frps(?:-|$)/.test(base)) continue;
      pids.push(Number(match[1]));
      if (!binaryPath) binaryPath = argv0;
      if (!configPath) {
        const argMatch = /(?:^|\s)(?:-c|--config)(?:=|\s+)("[^"]+"|'[^']+'|\S+)/.exec(args);
        if (argMatch) configPath = validConfigPath(argMatch[1]);
      }
    }
    const processAlive = pids.length > 0;
    let configExists = !!prefetchedConfigPath;

    const prefetchedUnit = text('UNIT_NAME').replace(/\.service$/i, '');
    const prefetchedActive = firstLine(lines('UNIT_ACTIVE').join('\n'));
    const prefetchedEnabled = firstLine(lines('UNIT_ENABLED').join('\n'));
    const prefetchedExec = firstLine(lines('UNIT_EXEC').join('\n'));

    /* 以前直接取第一行，机器上同时有 frpc.service 时会把它当成 frps。
     * 现在按“名字最像 frps”排序，名字看不出客户端/服务端的（比如 frp.service）
     * 再用 ExecStart 确认一眼；实在认不出来就当作“没有 systemd unit”，
     * 让界面走“进程在跑但不受服务管理”的分支，而不是去重写一个猜来的 unit。 */
    const candidates = rankServiceUnits(parseServiceUnits(lines('SERVICE').join('\n')));
    let serviceName = '';
    let serviceSub = '';
    let unitActive = '';
    let unitEnabled = '';
    for (const candidate of candidates) {
      const hitPrefetch = prefetchedUnit && candidate.unit.replace(/\.service$/i, '') === prefetchedUnit;
      let execLine = hitPrefetch ? prefetchedExec : '';
      if (!candidate.sure) {
        if (!execLine) {
          const cat = await this.exec(`systemctl cat ${shellQuote(candidate.unit)} 2>/dev/null | grep -m1 '^ExecStart=' || true`, 8000);
          execLine = firstLine(cat.stdout);
        }
        if (/frpc/i.test(execLine) && !/frps/i.test(execLine)) continue;
        if (execLine && !/frps/i.test(execLine)) continue;
      }
      serviceName = candidate.unit;
      serviceSub = candidate.sub || '';
      if (hitPrefetch) {
        unitActive = prefetchedActive || candidate.active || '';
        unitEnabled = prefetchedEnabled;
      } else {
        const activeResult = await this.exec(`systemctl is-active -- ${shellQuote(candidate.unit)} 2>/dev/null || true`, 8000);
        unitActive = firstLine(activeResult.stdout) || candidate.active || '';
      }
      if (!configPath) {
        if (!execLine) {
          const cat = await this.exec(`systemctl cat ${shellQuote(candidate.unit)} 2>/dev/null | grep -m1 '^ExecStart=' || true`, 8000);
          execLine = firstLine(cat.stdout);
        }
        const argMatch = /(?:-c|--config)(?:=|\s+)("[^"]+"|'[^']+'|\S+)/.exec(execLine);
        if (argMatch) configPath = validConfigPath(argMatch[1]);
      }
      break;
    }
    /* systemctl list-units 不列被 mask 的单元（它们根本没被加载），直接从单次脚本里的
     * @@UNIT_FILES 捞出来，省去额外一趟 RTT。 */
    let maskedUnit = '';
    if (!serviceName) {
      maskedUnit = maskedUnitFromUnitFiles(lines('UNIT_FILES').join('\n'));
    }
    const hasUnit = !!serviceName;
    if (configPath && !configExists) {
      const exists = await this.exec(`[ -f ${shellQuote(configPath)} ] && echo yes || true`, 6000);
      configExists = firstLine(exists.stdout) === 'yes';
    }

    const dockerLine = lines('DOCKER')[0] || '';
    let docker = null;
    if (dockerLine) {
      const parts = dockerLine.split('\t');
      docker = { name: parts[0] || '', image: parts[1] || '', status: parts[2] || '' };
    }
    const dockerRunning = !!(docker && /up|healthy|running/i.test(docker.status) && !/unhealthy|restarting|dead/i.test(docker.status));

    const binFromPath = lines('BIN')[0] || '';
    const installedPath = binFromPath || binaryPath || '';
    const arch = normalizeArch(text('ARCH'));

    /* 文件在不在：如果已由单次脚本的 @@BIN_EXEC 确认过，直接复用，不再多跑一趟 test -x。 */
    let binaryExists = null;
    if (/^\//.test(installedPath)) {
      if (binFromPath && installedPath === binFromPath && text('BIN_EXEC') === 'yes') {
        binaryExists = true;
      } else {
        const chk = await this.exec(`test -x ${shellQuote(installedPath)} && echo yes || echo no`, 8000);
        binaryExists = firstLine(chk.stdout) === 'yes';
      }
    }

    let version = '';
    let versionSource = '';
    const prefetchedVersion = firstLine(lines('VERSION').join('\n'));
    if (prefetchedVersion) {
      version = prefetchedVersion;
      versionSource = 'frps -v';
    }
    if (!version && binaryPath && binaryPath !== 'frps' && binaryPath !== binFromPath) {
      const viaProcess = await this.exec(`${shellQuote(binaryPath)} -v 2>/dev/null || true`, 8000);
      if (firstLine(viaProcess.stdout)) {
        version = firstLine(viaProcess.stdout);
        versionSource = binaryPath;
      }
    }
    if (!version && docker) {
      const viaDocker = await this.exec(`docker exec ${shellQuote(docker.name)} frps -v 2>/dev/null || true`, 10000);
      if (firstLine(viaDocker.stdout)) {
        version = firstLine(viaDocker.stdout);
        versionSource = `docker:${docker.name}`;
      } else if (docker.image) {
        const tag = docker.image.split(':')[1];
        if (tag && tag !== 'latest') {
          version = tag;
          versionSource = '镜像标签';
        }
      }
    }
    if (!version) version = 'unknown';

    /* 版本号只有两种来源：真的能跑（frps -v 有输出），或者退回 'unknown'。
     * 二进制存在却跑不起来（被换成 /bin/false、文件损坏、架构不对）时进程可能还活着，
     * 界面就一直显示"运行中"——这是颗定时炸弹：一旦重启 frps 就再也起不来。 */
    const binaryBroken = !!(binaryExists && version === 'unknown' && !docker);

    // systemd 的 `activating (auto-restart)` 表示服务反复崩溃重启（例如端口被占用），
    // unitActive="activating"、serviceSub="auto-restart" 都不匹配 failed/error，
    // 不单独识别会把「起不来的服务」误报成 stopped。
    const unitFailed = /failed|error/.test(unitActive) || /failed|error/.test(serviceSub) || /auto-restart/.test(serviceSub);
    const running = processAlive || dockerRunning || unitActive === 'active';
    const abnormal = unitFailed || (docker && /restarting|unhealthy|dead/i.test(docker.status));
    const status = abnormal ? 'abnormal' : running ? 'running' : 'stopped';
    const source = processAlive ? 'process' : dockerRunning ? 'docker' : unitActive === 'active' ? 'systemd' : 'none';

    /* 「现在在跑」和「重启后还会自己跑」是两件事。优先复用单次脚本里的预取结果。 */
    if (hasUnit && !unitEnabled && !(prefetchedUnit && serviceName.replace(/\.service$/i, '') === prefetchedUnit)) {
      const enabledResult = await this.exec(`systemctl is-enabled -- ${shellQuote(serviceName)} 2>/dev/null || true`, 8000);
      unitEnabled = firstLine(enabledResult.stdout);
    }
    let dockerRestart = firstLine(lines('DOCKER_RESTART').join('\n'));
    if (docker && docker.name && !dockerRestart) {
      const policy = await this.exec(`docker inspect -f '{{.HostConfig.RestartPolicy.Name}}' ${shellQuote(docker.name)} 2>/dev/null || true`, 8000);
      dockerRestart = firstLine(policy.stdout);
    }

    // 打包单次脚本已顺手拿回来的配置文件内容、指纹、校验结果与 nginx 反代状态，
    // 供紧随其后的 loadServerSnapshot 直接复用，彻底省掉后续 3~4 次 SSH RTT。
    if (prefetchedConfigPath && configPath === prefetchedConfigPath && configExists) {
      const verifyLines = sections.CONFIG_VERIFY || [];
      let verifyRc = null;
      const verifyTextLines = [];
      for (const vl of verifyLines) {
        const m = /^@@VERIFY_RC:(\d+)$/.exec(vl.trim());
        if (m) verifyRc = Number(m[1]);
        else verifyTextLines.push(vl);
      }
      this._inspectCache = {
        at: Date.now(),
        configPath: prefetchedConfigPath,
        configContent: (sections.CONFIG_CONTENT || []).join('\n'),
        configStamp: text('CONFIG_STAMP'),
        hasVerify: verifyRc !== null,
        verifyOk: verifyRc === 0,
        verifyMessage: verifyTextLines.join('\n').trim(),
        nginxProxy: text('NGINX_PROXY') === 'yes',
      };
    } else {
      this._inspectCache = null;
    }
    const boot = (() => {
      if (hasUnit) {
        if (!unitEnabled) return { boot: 'unknown', bootText: '无法读取 systemd 开机自启状态' };
        if (unitEnabled === 'enabled') return { boot: 'enabled', bootText: '已设为开机自启（systemd）' };
        return { boot: 'disabled', bootText: `未设为开机自启（${unitEnabled}）` };
      }
      if (docker && docker.name) {
        const policy = String(dockerRestart || 'no').toLowerCase();
        return ['always', 'unless-stopped'].includes(policy)
          ? { boot: 'enabled', bootText: `容器会自动重启（${policy}）` }
          : { boot: 'disabled', bootText: `容器重启后不会自动运行（RestartPolicy=${policy}）` };
      }
      if (processAlive) return { boot: 'ephemeral', bootText: '临时进程，服务器重启后不会自动运行' };
      return { boot: 'unknown', bootText: '未检测到持久化方式' };
    })();

    this.configPath = configPath;
    this.info = {
      hostname: text('HOSTNAME'),
      os: text('OS'),
      kernel: text('KERNEL'),
      uptime: text('UPTIME'),
      serviceName: serviceName || (maskedUnit ? maskedUnit.replace(/\.service$/, '') : 'frps'),
      hasUnit,
      masked: !!maskedUnit,
      maskedUnit,
      unitActive,
      unitEnabled,
      dockerRestart,
      boot: boot.boot,
      bootText: boot.bootText,
      processAlive,
      pids,
      binaryPath,
      docker,
      dockerRunning,
      version,
      versionSource,
      binaryBroken,
      arch,
      installedPath,
      binaryExists,
      frpsInstalled: !!((installedPath && binaryExists !== false) || (docker && docker.name)),
      listeners: lines('LISTEN').join('\n'),
      ports: lines('LISTEN').filter((line) => /frps|:7000|:4096/.test(line)).slice(0, 8).join('\n'),
      configPath,
      configExists,
      status,
      statusText: STATUS_TEXT[status],
      statusSource: source,
    };
    return { ok: true, info: this.info, configPath };
  }

  async uploadFile(localPath, remotePath, onProgress) {
    if (!this.connected || !this.client) return { ok: false, error: '尚未连接服务器' };
    if (!fs.existsSync(localPath)) return { ok: false, error: '本机安装包不存在' };
    return new Promise((resolve) => {
      this.client.sftp((err, sftp) => {
        if (err) return resolve({ ok: false, error: friendlyError(err) });
        sftp.fastPut(localPath, remotePath, {
          concurrency: 64,
          chunkSize: 65536,
          step: (transferred, chunk, total) => {
            if (onProgress) onProgress(transferred, total);
          },
        }, (putErr) => {
          try { sftp.end(); } catch { /* ignore */ }
          if (putErr) return resolve({ ok: false, error: `上传 frps 失败：${friendlyError(putErr)}` });
          resolve({ ok: true });
        });
      });
    });
  }

  /* 优先让服务器直接从 GitHub Releases 下载并做官方 SHA-256 校验（海外 VPS 仅需 1~2 秒，无需走本机家宽上行）。
   * 若服务器无法访问 GitHub（如国内云服务器）或缺少 curl/wget/sha256sum，8 秒内快速失败并返回 ok:false，由上层无感回落到本机压缩上传。 */
  async downloadFrpsOnServer({ arch, version, releaseUrl, checksumsUrl } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    if (!arch || !['amd64', 'arm64'].includes(arch)) return { ok: false, error: `不支持的架构：${arch}` };
    if (!/^https:\/\//i.test(String(releaseUrl || '')) || !/^https:\/\//i.test(String(checksumsUrl || ''))) {
      return { ok: false, error: '非法下载地址' };
    }
    const stamp = Date.now();
    const tarName = `frp_${version}_linux_${arch}.tar.gz`;
    const remoteTar = `/tmp/frps-console-dl-${stamp}.tar.gz`;
    const remoteSums = `/tmp/frps-console-sums-${stamp}.txt`;
    const remoteDir = `/tmp/frps-console-ext-${stamp}`;
    const remoteTmp = `/tmp/frps-console-frps-${stamp}`;
    const script = [
      'set -e',
      `TAR_FILE=${shellQuote(remoteTar)}`,
      `SUMS_FILE=${shellQuote(remoteSums)}`,
      `EXT_DIR=${shellQuote(remoteDir)}`,
      `OUT_BIN=${shellQuote(remoteTmp)}`,
      'cleanup() { rm -rf "$TAR_FILE" "$SUMS_FILE" "$EXT_DIR" 2>/dev/null || true; }',
      'trap cleanup EXIT',
      'command -v tar >/dev/null 2>&1 || { echo "NO_TAR"; exit 1; }',
      'if command -v sha256sum >/dev/null 2>&1; then HASH_CMD="sha256sum"; elif command -v shasum >/dev/null 2>&1; then HASH_CMD="shasum -a 256"; else echo "NO_SHA256"; exit 1; fi',
      'dl() { if command -v curl >/dev/null 2>&1; then curl -fSL --connect-timeout 8 --max-time 25 -o "$2" "$1" 2>/dev/null; elif command -v wget >/dev/null 2>&1; then wget -q --timeout=8 --tries=1 -O "$2" "$1" 2>/dev/null; else echo "NO_DL"; return 1; fi; }',
      `dl ${shellQuote(releaseUrl)} "$TAR_FILE" || { echo "DL_TAR_FAIL"; exit 1; }`,
      `dl ${shellQuote(checksumsUrl)} "$SUMS_FILE" || { echo "DL_SUMS_FAIL"; exit 1; }`,
      `EXP=$(tr -d '\\r' < "$SUMS_FILE" | awk -v f=${shellQuote(tarName)} '$2 == f {print tolower($1); exit}')`,
      '[ -n "$EXP" ] || { echo "NO_EXPECTED_HASH"; exit 1; }',
      'ACT=$($HASH_CMD "$TAR_FILE" | awk \'{print $1}\' | tr \'A-F\' \'a-f\')',
      '[ "$ACT" = "$EXP" ] || { echo "HASH_MISMATCH"; exit 1; }',
      'mkdir -p "$EXT_DIR"',
      'tar -xzf "$TAR_FILE" -C "$EXT_DIR"',
      'FOUND=$(find "$EXT_DIR" -maxdepth 3 -type f -name frps | head -n 1)',
      '[ -n "$FOUND" ] && [ -s "$FOUND" ] || { echo "NO_FRPS_IN_TAR"; exit 1; }',
      'mv -f "$FOUND" "$OUT_BIN"',
      'chmod 755 "$OUT_BIN"',
      'echo "@@FRPS_DL_OK@@"',
    ].join('\n');
    const res = await this.exec(script, 38000);
    if (res && res.ok && String(res.stdout || '').includes('@@FRPS_DL_OK@@')) {
      return { ok: true, remoteTmp };
    }
    await this.exec(`rm -f ${shellQuote(remoteTmp)} 2>/dev/null || true`, 5000).catch(() => {});
    const reason = firstLine(`${(res && res.stdout) || ''}\n${(res && res.stderr) || ''}`) || '服务器直连下载失败';
    return { ok: false, error: reason };
  }

  async detectSudo() {
    if (this._sudoCache && this._sudoCache.ok) return this._sudoCache;
    const uid = firstLine((await this.exec('id -u 2>/dev/null || true', 6000)).stdout);
    if (uid === '0') {
      this._sudoCache = { ok: true, prefix: '' };
      return this._sudoCache;
    }
    const test = await this.exec('sudo -n true', 6000);
    if (test.ok) {
      this._sudoCache = { ok: true, prefix: 'sudo -n ' };
      return this._sudoCache;
    }
    return {
      ok: false,
      error: '当前 SSH 账户不是 root，且没有配置免密 sudo。请使用 root，或为该账户配置 NOPASSWD sudo 后再初始化。',
    };
  }

  async bootstrap({ content, localBinary, remoteBinaryTmp = '', configPath = '/etc/frp/frps.toml', unitName = 'frps', onProgress, shouldCancel }) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器', steps: [] };
    configPath = validConfigPath(configPath) || '/etc/frp/frps.toml';
    const steps = [];
    const report = (stage, text, percent) => {
      const step = { stage, text, percent };
      steps.push(step);
      if (onProgress) { try { onProgress(step); } catch { /* ignore */ } }
    };

    const initialRemoteTmp = String(remoteBinaryTmp || '').trim();
    const sudo = await this.detectSudo();
    if (!sudo.ok) {
      if (initialRemoteTmp) await this.exec(`rm -f ${shellQuote(initialRemoteTmp)} 2>/dev/null || true`, 5000).catch(() => {});
      return { ok: false, error: sudo.error, steps };
    }
    const prefix = sudo.prefix;
    // 取消支持：shouldCancel 由上层（server:bootstrap）通过取消令牌提供。
    // 每个关键步骤之间检查一次，取消即回滚已做的部分。
    const cancel = () => !!(shouldCancel && shouldCancel());
    const rollback = { prefix, remoteTmp: initialRemoteTmp, installedBinary: false, wroteConfig: false, backup: '', configPath, serviceName: unitName, unitInstalled: false };
    const abort = async () => {
      report('cancel', '已取消，正在清理已安装的内容…', 0);
      await this._rollbackBootstrap(rollback);
      return { ok: false, cancelled: true, error: '初始化已取消', steps };
    };
    if (cancel()) return abort();
    // 进度条区间：下载 1-8（在 server:bootstrap 里）→ 检查 10 → 上传 12-60 →
    // 安装 62 → 配置 72 → 服务 80-84 → 启动 90 → 验证 95 → 100。
    report('check', '检查服务器权限与架构', 10);

    const arch = normalizeArch((this.info && this.info.arch) || '');
    let binary = firstLine((await this.exec('command -v frps 2>/dev/null || true', 6000)).stdout);
    if (!binary && this.info && this.info.binaryPath && this.info.binaryPath !== 'frps') binary = this.info.binaryPath;

    if (!binary) {
      if (!arch || !['amd64', 'arm64'].includes(arch)) {
        return { ok: false, error: `暂不支持服务器架构 ${arch || 'unknown'}，仅支持 amd64 / arm64`, steps };
      }
      let remoteTmp = String(remoteBinaryTmp || '').trim();
      if (remoteTmp) {
        rollback.remoteTmp = remoteTmp;
        report('upload', '服务器已直连下载并校验 frps，跳过上传', 60);
      } else {
        if (!localBinary || !fs.existsSync(localBinary)) {
          return { ok: false, error: `本机没有可用的 ${arch} 版 frps 二进制，无法自动上传`, steps };
        }
        remoteTmp = `/tmp/frps-console-frps-${Date.now()}`;
        rollback.remoteTmp = remoteTmp;
        if (cancel()) return abort();
        /* 支持两种本地输入：
         * 1) 已内置/缓存的压缩 frps.gz（~6.5 MB）：远端有 gzip 时直接上传解压，不写只读安装目录；
         * 2) 裸 frps 二进制（~18 MB）：本机 gzip 压缩后再上传，缩减 65% 传输体积。 */
        const alreadyGzip = /\.gz$/i.test(localBinary);
        let uploadSource = localBinary;
        let uploadDest = remoteTmp;
        let useGzip = false;
        let localTempRaw = '';
        const hasGzip = firstLine((await this.exec('command -v gzip >/dev/null 2>&1 && echo yes || true', 5000)).stdout) === 'yes';
        if (alreadyGzip) {
          if (hasGzip) {
            uploadSource = localBinary;
            uploadDest = `${remoteTmp}.gz`;
            useGzip = true;
          } else {
            // 极少数极简容器没有 gzip：本机临时解压后上传裸二进制
            localTempRaw = path.join(os.tmpdir(), `frps-raw-${Date.now()}`);
            fs.writeFileSync(localTempRaw, zlib.gunzipSync(fs.readFileSync(localBinary)));
            uploadSource = localTempRaw;
            uploadDest = remoteTmp;
            useGzip = false;
          }
        } else if (hasGzip) {
          try {
            const gzPath = `${localBinary}.gz`;
            const binStat = fs.statSync(localBinary);
            let needPack = true;
            if (fs.existsSync(gzPath)) {
              const gzStat = fs.statSync(gzPath);
              if (gzStat.size > 512 * 1024 && gzStat.mtimeMs >= binStat.mtimeMs) needPack = false;
            }
            if (needPack) {
              fs.writeFileSync(gzPath, zlib.gzipSync(fs.readFileSync(localBinary), { level: 6 }));
            }
            if (fs.existsSync(gzPath) && fs.statSync(gzPath).size < binStat.size) {
              uploadSource = gzPath;
              uploadDest = `${remoteTmp}.gz`;
              useGzip = true;
            }
          } catch { /* 压缩失败则直接上传原文件 */ }
        }
        const totalMbInit = Math.max(1, Math.round(fs.statSync(uploadSource).size / 1048576));
        report('upload', `上传 frps（${arch}${useGzip ? '，已压缩' : ''}，约 ${totalMbInit} MB）`, 12);
        let lastPercent = -1;
        let lastMb = -1;
        let upload;
        try {
          upload = await this.uploadFile(uploadSource, uploadDest, (transferred, total) => {
            const percent = total ? 12 + Math.round((transferred / total) * 46) : 12;
            const mb = (transferred / 1048576).toFixed(1);
            const totalMb = Math.max(1, (total / 1048576)).toFixed(1);
            if (percent === lastPercent && mb === lastMb) return;
            lastPercent = percent;
            lastMb = mb;
            if (onProgress) { try { onProgress({ stage: 'upload', text: `上传 frps ${mb} / ${totalMb} MB`, percent }); } catch { /* ignore */ } }
          });
        } finally {
          if (localTempRaw) { try { fs.unlinkSync(localTempRaw); } catch { /* ignore */ } }
        }
        if (cancel()) {
          if (useGzip) await this.exec(`rm -f ${shellQuote(uploadDest)} 2>/dev/null || true`, 5000).catch(() => {});
          return abort();
        }
        if (!upload.ok) {
          await this.exec(`rm -f ${shellQuote(uploadDest)} 2>/dev/null || true`, 5000).catch(() => {});
          return { ok: false, error: upload.error, steps };
        }
        if (useGzip) {
          report('upload', '服务器解压 frps…', 60);
          const gunzip = await this.exec(`gzip -dc ${shellQuote(uploadDest)} > ${shellQuote(remoteTmp)} && rm -f ${shellQuote(uploadDest)}`, 20000);
          if (!gunzip.ok) {
            await this.exec(`rm -f ${shellQuote(uploadDest)} ${shellQuote(remoteTmp)} 2>/dev/null || true`, 5000).catch(() => {});
            return { ok: false, error: `服务器解压 frps 失败：${(gunzip.stderr || gunzip.stdout || '未知错误').trim()}`, steps };
          }
        }
      }

      report('install', '安装 frps 到 /usr/local/bin/frps', 62);
      let install = await this.exec(`${prefix}install -m 755 ${shellQuote(remoteTmp)} /usr/local/bin/frps`, 20000);
      if (!install.ok) {
        install = await this.exec(`${prefix}mkdir -p /usr/local/bin && ${prefix}install -m 755 ${shellQuote(remoteTmp)} /usr/local/bin/frps`, 20000);
      }
      await this.exec(`rm -f ${shellQuote(remoteTmp)} 2>/dev/null || true`, 6000);
      rollback.remoteTmp = '';
      if (!install.ok) {
        return { ok: false, error: `安装 frps 失败：${(install.stderr || install.stdout || '未知错误').trim()}`, steps };
      }
      rollback.installedBinary = true;
      binary = '/usr/local/bin/frps';
      if (cancel()) return abort();
    } else {
      report('check', `检测到已安装 frps：${binary}`, 10);
    }

    const configDir = configPath.replace(/\/[^/]+$/, '') || '/etc/frp';
    if (cancel()) return abort();
    report('config', `写入配置 ${configPath}`, 72);
    let result = await this.exec(`${prefix}mkdir -p ${shellQuote(configDir)}`, 10000);
    if (!result.ok) return { ok: false, error: `创建配置目录失败：${(result.stderr || '权限不足').trim()}`, steps };

    const tmpConfig = '/tmp/frps-console-frps.toml';
    const base64 = Buffer.from(content, 'utf8').toString('base64');
    result = await this.exec(`base64 -d > ${tmpConfig}`, 15000, { stdin: `${base64}\n` });
    if (!result.ok) return { ok: false, error: `写入临时配置失败：${(result.stderr || '未知错误').trim()}`, steps };

    const verify = await this.exec(`${shellQuote(binary)} verify -c ${tmpConfig}`, 15000);
    const verifyText = `${verify.stdout}\n${verify.stderr}`;
    if (!verify.ok && !/unknown command|not supported|no such file/i.test(verifyText)) {
      return { ok: false, error: `配置校验未通过：${(verify.stderr || verify.stdout || 'frps verify 失败').trim()}`, steps };
    }

    const existing = await this.exec(`test -f ${shellQuote(configPath)} && echo yes || true`, 6000);
    let backup = '';
    if (firstLine(existing.stdout) === 'yes') {
      const stamp = firstLine((await this.exec('date +%Y%m%d-%H%M%S', 6000)).stdout);
      backup = `${configPath}.bak-${stamp || 'manual'}`;
      result = await this.exec(`${prefix}cp -p ${shellQuote(configPath)} ${shellQuote(backup)}`, 10000);
      if (!result.ok) return { ok: false, error: `备份原配置失败：${(result.stderr || '未知错误').trim()}`, steps };
    }
    /* frps.toml 里有 auth.token 和面板口令，不能让同机其他用户读到。 */
    result = await this.exec(`${prefix}install -m 600 ${tmpConfig} ${shellQuote(configPath)}`, 10000);
    await this.exec(`rm -f ${tmpConfig} 2>/dev/null || true`, 6000);
    if (!result.ok) return { ok: false, error: `写入配置失败：${(result.stderr || '权限不足').trim()}`, steps };
    this.configPath = configPath;
    rollback.wroteConfig = true;
    rollback.backup = backup;
    if (cancel()) return abort();

    const systemdOk = firstLine((await this.exec('[ -d /run/systemd/system ] && echo yes || true', 6000)).stdout) === 'yes';
    let serviceName = (this.info && this.info.hasUnit && this.info.serviceName) || unitName;

    if (systemdOk && this.info && this.info.hasUnit) {
      report('service', `停止旧的 ${serviceName}.service`, 80);
      await this.sudoSystemctl('stop', shellQuote(serviceName));
      await sleep(600);
    }

    if (this.info && this.info.processAlive && !this.info.docker && this.info.pids && this.info.pids.length) {
      report('service', '停止旧的 frps 进程，避免端口冲突', 81);
      const killList = this.info.pids.join(' ');
      await this.exec(`${prefix}kill ${killList} 2>/dev/null || true`, 8000);
      await sleep(900);
      const stillAlive = firstLine((await this.exec(`for pid in ${killList}; do [ -d /proc/$pid ] && echo $pid; done`, 6000)).stdout);
      if (stillAlive) {
        await this.exec(`${prefix}kill -9 ${killList} 2>/dev/null || true`, 8000);
        await sleep(500);
      }
    }

    report('service', '配置 frps 系统服务', 84);
    /* 「启动成功」不等于「重启后还在」。enable 的返回值以前被 `|| true` 吞掉，
     * 结果是装完一切正常、直到某天服务器重启才发现 7000 不通。 */
    let bootWarning = '';
    let enabledState = '';
    if (systemdOk) {
      // 始终重写 unit，修正历史上错误的 ExecStart（例如把 echo 当成配置路径）
      const unit = [
        '[Unit]',
        'Description=frp server',
        'After=network-online.target',
        'Wants=network-online.target',
        '',
        '[Service]',
        'Type=simple',
        'Restart=on-failure',
        'RestartSec=5s',
        `ExecStart=${binary} -c ${configPath}`,
        '',
        '[Install]',
        'WantedBy=multi-user.target',
        '',
      ].join('\n');
      const unitB64 = Buffer.from(unit, 'utf8').toString('base64');
      const tmpUnit = '/tmp/frps-console-frps.service';
      result = await this.exec(`base64 -d > ${tmpUnit} && ${prefix}install -m 644 ${tmpUnit} /etc/systemd/system/${shellQuote(serviceName)}.service && rm -f ${tmpUnit}`, 15000, { stdin: `${unitB64}\n` });
      if (!result.ok) return { ok: false, error: `创建 systemd 服务失败：${(result.stderr || '权限不足').trim()}`, steps };
      rollback.unitInstalled = true;
      rollback.serviceName = serviceName;
      await this.exec(`${prefix}systemctl daemon-reload`, 15000);
      const enable = await this.exec(`${prefix}systemctl enable -- ${shellQuote(serviceName)} 2>&1`, 15000);
      enabledState = firstLine((await this.exec(`${prefix}systemctl is-enabled -- ${shellQuote(serviceName)} 2>/dev/null || true`, 8000)).stdout);
      if (enabledState !== 'enabled') {
        const why = (enable.stderr || enable.stdout || '').trim().split(/\r?\n/).filter(Boolean)[0] || '';
        bootWarning = `frps 已在运行，但没能设成开机自启（systemctl is-enabled = ${enabledState || 'unknown'}）${why ? `：${why}` : ''}。服务器重启后需要手动执行 systemctl start ${serviceName}`;
      }

      if (cancel()) return abort();
      report('start', `启动 ${serviceName}.service`, 90);
      const start = await this.sudoSystemctl('restart', shellQuote(serviceName));
      if (!start.ok) {
        return { ok: false, error: `启动 frps 失败：${(start.stderr || start.stdout || 'systemctl 执行失败').trim()}`, steps };
      }
    } else {
      bootWarning = '当前系统没有 systemd，frps 以 nohup 方式临时运行——服务器重启后不会自动启动。建议改用 systemd 或用 docker --restart=always 托管。';
      report('start', '以 nohup 方式启动 frps', 90);
      const command = `setsid nohup ${shellQuote(binary)} -c ${shellQuote(configPath)} >> /var/log/frps.log 2>&1 < /dev/null & echo started`;
      const start = await this.exec(command, 12000);
      if (!start.ok) {
        return { ok: false, error: `启动 frps 失败：${(start.stderr || start.stdout || '未知错误').trim()}`, steps };
      }
    }

    report('verify', '检查 frps 运行状态', 95);
    let after = null;
    let unitState = '';
    for (let attempt = 0; attempt < 6; attempt += 1) {
      await sleep(1200);
      if (cancel()) return abort();
      after = await this.inspect();
      if (systemdOk) {
        unitState = firstLine((await this.exec(`systemctl is-active -- ${shellQuote(serviceName)} 2>/dev/null || true`, 6000)).stdout);
        if (unitState === 'active' && after.ok && after.info && after.info.status === 'running') break;
      } else if (after.ok && after.info && after.info.status === 'running' && after.info.binaryPath === binary) {
        break;
      }
    }
    if (!after || !after.ok || !after.info || after.info.status !== 'running') {
      const logs = firstLine((await this.exec(`journalctl -u ${shellQuote(serviceName)} -n 20 --no-pager 2>/dev/null || tail -n 20 /var/log/frps.log 2>/dev/null || true`, 8000)).stdout);
      return { ok: false, error: `frps 已安装但未确认运行，请展开实时日志排查${logs ? `：${logs}` : ''}`, steps, configPath, logs };
    }
    if (systemdOk && unitState !== 'active') {
      const logs = (await this.exec(`journalctl -u ${shellQuote(serviceName)} -n 20 --no-pager 2>/dev/null || true`, 8000)).stdout.trim();
      return { ok: false, error: `frps.service 未处于 active 状态（${unitState || 'unknown'}）${logs ? `：${logs.split(/\r?\n/).filter(Boolean).slice(-3).join(' / ')}` : ''}`, steps, configPath, logs };
    }
    if (!systemdOk && after.info.binaryPath !== binary) {
      return { ok: false, error: `frps 未按新配置启动（当前进程 ${after.info.binaryPath || 'unknown'}）`, steps, configPath };
    }
    report('done', '初始化完成，frps 已运行', 100);
    // 自动放开 frps 监听端口（ufw / firewalld / iptables），防止被防火墙拦截。
    const firewall = await this.openFirewallPorts(this.configPorts(content));
    return {
      ok: true,
      arch,
      binary,
      configPath,
      backup,
      serviceName,
      via: systemdOk ? 'systemd' : 'nohup',
      // 开机自启是否真的设上了：true 才算「重启后隧道会自己回来」
      bootEnabled: systemdOk ? enabledState === 'enabled' : false,
      bootWarning,
      steps,
      info: after.info,
      firewall,
    };
  }

  // 取消初始化时回滚：删临时文件/已装二进制/已建 unit，恢复或删除已写的配置。
  // state 由 bootstrap 在推进过程中逐步填充（见 bootstrap 内 rollback 对象）。
  async _rollbackBootstrap(state) {
    const prefix = state.prefix || '';
    const cmds = [];
    if (state.remoteTmp) cmds.push(`rm -f ${shellQuote(state.remoteTmp)} 2>/dev/null || true`);
    if (state.installedBinary) cmds.push(`${prefix}rm -f /usr/local/bin/frps 2>/dev/null || true`);
    if (state.unitInstalled && state.serviceName) {
      cmds.push(`${prefix}systemctl stop ${shellQuote(state.serviceName)} 2>/dev/null || true`);
      cmds.push(`${prefix}systemctl disable ${shellQuote(state.serviceName)} 2>/dev/null || true`);
      cmds.push(`${prefix}rm -f ${shellQuote(`/etc/systemd/system/${state.serviceName}.service`)} 2>/dev/null || true`);
      cmds.push(`${prefix}systemctl daemon-reload 2>/dev/null || true`);
    }
    if (state.wroteConfig && state.configPath) {
      if (state.backup) cmds.push(`${prefix}cp -p ${shellQuote(state.backup)} ${shellQuote(state.configPath)} 2>/dev/null || true`);
      else cmds.push(`${prefix}rm -f ${shellQuote(state.configPath)} 2>/dev/null || true`);
    }
    for (const cmd of cmds) { try { await this.exec(cmd, 8000); } catch { /* ignore */ } }
    return { rolledBack: cmds.length > 0 };
  }

  // 卸载 frps：停止并禁用服务、删 unit、删二进制；配置默认备份后删除（可恢复）。
  async uninstall({ removeConfig = true } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return { ok: false, error: sudo.error };
    const prefix = sudo.prefix;
    const steps = [];
    const report = (text) => steps.push(text);
    const bin = firstLine((await this.exec('command -v frps 2>/dev/null || true', 6000)).stdout)
      || ((this.info && this.info.binaryPath && this.info.binaryPath !== 'frps') ? this.info.binaryPath : '');
    const serviceName = (this.info && this.info.hasUnit && this.info.serviceName) || 'frps';
    const systemdOk = firstLine((await this.exec('[ -d /run/systemd/system ] && echo yes || true', 6000)).stdout) === 'yes';
    const hasUnit = systemdOk && !!(this.info && this.info.hasUnit);

    if (hasUnit) {
      report(`停止 ${serviceName}.service`);
      await this.sudoSystemctl('stop', shellQuote(serviceName)).catch(() => {});
      report(`禁用并删除 ${serviceName}.service`);
      await this.exec(`${prefix}systemctl disable ${shellQuote(serviceName)} 2>/dev/null || true`, 10000);
      await this.exec(`${prefix}rm -f /etc/systemd/system/${shellQuote(serviceName)}.service`, 10000);
      await this.exec(`${prefix}systemctl daemon-reload`, 12000);
    }
    if (this.info && this.info.processAlive && this.info.pids && this.info.pids.length) {
      report('停止 frps 进程');
      await this.exec(`${prefix}kill ${this.info.pids.join(' ')} 2>/dev/null || true`, 8000);
      await sleep(800);
    }

    if (bin) {
      report(`删除二进制 ${bin}`);
      await this.exec(`${prefix}rm -f ${shellQuote(bin)}`, 10000);
    }

    let configBackup = '';
    if (this.configPath) {
      if (removeConfig) {
        const stamp = firstLine((await this.exec('date +%Y%m%d-%H%M%S', 6000)).stdout);
        configBackup = `${this.configPath}.bak-uninstalled-${stamp || 'manual'}`;
        await this.exec(`${prefix}cp -p ${shellQuote(this.configPath)} ${shellQuote(configBackup)} 2>/dev/null || true`, 10000);
        await this.exec(`${prefix}rm -f ${shellQuote(this.configPath)}`, 10000);
        report(`配置已备份到 ${configBackup} 后删除`);
      } else {
        report(`保留配置 ${this.configPath}`);
      }
    }

    await this.inspect().catch(() => {});
    return { ok: true, removedBinary: bin || '', serviceName, configBackup, steps };
  }

  // 安装并启用防火墙（服务器当前没有 ufw/firewalld/iptables 时调用）。
  // 按发行版选 ufw（Debian/Ubuntu）或 firewalld（RHEL/CentOS/Fedora/Rocky/Alma）。
  // 安装后先放行 SSH 端口避免把自己踢下线，再放行传入的 frps/代理端口，最后启用。
  async installFirewall(ports) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return { ok: false, error: sudo.error };
    const prefix = sudo.prefix;
    const sshPort = Number(this.port) || 22;
    const all = [{ port: sshPort, proto: 'tcp', label: 'SSH' }, ...(ports || [])];

    const osRelease = await this.exec('cat /etc/os-release 2>/dev/null | grep -E "^ID=" | head -n 1 || true', 6000);
    const id = (osRelease.stdout || '').trim().toLowerCase();
    const isRhel = /rhel|centos|fedora|rocky|almalinux|alma|openeuler/.test(id);

    if (isRhel) {
      const install = await this.exec(`command -v firewall-cmd >/dev/null 2>&1 && echo installed || (${prefix}yum install -y firewalld 2>/dev/null || ${prefix}dnf install -y firewalld 2>/dev/null)`, 120000);
      if (!install.ok) return { ok: false, error: `安装 firewalld 失败：${firstLine(install.stderr || install.stdout)}` };
      await this.exec(`${prefix}systemctl enable --now firewalld 2>/dev/null || ${prefix}service firewalld start 2>/dev/null || true`, 20000);
      await sleep(1500);
      const opened = [];
      const notes = [];
      for (const { port, proto, label } of all) {
        const r = await this.exec(`${prefix}firewall-cmd --permanent --add-port=${port}/${proto} 2>&1`, 15000);
        const msg = `${r.stdout || ''}${r.stderr || ''}`;
        if (r.ok || /ALREADY_ENABLED/i.test(msg)) opened.push(`${label}(${port}/${proto})`);
        else notes.push(`${label}(${port}/${proto}) 开端口失败：${firstLine(r.stderr || r.stdout)}`);
      }
      await this.exec(`${prefix}firewall-cmd --reload 2>/dev/null || true`, 15000);
      return { ok: opened.length > 0, manager: 'firewalld', opened, notes };
    }

    // 默认 ufw（Debian/Ubuntu 系）
    const install = await this.exec(`command -v ufw >/dev/null 2>&1 && echo installed || ${prefix}apt-get install -y ufw 2>/dev/null`, 120000);
    if (!install.ok) return { ok: false, error: `安装 ufw 失败：${firstLine(install.stderr || install.stdout)}` };
    const opened = [];
    const notes = [];
    for (const { port, proto, label } of all) {
      const r = await this.exec(`${prefix}ufw allow ${port}/${proto} 2>&1`, 15000);
      const msg = `${r.stdout || ''}${r.stderr || ''}`;
      if (r.ok || /Rule added|Skipping adding existing rule/i.test(msg)) opened.push(`${label}(${port}/${proto})`);
      else notes.push(`${label}(${port}/${proto}) 开端口失败：${firstLine(r.stderr || r.stdout)}`);
    }
    const enable = await this.exec(`${prefix}ufw --force enable 2>&1`, 20000);
    if (!enable.ok) {
      return { ok: false, error: `启用 ufw 失败：${firstLine(enable.stderr || enable.stdout)}（端口已放行，但防火墙未启用）`, manager: 'ufw', opened, notes };
    }
    return { ok: opened.length > 0, manager: 'ufw', opened, notes };
  }

  async readConfig() {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    if (!this.configPath) return { ok: false, error: '未找到 frps 配置文件（支持 /etc/frp/frps.toml 等常见路径）' };
    const result = await this.exec(`cat ${shellQuote(this.configPath)}`, 12000);
    if (!result.ok) {
      const raw = String(result.stderr || '').trim();
      /* cat 的英文原话（No such file or directory）对用户没有信息量，
       * 而且「文件没了」和「权限不够」要用完全不同的说法。 */
      if (/No such file or directory|not found/i.test(raw)) {
        return { ok: false, error: `服务器上没有这个配置文件：${this.configPath}（可能被删掉或改名了，也可能 frps 用的是别的路径）`, missing: true };
      }
      if (/Permission denied/i.test(raw)) {
        return { ok: false, error: `没有权限读取 ${this.configPath}（当前 SSH 用户读不了这个文件）`, denied: true };
      }
      return { ok: false, error: raw || '读取配置文件失败' };
    }
    return { ok: true, path: this.configPath, content: result.stdout };
  }

  /* 用服务器自己的 frps 校验一份配置文件（服务器上的文件被人手改过时用得上）。
   * 返回 { ok, skipped, message }：没有 frps 二进制、或 frps 不支持 verify 时算「跳过」。 */
  async verifyConfigFile(file = this.configPath) {
    const cmd = await this.verifyCommandFor(file).catch(() => '');
    if (!cmd) return { ok: true, skipped: true, message: '' };
    const r = await this.exec(cmd, 15000).catch(() => ({ ok: true, stdout: '', stderr: '' }));
    const message = `${r.stdout || ''}\n${r.stderr || ''}`.trim();
    if (r.ok || /unknown command|not supported|no such file/i.test(message)) return { ok: true, message };
    const lines = message.split('\n').map((s) => s.trim()).filter(Boolean);
    return { ok: false, message: lines.slice(-2).join(' ') || 'frps verify 未通过' };
  }

  async verifyCommandFor(remoteFile) {
    const info = this.info || {};
    if (info.dockerRunning && info.docker) {
      return `docker exec ${shellQuote(info.docker.name)} frps verify -c ${shellQuote(remoteFile)}`;
    }
    const binResult = await this.exec('command -v frps 2>/dev/null || true', 6000);
    const bin = firstLine(binResult.stdout) || info.binaryPath;
    if (!bin) return '';
    return `${shellQuote(bin)} verify -c ${shellQuote(remoteFile)}`;
  }

  // 从配置内容里提取需要监听的端口（用于端口冲突预检 + 自动开防火墙）。
  configPorts(content) {
    const parsed = frpsParseConfig(String(content || ''));
    if (!parsed.ok) return [];
    const s = frpsSummary(parsed.data);
    const ports = [];
    if (s.bindPort) ports.push({ port: s.bindPort, proto: 'tcp', label: 'bindPort' });
    /* bindPort 的 UDP 只有配了 kcp / quic 才真的在监听（wss/websocket、tcp 传输都不占 UDP）。
     * 无条件加一条 udp 会让端口矩阵得出「没有程序在这个端口监听」的假告警。 */
    if (s.bindPort && (s.kcpBindPort || s.quicBindPort)) ports.push({ port: s.bindPort, proto: 'udp', label: 'bindPort(UDP)' });
    if (s.webPort && s.webPort !== s.bindPort) ports.push({ port: s.webPort, proto: 'tcp', label: 'Dashboard' });
    if (s.vhostHTTPPort) ports.push({ port: s.vhostHTTPPort, proto: 'tcp', label: 'vhostHTTPPort' });
    if (s.vhostHTTPSPort) ports.push({ port: s.vhostHTTPSPort, proto: 'tcp', label: 'vhostHTTPSPort' });
    if (s.tcpmuxHTTPConnectPort) ports.push({ port: s.tcpmuxHTTPConnectPort, proto: 'tcp', label: 'tcpmuxHTTPConnectPort' });
    return ports;
  }

  /* 读出服务器上正在监听的 TCP / UDP 端口集合。
   * 判定「端口被拦」时必须先分清「程序没监听」和「防火墙拦了」——
   * 这一步提供的就是 S1（监听）信号。 */
  async readListenPorts() {
    const cmd = [
      'echo @@TCP',
      "(ss -lnt 2>/dev/null || netstat -lnt 2>/dev/null) | awk '{print $4}'",
      'echo @@UDP',
      "(ss -lun 2>/dev/null || netstat -lun 2>/dev/null) | awk '{print $4}'",
    ].join('; ');
    const out = { tcp: new Set(), udp: new Set() };
    const result = await this.exec(cmd, 12000);
    const text = String((result && result.stdout) || '');
    let bucket = null;
    for (const raw of text.split(/\r?\n/)) {
      const line = raw.trim();
      if (line === '@@TCP') { bucket = out.tcp; continue; }
      if (line === '@@UDP') { bucket = out.udp; continue; }
      if (!bucket || !line) continue;
      // ss 里是 0.0.0.0:7000 / [::]:7000 / 127.0.0.1%lo:4096；netstat 里是 0.0.0.0:7000
      const m = /[:.](\d{1,5})$/.exec(line);
      if (!m) continue;
      const port = Number(m[1]);
      if (Number.isInteger(port) && port > 0 && port <= 65535) bucket.add(port);
    }
    return out;
  }

  // 解析 `ss -lntp` / `netstat -ltnp`，取每条监听端口的进程名与 PID（PID 用于 kill 占用者）。
  parseListeners(text) {
    const listeners = [];
    for (const line of String(text || '').split(/\r?\n/)) {
      const match = /:(\d{1,5})\s+\S+\s+users:\(\(\"?([^"\),\s]+)/.exec(line);
      if (!match) continue;
      const pids = [];
      for (const pm of line.matchAll(/pid=(\d+)/g)) pids.push(Number(pm[1]));
      listeners.push({ port: Number(match[1]), process: match[2], pid: pids[0] || null, pids });
    }
    return listeners;
  }

  // 检查新配置要监听的 TCP 端口是否已被非 frps 进程占用（结构化结果，含 PID，供 kill / 换端口决策）。
  async portConflictDetails(ports) {
    const tcpPorts = (ports || []).filter((p) => p.proto === 'tcp');
    if (!tcpPorts.length) return [];
    const result = await this.exec('ss -lntp 2>/dev/null || netstat -ltnp 2>/dev/null', 12000);
    const listeners = this.parseListeners(result.stdout || '');
    const out = [];
    for (const { port, label } of tcpPorts) {
      if (!port) continue;
      const hit = listeners.find((l) => l.port === port && l.process && !/^frps/i.test(l.process));
      if (hit) out.push({ port, label, process: hit.process, pids: hit.pids || [] });
    }
    return out;
  }

  // 结构化的文案版本，供「保存配置」时直接报给用户。
  async portConflicts(ports) {
    const details = await this.portConflictDetails(ports);
    return details.map((d) => `${d.label}（${d.port}）已被 ${d.process} 占用`);
  }

  // 检查服务器上某个 TCP 端口是否已被监听（供「公网端口」检测按钮用）。
  async checkPortInUse(port) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const n = Number(port);
    if (!Number.isInteger(n) || n < 1 || n > 65535) return { ok: false, error: '端口无效' };
    const result = await this.exec('ss -lntp 2>/dev/null || netstat -ltnp 2>/dev/null', 12000);
    const listeners = this.parseListeners(result.stdout || '');
    const hits = listeners.filter((l) => l.port === n);
    const hit = hits.find((l) => l.process) || hits[0] || null;
    return {
      ok: true,
      inUse: !!hit,
      process: hit ? hit.process : null,
      pid: hit ? hit.pid : null,
      pids: hit ? (hit.pids || []) : [],
      listeners: hits,
    };
  }

  // 检测服务器防火墙类型与运行状态（ufw / firewalld / 裸 iptables / 无）。
  // 单次 SSH 往返完成全部探测，替代旧版最多 5 次串行 exec。
  async detectFirewall() {
    if (!this.connected) return { manager: 'none', active: false, statusText: '尚未连接服务器' };
    const script = [
      'if command -v ufw >/dev/null 2>&1; then',
      '  if ufw status 2>/dev/null | head -n 1 | grep -qi "status: active"; then echo "UFW_ACTIVE"; exit 0; fi',
      '  UFW_HAS=1',
      'fi',
      'if command -v firewall-cmd >/dev/null 2>&1; then',
      '  if firewall-cmd --state 2>/dev/null | grep -q "running"; then echo "FWD_ACTIVE"; exit 0; fi',
      '  FWD_HAS=1',
      'fi',
      'if [ "$UFW_HAS" = 1 ]; then echo "UFW_INACTIVE"; exit 0; fi',
      'if [ "$FWD_HAS" = 1 ]; then echo "FWD_INACTIVE"; exit 0; fi',
      'if command -v iptables >/dev/null 2>&1; then echo "IPTABLES"; exit 0; fi',
      'echo "NONE"',
    ].join('\n');
    const tag = firstLine((await this.exec(script, 10000)).stdout);
    if (tag === 'UFW_ACTIVE') return { manager: 'ufw', active: true, statusText: 'ufw 已启用（active）' };
    if (tag === 'FWD_ACTIVE') return { manager: 'firewalld', active: true, statusText: 'firewalld 正在运行' };
    if (tag === 'UFW_INACTIVE') return { manager: 'ufw', active: false, statusText: '已安装 ufw 但未启用（inactive），防火墙未拦截' };
    if (tag === 'FWD_INACTIVE') return { manager: 'firewalld', active: false, statusText: '已安装 firewalld 但未运行，防火墙未拦截' };
    if (tag === 'IPTABLES') return { manager: 'iptables', active: true, statusText: '使用 iptables（规则不持久化，重启后丢失）' };
    return { manager: 'none', active: false, statusText: '未检测到 ufw / firewalld / iptables' };
  }

  /* 查一个端口在当前启用的防火墙里是否已放行。
   * 返回 { ok, manager, active, allowed, detail }：
   *   allowed === true  → 已放行
   *   allowed === false → 没放行（可以一键放行）
   *   allowed === null  → 判断不了（例如只跑裸 iptables），UI 只说「无法判断」并给一键放行。
   * 目的：用户挑公网端口时，除了「服务器上有没有被占」「allowPorts 允不允许」，
   * 还得知道「防火墙放没放」——三层都过才算能用，少一层就是白配。 */
  async checkFirewallPort(port, proto = 'tcp') {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const n = Number(port);
    if (!Number.isInteger(n) || n < 1 || n > 65535) return { ok: false, error: '端口无效' };
    const p = proto === 'udp' ? 'udp' : 'tcp';
    const fw = await this.detectFirewall();
    if (!fw.active) {
      return { ok: true, manager: fw.manager, active: false, allowed: true, detail: '防火墙未启用，这个端口不会被本机防火墙拦截' };
    }
    if (fw.manager === 'ufw') {
      const r = await this.exec('ufw status 2>/dev/null || true', 12000);
      const verdict = ufwAllowsPort(r.stdout || '', n, p);
      return { ok: true, manager: 'ufw', active: true, ...verdict };
    }
    if (fw.manager === 'firewalld') {
      const r = await this.exec(`firewall-cmd --query-port=${n}/${p} 2>&1 || true`, 12000);
      const text = `${r.stdout || ''}${r.stderr || ''}`;
      if (/^yes/im.test(text)) return { ok: true, manager: 'firewalld', active: true, allowed: true, detail: `${n}/${p} 已在 firewalld 中放行` };
      if (/^no/im.test(text)) return { ok: true, manager: 'firewalld', active: true, allowed: false, detail: `${n}/${p} 不在 firewalld 的放行列表里` };
      return { ok: true, manager: 'firewalld', active: true, allowed: null, detail: firstLine(text) || '查询 firewalld 失败' };
    }
    if (fw.manager === 'iptables') {
      const r = await this.exec(`iptables -C INPUT -p ${p} --dport ${n} -j ACCEPT 2>&1 || true`, 12000);
      const text = `${r.stdout || ''}${r.stderr || ''}`;
      if (!text.trim()) return { ok: true, manager: 'iptables', active: true, allowed: true, detail: `iptables 里有 ${n}/${p} 的 ACCEPT 规则` };
      return { ok: true, manager: 'iptables', active: true, allowed: null, detail: 'iptables 规则较难判定，建议直接点放行' };
    }
    return { ok: true, manager: fw.manager, active: !!fw.active, allowed: null, detail: '无法判断当前防火墙状态' };
  }

  // 自动放开 frps 需要监听的端口（ufw / firewalld / 裸 iptables），防止被防火墙拦截。
  async openFirewallPorts(ports) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    if (!ports || !ports.length) return { ok: true, manager: 'none', opened: [], notes: ['没有可开的端口'] };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return { ok: false, error: sudo.error };
    const prefix = sudo.prefix;
    const opened = [];
    const notes = [];

    const ufwCheck = await this.exec('command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | head -n 1 || true', 8000);
    const ufwActive = /status: active/i.test(ufwCheck.stdout || '');
    if (ufwActive) {
      for (const { port, proto, label } of ports) {
        const r = await this.exec(`${prefix}ufw allow ${port}/${proto} 2>&1`, 15000);
        const msg = `${r.stdout || ''}${r.stderr || ''}`;
        if (r.ok || /Rule added|Skipping adding existing rule/i.test(msg)) opened.push(`${label}(${port}/${proto})`);
        else notes.push(`${label}(${port}/${proto}) 开端口失败：${firstLine(r.stderr || r.stdout)}`);
      }
      return { ok: opened.length > 0, manager: 'ufw', opened, notes };
    }

    const fwCheck = await this.exec('command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state 2>/dev/null || true', 8000);
    const fwRunning = /running/.test(fwCheck.stdout || '');
    if (fwRunning) {
      for (const { port, proto, label } of ports) {
        const r = await this.exec(`${prefix}firewall-cmd --permanent --add-port=${port}/${proto} 2>&1`, 15000);
        const msg = `${r.stdout || ''}${r.stderr || ''}`;
        if (r.ok || /ALREADY_ENABLED/i.test(msg)) opened.push(`${label}(${port}/${proto})`);
        else notes.push(`${label}(${port}/${proto}) 开端口失败：${firstLine(r.stderr || r.stdout)}`);
      }
      await this.exec(`${prefix}firewall-cmd --reload 2>/dev/null || true`, 15000);
      return { ok: opened.length > 0, manager: 'firewalld', opened, notes };
    }

    // 裸 iptables（规则不持久化，重启后丢失；仅兜底）
    for (const { port, proto, label } of ports) {
      const cmd = `${prefix}iptables -C INPUT -p ${proto} --dport ${port} -j ACCEPT 2>/dev/null || ${prefix}iptables -I INPUT -p ${proto} --dport ${port} -j ACCEPT`;
      const r = await this.exec(cmd, 15000);
      if (r.ok) opened.push(`${label}(${port}/${proto})`);
      else notes.push(`${label}(${port}/${proto}) 开端口失败：${firstLine(r.stderr || r.stdout)}`);
    }
    return { ok: opened.length > 0, manager: 'iptables', opened, notes };
  }

  // 手动放行任意端口/端口范围（用户输入，如 1-65500 / 8080 / 8000-9000,10000）。
  // proto 只支持 tcp/udp（ufw/firewalld/iptables 都按协议分开）。
  async openFirewallPortsManual(text, proto = 'tcp') {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const parsed = parsePortInput(text);
    if (!parsed.ok) return parsed;
    // proto 支持 tcp / udp / both（tcp+udp 同时放行）
    const protos = proto === 'both' ? ['tcp', 'udp'] : [(proto === 'udp' ? 'udp' : 'tcp')];
    const ranges = parsed.ranges;

    // 先探测防火墙状态，给用户明确反馈，而不是默默走到 iptables 兜底。
    const det = await this.detectFirewall();
    if (det.manager === 'none') {
      return { ok: false, manager: 'none', error: '服务器没有检测到防火墙（ufw/firewalld/iptables），请先「安装并启用防火墙」' };
    }
    if (!det.active) {
      return { ok: false, manager: det.manager, error: `防火墙（${det.manager}）未启用，不会拦截端口，无需放行` };
    }

    const sudo = await this.detectSudo();
    if (!sudo.ok) return { ok: false, error: sudo.error };
    const prefix = sudo.prefix;
    const opened = [];
    const notes = [];

    if (det.manager === 'ufw') {
      for (const protoSafe of protos) {
        for (const r of ranges) {
          const spec = r.start === r.end ? `${r.start}/${protoSafe}` : `${r.start}:${r.end}/${protoSafe}`;
          const rr = await this.exec(`${prefix}ufw allow ${spec} 2>&1`, 15000);
          const msg = `${rr.stdout || ''}${rr.stderr || ''}`;
          if (rr.ok || /Rule added|Skipping adding existing rule/i.test(msg)) opened.push(`${r.label}/${protoSafe}`);
          else notes.push(`${r.label}/${protoSafe} 放行失败：${firstLine(rr.stderr || rr.stdout)}`);
        }
      }
      return { ok: opened.length > 0, manager: 'ufw', opened, notes, ranges };
    }

    if (det.manager === 'firewalld') {
      for (const protoSafe of protos) {
        for (const r of ranges) {
          const spec = r.start === r.end ? `${r.start}/${protoSafe}` : `${r.start}-${r.end}/${protoSafe}`;
          const rr = await this.exec(`${prefix}firewall-cmd --permanent --add-port=${spec} 2>&1`, 15000);
          const msg = `${rr.stdout || ''}${rr.stderr || ''}`;
          if (rr.ok || /ALREADY_ENABLED/i.test(msg)) opened.push(`${r.label}/${protoSafe}`);
          else notes.push(`${r.label}/${protoSafe} 放行失败：${firstLine(rr.stderr || rr.stdout)}`);
        }
      }
      await this.exec(`${prefix}firewall-cmd --reload 2>/dev/null || true`, 15000);
      return { ok: opened.length > 0, manager: 'firewalld', opened, notes, ranges };
    }

    // 裸 iptables（规则不持久化，重启后丢失；仅兜底）
    for (const protoSafe of protos) {
      for (const r of ranges) {
        const dport = r.start === r.end ? `${r.start}` : `${r.start}:${r.end}`;
        const cmd = `${prefix}iptables -C INPUT -p ${protoSafe} --dport ${dport} -j ACCEPT 2>/dev/null || ${prefix}iptables -I INPUT -p ${protoSafe} --dport ${dport} -j ACCEPT`;
        const rr = await this.exec(cmd, 15000);
        if (rr.ok) opened.push(`${r.label}/${protoSafe}`);
        else notes.push(`${r.label}/${protoSafe} 放行失败：${firstLine(rr.stderr || rr.stdout)}`);
      }
    }
    return { ok: opened.length > 0, manager: 'iptables', opened, notes, ranges };
  }

  // 读防火墙「当前实际放行」的端口/范围规则（只读，不改任何规则）。
  // 返回结构化数组 [{ port, proto, spec }]，spec 是展示文本（如 '7000/tcp'、'8000:9000/tcp'）。
  async readFirewallAllowed(detOpt = null) {
    if (!this.connected) return [];
    const det = detOpt || await this.detectFirewall();
    const out = [];
    const seen = new Set();
    const push = (spec, proto, port) => {
      if (seen.has(spec)) return;
      seen.add(spec);
      out.push({ port, proto, spec });
    };

    if (det.manager === 'ufw' && det.active) {
      const r = await this.exec('ufw status 2>/dev/null || true', 8000);
      for (const line of String(r.stdout || '').split(/\r?\n/)) {
        const m = /^\s*([0-9]+(?::[0-9]+)?)\/(tcp|udp)\b/i.exec(line);
        if (!m) continue;
        const portPart = m[1];
        const port = portPart.includes(':') ? Number(portPart.split(':')[0]) : Number(portPart);
        push(`${portPart}/${m[2].toLowerCase()}`, m[2].toLowerCase(), port);
      }
      return out;
    }

    if (det.manager === 'firewalld' && det.active) {
      const r = await this.exec('firewall-cmd --list-ports 2>/dev/null || true', 8000);
      for (const tok of String(r.stdout || '').trim().split(/\s+/)) {
        const m = /^([0-9]+(?:-[0-9]+)?)\/(tcp|udp)$/i.exec(tok);
        if (!m) continue;
        push(`${m[1]}/${m[2].toLowerCase()}`, m[2].toLowerCase(), Number(m[1].split('-')[0]));
      }
      return out;
    }

    if (det.manager === 'iptables' && det.active) {
      const r = await this.exec('iptables -L INPUT -n --line-numbers 2>/dev/null || true', 8000);
      for (const line of String(r.stdout || '').split(/\r?\n/)) {
        if (!/^\s*\d+\s+ACCEPT\s+/i.test(line)) continue;
        const dm = /dpt(s)?:(\d+)(?::(\d+))?/.exec(line);
        if (!dm) continue;
        const pm = /\s(tcp|udp)\s/.exec(line);
        const proto = pm ? pm[1].toLowerCase() : 'tcp';
        push(`${dm[2]}${dm[3] ? `-${dm[3]}` : ''}/${proto}`, proto, Number(dm[2]));
      }
      return out;
    }

    return out;
  }

  // 撤销放行（按「规则 spec」删除，spec 直接来自 readFirewallAllowed 的输出，如 '7000/tcp'、'1:65535/tcp'）。
  // 按规则原文删，范围规则也能精确命中；按单端口删范围规则会报 Could not find，什么都删不掉。
  async closeFirewallRules(specs) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const list = (specs || []).map((s) => String(s || '').trim()).filter(Boolean);
    if (!list.length) return { ok: true, removed: [], notes: ['没有要删除的规则'] };
    // spec 只允许「端口 或 端口范围/协议」两种形式（ufw 用 ':'、firewalld 用 '-'），防注入。
    for (const spec of list) {
      if (!/^[0-9]+(?::[0-9]+)?\/(tcp|udp)$/i.test(spec) && !/^[0-9]+(?:-[0-9]+)?\/(tcp|udp)$/i.test(spec)) {
        return { ok: false, error: `规则格式不正确：${spec}` };
      }
    }
    const det = await this.detectFirewall();
    if (det.manager === 'none') return { ok: false, error: '服务器没有检测到防火墙' };
    if (!det.active) return { ok: false, error: `防火墙（${det.manager}）未启用，没有需要删除的规则` };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return { ok: false, error: sudo.error };
    const prefix = sudo.prefix;
    const removed = [];
    const notes = [];

    if (det.manager === 'ufw') {
      for (const spec of list) {
        // ufw delete 一条命令同时删 v4+v6；再删一次兜底（第二次找不到时忽略）。
        let hit = false;
        for (let i = 0; i < 2; i += 1) {
          const r = await this.exec(`${prefix}ufw delete allow ${spec} 2>&1`, 15000);
          const msg = `${r.stdout || ''}${r.stderr || ''}`;
          if (r.ok && /Rule deleted|Deleting/i.test(msg)) hit = true;
          else if (i === 0 && /Could not find/i.test(msg)) break; // 第一条就找不到，别再试第二次
        }
        if (hit) removed.push(spec);
        else notes.push(`${spec} 删除失败：规则不存在`);
      }
      return { ok: removed.length > 0, manager: 'ufw', removed, notes, error: removed.length ? undefined : (notes.join('；') || '没有规则被删除') };
    }

    if (det.manager === 'firewalld') {
      for (const spec of list) {
        const r = await this.exec(`${prefix}firewall-cmd --permanent --remove-port=${spec} 2>&1`, 15000);
        if (r.ok) removed.push(spec);
        else notes.push(`${spec} 删除失败：${firstLine(r.stderr || r.stdout)}`);
      }
      await this.exec(`${prefix}firewall-cmd --reload 2>/dev/null || true`, 15000);
      return { ok: removed.length > 0, manager: 'firewalld', removed, notes, error: removed.length ? undefined : (notes.join('；') || '没有规则被删除') };
    }

    // 裸 iptables（规则不持久化，重启后丢失；仅兜底）
    for (const spec of list) {
      const m = /^([0-9]+)(?:[:-]([0-9]+))?\/(tcp|udp)$/i.exec(spec);
      if (!m) { notes.push(`${spec} 删除失败：无法解析`); continue; }
      const dport = m[2] ? `${m[1]}:${m[2]}` : `${m[1]}`;
      const r = await this.exec(`${prefix}iptables -D INPUT -p ${m[3].toLowerCase()} --dport ${dport} -j ACCEPT 2>&1`, 15000);
      if (r.ok) removed.push(spec);
      else notes.push(`${spec} 删除失败：${firstLine(r.stderr || r.stdout)}`);
    }
    return { ok: removed.length > 0, manager: 'iptables', removed, notes, error: removed.length ? undefined : (notes.join('；') || '没有规则被删除') };
  }

  // 读当前配置并放开它要监听的端口（best-effort，出错返回 null，不阻断主流程）。
  async openFirewallForConfig() {
    try {
      const cfg = await this.readConfig();
      if (!cfg.ok) return null;
      const ports = this.configPorts(cfg.content);
      if (!ports.length) return null;
      return await this.openFirewallPorts(ports);
    } catch {
      return null;
    }
  }

  // ---- nginx 反代（方案 Y：nginx 在 80/443 终止 TLS，frps 只做 HTTP vhost）----

  /* 域名 → nginx ssl 目录名。通配符 `*.x` 换成 `wildcard.x`，避免路径歧义。 */
  nginxSslDir(domain) {
    return String(domain || '').replace(/^\*\./, 'wildcard.').replace(/[\\/:*?"<>|]/g, '_');
  }

  /* 探测服务器上的 nginx 状态 + 80/443 被谁占用 + 配置该写进哪个目录（单次 SSH RTT）。 */
  async detectNginxConfDir() {
    const res = await this.exec(
      'if [ -d /www/server/panel/vhost/nginx ]; then printf "/www/server/panel/vhost/nginx\\t宝塔面板\\n"; '
      + 'elif [ -d /etc/nginx/conf.d ]; then printf "/etc/nginx/conf.d\\t\\n"; '
      + 'elif [ -d /etc/nginx/sites-enabled ]; then printf "/etc/nginx/sites-enabled\\t\\n"; '
      + 'else printf "/etc/nginx/conf.d\\t\\n"; fi',
      6000,
    );
    const line = firstLine(res.stdout);
    if (!line) return { dir: '/etc/nginx/conf.d', managedBy: '' };
    const [dir = '/etc/nginx/conf.d', managedBy = ''] = line.split('\t');
    return { dir: dir.trim() || '/etc/nginx/conf.d', managedBy: managedBy.trim() };
  }

  /* 轻量判断：nginx 反代配置 frp-console.conf 是否存在。只跑两次 SSH 命令
   * （找配置目录 + test -f），不跑完整 detectNginx 的 ss/nginx -v。用于连服务器时
   * 快速同步「公网地址要不要带端口」。 */
  async nginxProxyConfigured() {
    if (!this.connected) return false;
    try {
      const confInfo = await this.detectNginxConfDir();
      const proxyConf = await this.exec(
        `([ -f ${shellQuote(`${confInfo.dir}/frp-console.conf`)} ] || [ -f ${shellQuote(CADDY_MANAGED_CONF)} ]) && echo yes || true`,
        6000,
      );
      return firstLine(proxyConf.stdout) === 'yes';
    } catch { return false; }
  }

  /* 某个端口在本机有没有监听（健康检查定因用，一条命令，不联网）。 */
  async hasListener(port) {
    if (!this.connected) return null;
    const res = await this.exec(`ss -lnt 2>/dev/null | grep -c ":${Number(port)} " || true`, 8000);
    if (!res || !res.ok) return null;
    const n = Number(String(res.stdout || '').trim());
    return Number.isFinite(n) ? n > 0 : null;
  }

  async detectNginxBinary() {
    if (this._nginxBinCache) return this._nginxBinCache;
    const res = await this.exec(
      'command -v nginx 2>/dev/null || ([ -x /www/server/nginx/sbin/nginx ] && echo /www/server/nginx/sbin/nginx) || true',
      6000,
    );
    const bin = firstLine(res.stdout);
    if (bin) this._nginxBinCache = bin;
    return bin;
  }

  async detectNginx() {
    if (!this.connected) return { installed: false, error: '尚未连接服务器' };
    if (this._detectNginxPromise) return this._detectNginxPromise;
    const p = this._detectNginxImpl().finally(() => {
      if (this._detectNginxPromise === p) this._detectNginxPromise = null;
    });
    this._detectNginxPromise = p;
    return p;
  }

  async _detectNginxImpl() {
    /* 将原 7~11 次串行 SSH 探测合并为 1 条远端脚本（1 RTT），海外 VPS 下探测耗时从 6~10s 降至 ~0.6s。 */
    const caddyConfQuoted = shellQuote(CADDY_MANAGED_CONF);
    const script = [
      'NGINX_BIN=$(command -v nginx 2>/dev/null || ([ -x /www/server/nginx/sbin/nginx ] && echo /www/server/nginx/sbin/nginx) || true)',
      'printf "@@FRP_NGINX_BIN@@\\n%s\\n" "$NGINX_BIN"',
      'printf "@@FRP_NGINX_VER@@\\n"',
      'if [ -n "$NGINX_BIN" ]; then "$NGINX_BIN" -v 2>&1 | head -n 1 || true; fi',
      'printf "@@FRP_SS@@\\n"',
      "ss -lntp 2>/dev/null | grep -E ':(80|443)\\s' || true",
      'printf "@@FRP_DOCKER@@\\n"',
      "if command -v docker >/dev/null 2>&1; then docker ps --format '{{.Names}}\\t{{.Image}}\\t{{.Ports}}' 2>/dev/null || true; fi",
      'CONF_DIR="/etc/nginx/conf.d"; MANAGED_BY=""',
      'if [ -d /www/server/panel/vhost/nginx ]; then CONF_DIR="/www/server/panel/vhost/nginx"; MANAGED_BY="宝塔面板"; elif [ -d /etc/nginx/conf.d ]; then CONF_DIR="/etc/nginx/conf.d"; elif [ -d /etc/nginx/sites-enabled ]; then CONF_DIR="/etc/nginx/sites-enabled"; fi',
      'printf "@@FRP_CONF_DIR@@\\n%s\\t%s\\n" "$CONF_DIR" "$MANAGED_BY"',
      'CADDY_BIN=$(command -v caddy 2>/dev/null || true)',
      'printf "@@FRP_CADDY_BIN@@\\n%s\\n" "$CADDY_BIN"',
      'printf "@@FRP_CADDY_VER@@\\n"',
      'if [ -n "$CADDY_BIN" ]; then "$CADDY_BIN" version 2>/dev/null | head -n 1 || true; fi',
      'printf "@@FRP_CADDY_CONF@@\\n"',
      `if [ -n "$CADDY_BIN" ] && [ -f ${caddyConfQuoted} ]; then echo "@@CADDY_EXISTS"; cat ${caddyConfQuoted} 2>/dev/null || true; fi`,
      'PROXY_CONF="$CONF_DIR/frp-console.conf"',
      'printf "@@FRP_PROXY_EXISTS@@\\n"',
      'if [ -f "$PROXY_CONF" ]; then echo yes; fi',
      'printf "@@FRP_PROXY_CONF@@\\n"',
      'if [ -f "$PROXY_CONF" ]; then cat "$PROXY_CONF" 2>/dev/null || true; fi',
      'printf "@@FRP_CERT_CHECK@@\\n"',
      'if [ -f "$PROXY_CONF" ]; then grep -oE \'ssl_certificate[[:space:]]+[^;]+;\' "$PROXY_CONF" 2>/dev/null | sed -E \'s/ssl_certificate[[:space:]]+//; s/;//\' | while read -r p; do [ -n "$p" ] && [ ! -f "$p" ] && echo "MISSING $p"; done; fi',
      'true',
    ].join('\n');

    const res = await this.exec(script, 15000);
    const MARKERS = new Set([
      '@@FRP_NGINX_BIN@@',
      '@@FRP_NGINX_VER@@',
      '@@FRP_SS@@',
      '@@FRP_DOCKER@@',
      '@@FRP_CONF_DIR@@',
      '@@FRP_CADDY_BIN@@',
      '@@FRP_CADDY_VER@@',
      '@@FRP_CADDY_CONF@@',
      '@@FRP_PROXY_EXISTS@@',
      '@@FRP_PROXY_CONF@@',
      '@@FRP_CERT_CHECK@@',
    ]);
    const sections = {};
    let curKey = null;
    for (const rawLine of String((res && res.stdout) || '').split(/\r?\n/)) {
      const trimmed = rawLine.trim();
      if (MARKERS.has(trimmed)) {
        curKey = trimmed;
        sections[curKey] = [];
      } else if (curKey) {
        sections[curKey].push(rawLine);
      }
    }
    const secText = (k) => (sections[k] || []).join('\n');

    const nginxBin = firstLine(secText('@@FRP_NGINX_BIN@@'));
    if (nginxBin) this._nginxBinCache = nginxBin;
    const installed = !!nginxBin;
    /* `nginx -v` 的输出是「nginx version: nginx/1.26.3」，两层前缀都要剥掉，
     * 否则界面写成「nginx/1.26.3 · 就绪」，看起来像版本号写重了。 */
    const version = installed
      ? firstLine(secText('@@FRP_NGINX_VER@@'))
        .replace(/^nginx version:\s*/i, '')
        .replace(/^nginx\//i, '')
        .trim()
      : '';
    const listeners = this.parseListeners(secText('@@FRP_SS@@'));
    const p80 = listeners.filter((l) => l.port === 80);
    const p443 = listeners.filter((l) => l.port === 443);
    const isHostNginxListener = (l) => installed && /^nginx$/i.test(String((l && l.process) || ''));
    const port80Conflict = p80.some((l) => !isHostNginxListener(l));
    const port443Conflict = p443.some((l) => !isHostNginxListener(l));
    let dockerContainers = [];
    if (port80Conflict || port443Conflict) {
      const dockerOut = secText('@@FRP_DOCKER@@').trim();
      if (dockerOut) {
        dockerContainers = dockerOut.split(/\r?\n/).filter(Boolean).map((line) => {
          const [name = '', image = '', ports = ''] = line.split('\t');
          return { name: name.trim(), image: image.trim(), ports: ports.trim() };
        });
      }
    }
    const confDirLine = firstLine(secText('@@FRP_CONF_DIR@@'));
    const [confDirRaw = '/etc/nginx/conf.d', managedByRaw = ''] = confDirLine.split('\t');
    const confInfo = { dir: confDirRaw.trim() || '/etc/nginx/conf.d', managedBy: managedByRaw.trim() };

    const caddyBin = firstLine(secText('@@FRP_CADDY_BIN@@'));
    const caddyInstalled = !!caddyBin;
    let caddyVersion = '';
    let caddyManaged = false;
    let caddyDomains = [];
    if (caddyInstalled) {
      caddyVersion = firstLine(secText('@@FRP_CADDY_VER@@')).split(/\s+/)[0].replace(/^v/i, '');
      const cmOut = secText('@@FRP_CADDY_CONF@@');
      if (cmOut.startsWith('@@CADDY_EXISTS')) {
        const cmText = cmOut.slice('@@CADDY_EXISTS'.length);
        if (cmText.includes('FRP-Console managed') || cmText.trim()) {
          caddyManaged = true;
          caddyDomains = parseCaddyDomains(cmText);
        }
      }
    }
    const gateway = classifyGateway({
      installed,
      managedBy: confInfo.managedBy,
      caddyManaged,
      caddyInstalled,
      p80,
      p443,
      dockerContainers,
    });
    const proxyConfigured = firstLine(secText('@@FRP_PROXY_EXISTS@@')) === 'yes';
    /* 我们的反代配置文件里到底写了哪些域名：健康检查要据此区分
     * 「nginx 压根没为这个域名配 443」和「frps 上没有这个路由」——
     * 前者报成后者会把用户引向排查错方向（1.2.60）。 */
    let serverNames = [];
    let certs = [];
    let missingCertFiles = [];
    if (proxyConfigured) {
      const text = secText('@@FRP_PROXY_CONF@@');
      const chkText = secText('@@FRP_CERT_CHECK@@');
      for (const line of text.split('\n')) {
        const nameMatch = line.match(/^\s*server_name\s+([^;]+);/);
        if (nameMatch) {
          for (const name of nameMatch[1].split(/\s+/)) {
            const v = name.trim().toLowerCase();
            if (v) serverNames.push(v);
          }
        }
        const certMatch = line.match(/^\s*ssl_certificate\s+([^;]+);/);
        if (certMatch) certs.push(certMatch[1].trim());
      }
      for (const line of chkText.split(/\r?\n/)) {
        const m = /^MISSING\s+(.+)$/.exec(line.trim());
        if (m) missingCertFiles.push(m[1].trim());
      }
    }
    return {
      installed,
      nginxBin,
      version,
      running: p80.length > 0 || p443.length > 0,
      port80By: p80.map((l) => l.process).filter(Boolean).join(', '),
      port443By: p443.map((l) => l.process).filter(Boolean).join(', '),
      port80Pids: p80.flatMap((l) => l.pids || []),
      port443Pids: p443.flatMap((l) => l.pids || []),
      port80Free: p80.length === 0,
      port443Free: p443.length === 0,
      // 80/443 被「非 nginx」的程序占用时才算冲突（nginx 自己占着是正常共存，可继续写 server_name）。
      port80Conflict,
      port443Conflict,
      gatewayMode: gateway.mode,
      gatewayName: gateway.gatewayName,
      gatewayKind: gateway.gatewayKind,
      gatewayIsDocker: gateway.isDocker,
      dockerNetworkHint: gateway.dockerNetworkHint,
      caddyInstalled,
      caddyManaged,
      caddyVersion,
      caddyDomains,
      confDir: confInfo.dir,
      managedBy: confInfo.managedBy,
      proxyConfigured,
      serverNames: Array.from(new Set(serverNames)),
      certs: Array.from(new Set(certs)),
      missingCertFiles: Array.from(new Set(missingCertFiles)),
    };
  }

  /* 按发行版自动装 nginx（apt-get / dnf / yum）。 */
  async installNginx() {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const apt = firstLine((await this.exec('command -v apt-get 2>/dev/null || true', 6000)).stdout);
    if (apt) {
      const r = await this.exec(`${prefix}DEBIAN_FRONTEND=noninteractive apt-get install -y -qq nginx 2>&1`, 180000);
      if (!r.ok) return { ok: false, error: `安装 nginx 失败：${(r.stderr || r.stdout || '未知错误').trim()}` };
    } else {
      const dnf = firstLine((await this.exec('command -v dnf 2>/dev/null || true', 6000)).stdout);
      const yum = firstLine((await this.exec('command -v yum 2>/dev/null || true', 6000)).stdout);
      if (dnf) {
        const r = await this.exec(`${prefix}dnf install -y -q nginx 2>&1`, 180000);
        if (!r.ok) return { ok: false, error: `安装 nginx 失败：${(r.stderr || r.stdout || '未知错误').trim()}` };
      } else if (yum) {
        const r = await this.exec(`${prefix}yum install -y -q nginx 2>&1`, 180000);
        if (!r.ok) return { ok: false, error: `安装 nginx 失败：${(r.stderr || r.stdout || '未知错误').trim()}` };
      } else {
        return { ok: false, error: '未找到 apt-get / dnf / yum，无法自动安装 nginx。请手动安装后再试。' };
      }
    }
    return { ok: true };
  }

  /* 安装并初始化受本控制台托管的 Caddy（仅在 80/443 空闲的干净裸机上调用）。
   * 优先用系统包管理器（Debian 12+/Ubuntu 22+/Fedora 自带 caddy），并配置 import /etc/caddy/conf.d/*.caddy。 */
  async installCaddy() {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const existing = firstLine((await this.exec('command -v caddy 2>/dev/null || true', 6000)).stdout);
    if (!existing) {
      const apt = firstLine((await this.exec('command -v apt-get 2>/dev/null || true', 6000)).stdout);
      const dnf = firstLine((await this.exec('command -v dnf 2>/dev/null || true', 6000)).stdout);
      const yum = firstLine((await this.exec('command -v yum 2>/dev/null || true', 6000)).stdout);
      let installedOk = false;
      let lastErr = '';
      if (apt) {
        const r = await this.exec(`${prefix}apt-get update -qq && ${prefix}DEBIAN_FRONTEND=noninteractive apt-get install -y -qq caddy 2>&1`, 180000);
        installedOk = r.ok;
        lastErr = (r.stderr || r.stdout || '').trim();
      } else if (dnf) {
        const r = await this.exec(`${prefix}dnf install -y -q caddy 2>&1`, 180000);
        installedOk = r.ok;
        lastErr = (r.stderr || r.stdout || '').trim();
      } else if (yum) {
        const r = await this.exec(`${prefix}yum install -y -q caddy 2>&1`, 180000);
        installedOk = r.ok;
        lastErr = (r.stderr || r.stdout || '').trim();
      }
      if (!installedOk) {
        return { ok: false, error: `自动安装 Caddy 失败：${lastErr.split('\n').slice(-3).join(' ') || '系统软件源未找到 caddy 包，请手动安装 Caddy 后重试'}` };
      }
    }
    await this.exec(`${prefix}mkdir -p ${shellQuote(CADDY_CONF_DIR)}`, 8000);
    // 确保主 Caddyfile 引入 /etc/caddy/conf.d/*.caddy（若已有用户自定义配置且不含 import，只追加一行不覆盖）
    const curMain = await this.exec(`cat ${shellQuote(CADDY_MAIN_CONF)} 2>/dev/null || true`, 8000);
    const curText = String(curMain.stdout || '');
    const importLine = `import ${CADDY_CONF_DIR}/*.caddy`;
    if (!curText.includes(importLine)) {
      const isDefaultWelcome = !curText.trim() || /Welcome to Caddy|\/usr\/share\/caddy/i.test(curText);
      const nextMain = isDefaultWelcome
        ? `# 由 FRP-Console 初始化：自动加载 conf.d/*.caddy\n${importLine}\n`
        : `${curText.trimEnd()}\n\n${importLine}\n`;
      const b64 = Buffer.from(nextMain, 'utf8').toString('base64');
      const tmp = '/tmp/frp-console-main.Caddyfile';
      await this.exec(`base64 -d > ${tmp}`, 10000, { stdin: `${b64}\n` });
      await this.exec(`${prefix}install -m 644 ${tmp} ${shellQuote(CADDY_MAIN_CONF)} && rm -f ${tmp}`, 10000);
    }
    const touch = await this.exec(`[ -f ${shellQuote(CADDY_MANAGED_CONF)} ] || printf '%s\\n' ${shellQuote(CADDY_HEADER)} | ${prefix}tee ${shellQuote(CADDY_MANAGED_CONF)} >/dev/null`, 8000);
    if (!touch.ok) return { ok: false, error: `初始化 ${CADDY_MANAGED_CONF} 失败` };
    await this.exec(`${prefix}systemctl enable --now caddy 2>&1 || true`, 15000);
    return { ok: true };
  }

  /* 写入 /etc/caddy/conf.d/frp-console.caddy：单次原子 SSH 脚本完成 写前备份 + 写入 + caddy validate + 失败自动回滚 + reload。
   * 替代旧版 8 次串行 SSH RTT（海外机 15~20s 且易超时 → ~1s 完成）。 */
  async writeCaddyRoutes(routes = []) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const { content, domains } = renderCaddyRoutes(routes);
    const b64 = Buffer.from(content, 'utf8').toString('base64');
    const tmp = '/tmp/frp-console-caddy.conf';
    const prevBak = '/tmp/frp-console-caddy.prev';
    const script = [
      'set +e',
      `${prefix}mkdir -p ${shellQuote(CADDY_CONF_DIR)}`,
      `HAD_PREV=0; if [ -f ${shellQuote(CADDY_MANAGED_CONF)} ]; then HAD_PREV=1; ${prefix}cp -p ${shellQuote(CADDY_MANAGED_CONF)} ${prevBak} 2>/dev/null || true; fi`,
      `base64 -d > ${tmp}`,
      `if ! ${prefix}install -m 644 ${tmp} ${shellQuote(CADDY_MANAGED_CONF)}; then rm -f ${tmp} ${prevBak} 2>/dev/null; echo "@@INSTALL_FAIL"; exit 1; fi`,
      `rm -f ${tmp} 2>/dev/null || true`,
      `VAL_OUT=$(${prefix}caddy validate --config ${shellQuote(CADDY_MAIN_CONF)} 2>&1); VAL_RC=$?`,
      'if [ "$VAL_RC" -ne 0 ]; then',
      `  if [ "$HAD_PREV" = 1 ]; then ${prefix}cp -p ${prevBak} ${shellQuote(CADDY_MANAGED_CONF)} 2>/dev/null || true; else ${prefix}rm -f ${shellQuote(CADDY_MANAGED_CONF)} 2>/dev/null || true; fi`,
      `  rm -f ${prevBak} 2>/dev/null || true`,
      '  echo "@@VAL_FAIL"; printf "%s\\n" "$VAL_OUT"; exit 2',
      'fi',
      `rm -f ${prevBak} 2>/dev/null || true`,
      `REL_OUT=$(${prefix}systemctl reload caddy 2>&1 || ${prefix}systemctl restart caddy 2>&1); REL_RC=$?`,
      'if [ "$REL_RC" -ne 0 ]; then echo "@@REL_FAIL"; printf "%s\\n" "$REL_OUT"; exit 3; fi',
      'echo "@@CADDY_OK"',
    ].join('\n');
    const res = await this.exec(script, 30000, { stdin: `${b64}\n` });
    const out = `${res.stdout || ''}\n${res.stderr || ''}`.trim();
    if (out.includes('@@CADDY_OK')) {
      return { ok: true, confPath: CADDY_MANAGED_CONF, domains };
    }
    if (out.includes('@@VAL_FAIL')) {
      const msg = out.split('@@VAL_FAIL')[1].trim().split('\n').slice(-3).join(' ');
      return { ok: false, rolledBack: true, error: `Caddy 配置校验失败，已自动回滚：${msg}` };
    }
    if (out.includes('@@REL_FAIL')) {
      const msg = out.split('@@REL_FAIL')[1].trim().split('\n').slice(-3).join(' ');
      return { ok: false, error: `重载 Caddy 失败：${msg}` };
    }
    return { ok: false, error: `写入 Caddy 配置失败：${out.replace(/@@INSTALL_FAIL/g, '').trim() || res.error || '权限不足'}` };
  }

  /* 把本机签好的证书（fullchain + 私钥）上传到服务器 /etc/nginx/ssl/<域名>/。 */
  async uploadCertToNginx(domain, { certPath, keyPath }) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    if (!fs.existsSync(certPath) || !fs.existsSync(keyPath)) return { ok: false, error: '本机证书文件缺失' };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const dir = `/etc/nginx/ssl/${this.nginxSslDir(domain)}`;
    const mkdir = await this.exec(`${prefix}mkdir -p ${shellQuote(dir)}`, 10000);
    if (!mkdir.ok) return { ok: false, error: `创建证书目录失败：${mkdir.stderr || '权限不足'}` };
    const certB64 = Buffer.from(fs.readFileSync(certPath, 'utf8'), 'utf8').toString('base64');
    const keyB64 = Buffer.from(fs.readFileSync(keyPath, 'utf8'), 'utf8').toString('base64');
    const tmpCert = '/tmp/frp-console-cert.pem';
    const tmpKey = '/tmp/frp-console-key.pem';
    await this.exec(`base64 -d > ${tmpCert}`, 15000, { stdin: `${certB64}\n` });
    await this.exec(`base64 -d > ${tmpKey}`, 15000, { stdin: `${keyB64}\n` });
    const c = await this.exec(`${prefix}install -m 644 ${tmpCert} ${shellQuote(dir)}/fullchain.pem`, 10000);
    const k = await this.exec(`${prefix}install -m 600 ${tmpKey} ${shellQuote(dir)}/key.pem`, 10000);
    await this.exec(`rm -f ${tmpCert} ${tmpKey} 2>/dev/null || true`, 6000);
    if (!c.ok) {
      const why = c.stderr || '未知错误';
      return { ok: false, error: `上传证书失败：${why}${explainFsError(why)}` };
    }
    if (!k.ok) return { ok: false, error: `上传私钥失败：${k.stderr || '未知错误'}` };
    return { ok: true, dir };
  }

  /* 服务器上已有的证书盘点（只读）。
   * 一次 SSH 批量跑完：① nginx 配置里 ssl_certificate 指向的文件 ② 宝塔面板的 vhost/cert/*
   * ③ letsencrypt/live/* ④ /etc/nginx/ssl/*。每条再用 openssl 读出 subject/issuer/到期/SAN，
   * 让 UI 能列出「这台服务器上有哪些证书、域名是什么、到期还有多久」。
   * 只读、不改任何文件；个别文件读不出就跳过（openssl 缺失时只回路径）。 */
  async scanCertificates({ limit = 40, timeout = 20000 } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    // /var/lib/caddy/.local/share/caddy 默认权限 0700 caddy:caddy，非 root 免密 sudo 账号需加 sudo 前缀才能扫到
    const sudo = await this.detectSudo().catch(() => ({ ok: false, prefix: '' }));
    const prefix = sudo && sudo.ok ? sudo.prefix : '';
    const script = [
      'set +e',
      'for f in \\',
      "  $(grep -rhoE 'ssl_certificate[[:space:]]+[^;]+;' /etc/nginx /www/server/panel/vhost/nginx 2>/dev/null | sed -E 's/ssl_certificate[[:space:]]+//; s/;//') \\",
      '  $(ls -1 /www/server/panel/vhost/cert/*/fullchain.pem 2>/dev/null) \\',
      `  $(${prefix}ls -1 /etc/letsencrypt/live/*/fullchain.pem 2>/dev/null) \\`,
      '  $(ls -1 /etc/nginx/ssl/*/fullchain.pem 2>/dev/null) \\',
      `  $(${prefix}find /var/lib/caddy/.local/share/caddy/certificates /root/.local/share/caddy/certificates -type f -name '*.crt' 2>/dev/null); do`,
      `  ${prefix}test -f "$f" || continue`,
      '  echo "@@CERT $f"',
      `  ${prefix}openssl x509 -in "$f" -noout -subject -issuer -enddate -ext subjectAltName 2>/dev/null | head -n 14`,
      '  d=$(dirname "$f")',
      '  base="${f%.crt}"',
      `  if [ "$base" != "$f" ] && ${prefix}test -f "$base.key"; then echo "@@KEY $base.key"; else for k in privkey.pem key.pem; do if ${prefix}test -f "$d/$k"; then echo "@@KEY $d/$k"; break; fi; done; fi`,
      '  echo "@@END"',
      'done | head -n ' + String(Math.max(1, limit) * 20),
      `if [ -f ${shellQuote(CADDY_MANAGED_CONF)} ]; then echo "@@CADDY_MANAGED"; cat ${shellQuote(CADDY_MANAGED_CONF)} 2>/dev/null; echo "@@CADDY_MANAGED_END"; fi`,
      'echo "@@DONE"',
    ].join('\n');
    const res = await this.exec(script, timeout);
    if (!res.ok && !/@@DONE/.test(res.stdout || '')) {
      return { ok: false, error: res.stderr || res.error || '扫描失败' };
    }
    const rawOut = res.stdout || '';
    const mCaddy = /@@CADDY_MANAGED\n([\s\S]*?)@@CADDY_MANAGED_END/.exec(rawOut);
    const managedCaddyDomains = mCaddy ? parseCaddyDomains(mCaddy[1]) : [];
    const certs = this.parseCertificates(rawOut).map((c) => {
      if (c.source !== 'caddy') return c;
      const names = [c.domain, ...(c.altNames || [])].map((x) => String(x || '').toLowerCase()).filter(Boolean);
      return { ...c, caddyManaged: names.some((n) => managedCaddyDomains.includes(n)) };
    });
    return { ok: true, certs, truncated: !/@@DONE/.test(rawOut) };
  }

  /* 解析 scanCertificates 的原始输出。抽成独立方法便于单测。 */
  parseCertificates(text) {
    const out = [];
    /* 同一个证书文件常被多个 server 块引用（80/443、多域名站点、alias），
     * 而扫描脚本的声音来自「grep ssl_certificate」和「ls 宝塔 cert 目录」两条线，
     * 不去重的话列表里会出现 3 条一模一样的 ja.theysh.cn，用户以为签了好几张。 */
    const seen = new Set();
    const blocks = String(text || '').split(/@@CERT /).slice(1);
    for (const block of blocks) {
      const end = block.indexOf('@@END');
      const body = end >= 0 ? block.slice(0, end) : block;
      const lines = body.split('\n');
      const path = (lines.shift() || '').trim();
      if (!path) continue;
      const dedupeKey = path.toLowerCase();
      if (seen.has(dedupeKey)) continue;
      seen.add(dedupeKey);
      const detail = lines.join('\n');
      const keyMatch = detail.match(/@@KEY\s+(\S+)/);
      const subject = (detail.match(/subject\s*=.*?(?:CN\s*=\s*)([^,\n\/]+)/i) || [])[1] || '';
      /* issuer 优先取组织名（O = Let's Encrypt），取不到再退到 CN（CN 常是 R10/R11 这种中间证书代号） */
      const issuerLine = (detail.match(/issuer\s*=([^\n]+)/i) || [])[1] || '';
      const issuerOrg = (issuerLine.match(/\bO\s*=\s*([^,\n]+)/i) || [])[1] || '';
      const issuerCn = (issuerLine.match(/\bCN\s*=\s*([^,\n]+)/i) || [])[1] || '';
      const issuer = String(issuerOrg || issuerCn).trim();
      const notAfterRaw = (detail.match(/notAfter\s*=\s*([^\n]+)/i) || [])[1] || '';
      const sanLine = (detail.match(/Subject Alternative Name[\s\S]*?DNS:([^\n]+)/i) || [])[1] || '';
      const altNames = sanLine
        .split(',')
        .map((s) => s.trim().replace(/^DNS:/i, '').trim())
        .filter(Boolean);
      const lower = path.toLowerCase();
      const source = lower.includes('/.local/share/caddy/certificates/')
        ? 'caddy'
        : lower.includes('/www/server/panel/')
          ? 'bt'
          : lower.includes('letsencrypt')
            ? 'le'
            : 'nginx';
      out.push({
        certPath: path,
        keyPath: keyMatch ? keyMatch[1].trim() : '',
        domain: String(subject).trim(),
        altNames,
        issuer: String(issuer).trim(),
        notAfterRaw: String(notAfterRaw).trim(),
        source,
      });
    }
    return out;
  }

  /* 读取服务器上某个证书/私钥文件的内容（base64 传输，避免编码问题）。
   * 用于「导入到本机」：宝塔/certbot 签的证书也能纳入本机统一管理。 */
  async readRemoteCert({ certPath, keyPath }) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const safeCert = validRemoteCertPath(certPath);
    if (!safeCert) return { ok: false, error: `拒绝读取证书白名单之外的路径：${String(certPath || '')}` };
    const safeKey = keyPath ? validRemoteCertPath(keyPath) : '';
    if (keyPath && !safeKey) return { ok: false, error: `拒绝读取私钥白名单之外的路径：${String(keyPath || '')}` };
    const sudo = await this.detectSudo();
    const prefix = sudo.ok ? sudo.prefix : '';
    const readOne = async (p) => {
      const res = await this.exec(`${prefix}base64 -w0 ${shellQuote(p)} 2>/dev/null || ${prefix}base64 ${shellQuote(p)} 2>/dev/null`, 15000);
      const b64 = String((res && res.stdout) || '').replace(/\s+/g, '');
      if (!b64) return { ok: false, error: (res && (res.stderr || res.error)) || '文件为空或不可读（可能权限不足）' };
      try {
        return { ok: true, text: Buffer.from(b64, 'base64').toString('utf8') };
      } catch (e) {
        return { ok: false, error: String((e && e.message) || e) };
      }
    };
    const cert = await readOne(safeCert);
    if (!cert.ok) return { ok: false, error: `读取证书失败：${cert.error}` };
    let key = { ok: true, text: '' };
    if (safeKey) {
      key = await readOne(safeKey);
      if (!key.ok) return { ok: false, error: `读取私钥失败：${key.error}` };
    }
    return { ok: true, certPem: cert.text, keyPem: key.text };
  }

  /* 找出哪些 nginx 配置引用了指定证书/私钥文件。
   * 删除前的安全检查：还有站点在用它就不能删 —— 文件没了 nginx reload 会直接失败，
   * 站点当场断（比「删不掉」严重得多）。用 -R 是为了跟进 sites-enabled 里的符号链接。 */
  async findCertReferences({ certPath, keyPath } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const targets = [certPath, keyPath].map((p) => String(p || '').trim()).filter(Boolean);
    if (!targets.length) return { ok: true, references: [], sites: [] };
    const quotes = targets.map(shellQuote).join(' ');
    const cmd = [
      'set +e',
      `for p in ${quotes}; do`,
      '  grep -RnFI -e "$p" /etc/nginx /www/server/panel/vhost 2>/dev/null',
      'done',
    ].join('\n');
    const res = await this.exec(cmd, 15000);
    const references = [];
    const files = [];
    /* 只算「nginx 真的会加载」的配置：备份（.bak-frpconsole-*）、我们停用掉的
     * （.disabled-frpconsole-*）、以及各种 .old/.orig/~ 都不参与判断 —— 否则
     * 「先停用站点再删证书」会被自己刚生成的备份文件挡住，永远删不掉。 */
    for (const raw of String(res.stdout || '').split('\n')) {
      const line = raw.trim();
      if (!line) continue;
      const m = line.match(/^([^:]+):(\d+):(.*)$/);
      if (!m) continue;
      const file = m[1];
      if (CERT_REF_IGNORED.test(file)) continue;
      if (!files.includes(file)) files.push(file);
      references.push({ file, line: Number(m[2]), content: m[3].trim().slice(0, 200) });
    }
    if (!references.length) return { ok: true, references: [], sites: [] };
    /* 再从命中的配置里取 server_name，好告诉用户「是哪个站点在引用」。 */
    const list = files.map(shellQuote).join(' ');
    const names = await this.exec([
      'set +e',
      `for f in ${list}; do`,
      '  echo "@@F $f"',
      `  grep -hoE '^[[:space:]]*server_name[[:space:]]+[^;]+;' "$f" 2>/dev/null | head -n 3`,
      'done',
    ].join('\n'), 12000);
    const siteMap = new Map();
    let current = '';
    for (const raw of String(names.stdout || '').split('\n')) {
      const line = raw.trim();
      if (!line) continue;
      if (line.startsWith('@@F ')) {
        current = line.slice(4).trim();
        if (!siteMap.has(current)) siteMap.set(current, []);
        continue;
      }
      const m = line.match(/server_name\s+([^;]+);/);
      if (m && current) {
        for (const n of m[1].split(/\s+/)) {
          const v = n.trim();
          if (v && !siteMap.get(current).includes(v)) siteMap.get(current).push(v);
        }
      }
    }
    const sites = [];
    for (const ref of references) {
      for (const n of siteMap.get(ref.file) || []) if (!sites.includes(n)) sites.push(n);
    }
    return { ok: true, references, sites };
  }

  /* 从服务器删除一张证书（证书 + 私钥），删完 nginx -t && reload。
   * 三道闸：① certbot 托管的 /etc/letsencrypt 直接拒绝（该用 certbot delete）
   *        ② 只允许删 /etc/nginx、宝塔 vhost/cert 白名单内的路径
   *        ③ 还有站点引用就拒绝（列出引用它的站点与配置行）
   * 不真删：搬进 /tmp/frp-console-cert-trash-<时间戳>/，误删还能手动搬回；
   * reload 失败会自动搬回原处。 */
  async deleteRemoteCert({ certPath, keyPath, force = false } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const certInput = String(certPath || '').trim();
    const keyInput = String(keyPath || '').trim();
    if (!certInput) return { ok: false, error: '缺少证书路径' };
    if (/^\/etc\/letsencrypt\//.test(certInput)) {
      return { ok: false, error: '这张证书由 certbot 托管，请在服务器执行 certbot delete --cert-name <域名>（直接删文件会让续期配置变成死链）' };
    }
    /* Caddy 托管证书安全移除：
     * 1) 仅当该域名在 /etc/caddy/conf.d/frp-console.caddy 中由本控制台托管时才允许移除；
     * 2) 先从 frp-console.caddy 摘除域名块 → caddy validate → reload caddy，再清理缓存文件；
     * 3) 外部自建 Caddy 证书一律拒绝直接删文件（防止删完立刻被 Caddy 重新申请或破坏用户原配置）。 */
    if (/^\/(var\/lib\/caddy|root)\/\.local\/share\/caddy\/certificates\//.test(certInput)) {
      const normalized = path.posix.normalize(certInput);
      if (!/^\/(var\/lib\/caddy|root)\/\.local\/share\/caddy\/certificates\//.test(normalized)) {
        return { ok: false, error: `拒绝删除非法路径：${certInput}` };
      }
      const domainGuess = path.posix.basename(normalized, '.crt').toLowerCase();
      const cur = await this.exec(`cat ${shellQuote(CADDY_MANAGED_CONF)} 2>/dev/null || true`, 8000);
      const stripped = removeCaddyDomainBlock(String(cur.stdout || ''), domainGuess);
      if (!stripped.removed) {
        return {
          ok: false,
          error: '这张证书由外部自建 Caddy 托管（不在 frp-console.caddy 中），为防误删请先在你的 Caddyfile 中移除该域名',
        };
      }
      const sudo = await this.detectSudo();
      if (!sudo.ok) return sudo;
      const prefix = sudo.prefix;
      const prevBak = '/tmp/frp-console-caddy.del.prev';
      await this.exec(`${prefix}cp -p ${shellQuote(CADDY_MANAGED_CONF)} ${prevBak} 2>/dev/null || true`, 6000);
      const b64 = Buffer.from(stripped.text, 'utf8').toString('base64');
      const tmp = '/tmp/frp-console-caddy.del.conf';
      await this.exec(`base64 -d > ${tmp}`, 10000, { stdin: `${b64}\n` });
      await this.exec(`${prefix}install -m 644 ${tmp} ${shellQuote(CADDY_MANAGED_CONF)} && rm -f ${tmp}`, 10000);
      const val = await this.exec(`${prefix}caddy validate --config ${shellQuote(CADDY_MAIN_CONF)} 2>&1`, 15000);
      if (!val.ok) {
        await this.exec(`${prefix}cp -p ${prevBak} ${shellQuote(CADDY_MANAGED_CONF)} 2>/dev/null || true`, 6000);
        await this.exec(`rm -f ${prevBak} 2>/dev/null || true`, 4000);
        return { ok: false, error: `摘除 Caddy 域名块后校验失败，已回滚：${(val.stderr || val.stdout || '').trim()}` };
      }
      await this.exec(`rm -f ${prevBak} 2>/dev/null || true`, 4000);
      await this.exec(`${prefix}systemctl reload caddy 2>&1 || ${prefix}systemctl restart caddy 2>&1`, 15000);
      const base = normalized.replace(/\.crt$/i, '');
      await this.exec(`${prefix}rm -f ${shellQuote(normalized)} ${shellQuote(`${base}.key`)} ${shellQuote(`${base}.json`)} 2>/dev/null || true`, 8000);
      return { ok: true, reloaded: true, note: `已从 Caddy 移除 ${domainGuess} 托管并清理缓存证书` };
    }
    /* 先规范化 ../，再套更窄的删除白名单（vhost 只允许 cert 子目录），
     * 否则 /etc/nginx/../../etc/x 能绕过检查被 mv 走。 */
    const cert = validNginxConfPath(certInput);
    if (!cert || !/^\/(etc\/nginx\/|www\/server\/panel\/vhost\/cert\/)/.test(cert)) {
      return { ok: false, error: `拒绝删除白名单之外的路径：${certInput}` };
    }
    const key = keyInput ? validNginxConfPath(keyInput) : '';
    if (keyInput && (!key || !/^\/(etc\/nginx\/|www\/server\/panel\/vhost\/cert\/)/.test(key))) {
      return { ok: false, error: `拒绝删除白名单之外的路径：${keyInput}` };
    }
    /* force=true 是「用户明确知道后果，仍然要删」：跳过引用检查，且重载失败也不回滚
     * （文件都删了再搬回去没有意义）。前端的默认路径永远是 force=false。 */
    if (!force) {
      const refs = await this.findCertReferences({ certPath: cert, keyPath: key });
      if (!refs.ok) return refs;
      if (refs.references.length) {
        const where = refs.sites.length ? refs.sites.join('、') : refs.references.map((r) => r.file).join('、');
        return {
          ok: false,
          blocked: true,
          references: refs.references,
          sites: refs.sites,
          error: `还有站点在引用这张证书（${where}），已拒绝删除；可以先「换成别的证书」或「停用这些站点」，确认没用也可以强制删除。`,
        };
      }
    }
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const stamp = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
    const trash = `/tmp/frp-console-cert-trash-${stamp}`;
    const mk = await this.exec(`${prefix}mkdir -p ${shellQuote(trash)}`, 8000);
    if (!mk.ok) return { ok: false, error: `创建回收目录失败：${(mk.stderr || '').trim() || '权限不足'}` };
    const moveIn = (p) => this.exec(`${prefix}mv -f ${shellQuote(p)} ${shellQuote(`${trash}/`)}`, 10000);
    const moveBack = (p) => this.exec(`${prefix}mv -f ${shellQuote(`${trash}/${posixBasename(p)}`)} ${shellQuote(p)}`, 10000);
    const moved = [cert];
    const put = await moveIn(cert);
    if (!put.ok) return { ok: false, error: `删除证书失败：${(put.stderr || '').trim() || cert}` };
    if (key) {
      const putKey = await moveIn(key);
      if (!putKey.ok) {
        await moveBack(cert);
        return { ok: false, error: `删除私钥失败：${(putKey.stderr || '').trim() || key}` };
      }
      moved.push(key);
    }
    /* 一证一目录的情况（/etc/nginx/ssl/<域名>/）顺手把空目录也清掉。 */
    const dir = posixDirname(cert);
    if (dir !== '/etc/nginx' && dir !== '/www/server/panel/vhost/cert') {
      await this.exec(`${prefix}rmdir ${shellQuote(dir)} 2>/dev/null || true`, 6000);
    }
    const reload = await this.reloadNginx();
    if (!reload.ok) {
      /* 强制删除时不要把文件搬回去：用户已经确认「这张证书没用了」，
       * 搬回只会让他再点一次。改成如实告知「重载失败，重启 nginx 前先修配置」。
       * 但如果是**我们自己生成的** frp-console.conf 还指着这张证书，
       * 那就是我们留下的雷——顺手把那个 server 块摘掉再重载，别让用户踩到。 */
      if (force) {
        const repair = await this.stripCertFromOwnConfig({ certPath: cert, keyPath: key });
        if (repair.ok && repair.changed) {
          const again = await this.reloadNginx();
          if (again.ok) {
            return {
              ok: true,
              deleted: moved,
              trash,
              reloaded: true,
              repaired: repair.confPath,
              repairedBackup: repair.backup,
              warning: `已自动移除 ${posixBasename(repair.confPath)} 里引用这张证书的 server 块（备份 ${posixBasename(repair.backup)}），nginx 已重新加载。`,
            };
          }
        }
        return {
          ok: true,
          deleted: moved,
          trash,
          reloaded: false,
          warning: `文件已删除，但 nginx 重载失败：${reload.error} —— 现在站点还靠旧的 worker 进程撑着，重启 nginx 或服务器之前，请先把引用它的配置改掉。`,
        };
      }
      for (const p of moved) await moveBack(p);
      return { ok: false, error: `删除后 nginx 重载失败，文件已搬回原处：${reload.error}` };
    }
    return { ok: true, deleted: moved, trash, reloaded: true };
  }

  /* 备份一个 nginx 配置文件到 NGINX_BACKUP_DIR（不再丢进 conf.d）。
   * 失败时返回 { ok:false }，要不要中止由调用方决定。 */
  async nginxBackup(file, prefix = '', stamp = '') {
    const ts = stamp || new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
    const target = `${NGINX_BACKUP_DIR}/${posixBasename(file)}.${ts}.bak`;
    const mk = await this.exec(`${prefix}mkdir -p ${shellQuote(NGINX_BACKUP_DIR)}`, 8000);
    if (!mk.ok) return { ok: false, backup: '', error: (mk.stderr || '').trim() };
    const cp = await this.exec(`${prefix}cp -p ${shellQuote(file)} ${shellQuote(target)}`, 10000);
    if (!cp.ok) return { ok: false, backup: '', error: (cp.stderr || '').trim() };
    await this.pruneNginxBackups(prefix);
    return { ok: true, backup: target };
  }

  /* 只留最近 NGINX_BACKUP_KEEP 份备份。 */
  async pruneNginxBackups(prefix = '') {
    await this.exec(
      /* 用 *.bak* 而不是 *.bak：从 conf.d 搬过来的老备份叫「x.conf.bak-frpconsole-<ts>」，
       * 结尾不是 .bak，用 *.bak 会永远删不掉（真机验过：搬完 12 个、剪枝后还是 12 个）。 */
      `${prefix}ls -1t ${shellQuote(NGINX_BACKUP_DIR)}/*.bak* 2>/dev/null | tail -n +${NGINX_BACKUP_KEEP + 1} | xargs -r rm -f`,
      8000,
    );
  }

  /* 把以前散落在 nginx 配置目录里的 *.bak-* 搬进备份目录（幂等，失败不影响主流程）。
   * 真机上曾堆了 13 个：nginx 不会加载它们，但引用扫描要绕开、人手还原时容易挑错。 */
  async tidyNginxBackups(prefix = '') {
    const script = [
      `mkdir -p ${NGINX_BACKUP_DIR}`,
      'for d in /etc/nginx/conf.d /etc/nginx/sites-available /etc/nginx/sites-enabled /www/server/panel/vhost/nginx; do',
      '  [ -d "$d" ] || continue',
      `  find "$d" -maxdepth 1 -type f -name '*.bak*' -exec mv -f {} ${NGINX_BACKUP_DIR}/ \\; 2>/dev/null || true`,
      'done',
      'exit 0',
    ].join('\n');
    const b64 = Buffer.from(script, 'utf8').toString('base64');
    const tmp = '/tmp/frp-console-tidy-backups.sh';
    await this.exec(`base64 -d > ${tmp} 2>/dev/null`, 10000, { stdin: `${b64}\n` });
    await this.exec(`${prefix}sh ${tmp} >/dev/null 2>&1 || true`, 15000);
    await this.exec(`rm -f ${tmp} 2>/dev/null || true`, 6000);
    await this.pruneNginxBackups(prefix);
  }

  /* 把「引用某张证书」的配置改指到另一张证书（换证不换站点）。
   * 逐个文件：先备份到 NGINX_BACKUP_DIR，再 sed 替换证书/私钥两行，
   * 每改一个文件跑一次 nginx -t，失败立刻把这一个文件还原；全部通过再 reload。
   * 这样最坏情况是「一个都没改」，不会把 nginx 留在起不来的状态。 */
  /* 文件的「修改时间:大小」指纹：用来判断服务器上的配置是否被外部改过。
   * 只做一次 stat，比整份读回来便宜，适合放进 30 秒的巡检节拍里。 */
  async fileStamp(file) {
    if (!file) return '';
    const r = await this.exec(`stat -c '%y|%s' ${shellQuote(file)} 2>/dev/null || echo ''`, 8000);
    if (!r.ok) return '';
    const line = String(r.stdout || '').trim().split('\n')[0].trim();
    /* %y 带纳秒：同一秒内改两次、大小还没变（7000→7001→7000）也能看出来。
     * 只做长度与冒号的基本校验，格式细节交给两端比对。 */
    return line.includes(':') && line.length < 120 ? line : '';
  }

  async replaceCertReference({ fromCert, fromKey, toCert, toKey } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const oldCert = String(fromCert || '').trim();
    const newCert = String(toCert || '').trim();
    if (!oldCert || !newCert) return { ok: false, error: '缺少证书路径' };
    if (oldCert === newCert) return { ok: false, error: '新旧证书是同一张' };
    const oldKey = String(fromKey || '').trim();
    const newKey = String(toKey || '').trim();
    const refs = await this.findCertReferences({ certPath: oldCert, keyPath: oldKey });
    if (!refs.ok) return refs;
    if (!refs.references.length) return { ok: false, error: '没有找到引用这张证书的配置（可能已被改动，请重新扫描）' };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const stamp = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
    const esc = (v) => String(v).replace(/[\\|&]/g, (m) => `\\${m}`);
    const files = Array.from(new Set(refs.references.map((r) => r.file)));
    const changed = [];
    const backups = [];
    for (const file of files) {
      const bak = await this.nginxBackup(file, prefix, stamp);
      if (!bak.ok) return { ok: false, error: `备份 ${file} 失败：${bak.error || '权限不足'}` };
      const backup = bak.backup;
      backups.push({ file, backup });
      let sedExpr = `s|${esc(oldCert)}|${esc(newCert)}|g`;
      if (oldKey && newKey) sedExpr += `; s|${esc(oldKey)}|${esc(newKey)}|g`;
      const sed = await this.exec(`${prefix}sed -i ${shellQuote(sedExpr)} ${shellQuote(file)}`, 10000);
      if (!sed.ok) {
        await this.exec(`${prefix}cp -p ${shellQuote(backup)} ${shellQuote(file)}`, 10000);
        return { ok: false, error: `改写 ${file} 失败：${(sed.stderr || '').trim() || '未知错误'}` };
      }
      /* 改完立刻验证：nginx -t 不过就把这一个文件还原，避免越改越乱。 */
      const nginxBin = (await this.detectNginxBinary()) || 'nginx';
      const test = await this.exec(`${prefix}${shellQuote(nginxBin)} -t 2>&1`, 15000);
      const testText = `${test.stdout || ''}\n${test.stderr || ''}`;
      if (!test.ok && !/syntax is ok|test is successful/i.test(testText)) {
        await this.exec(`${prefix}cp -p ${shellQuote(backup)} ${shellQuote(file)}`, 10000);
        return {
          ok: false,
          error: `换成 ${newCert} 后 nginx 校验失败，已还原 ${file}：${(test.stderr || test.stdout || '').trim()}`,
          changed,
        };
      }
      changed.push(file);
    }
    const reload = await this.reloadNginx();
    if (!reload.ok) {
      for (const b of backups) await this.exec(`${prefix}cp -p ${shellQuote(b.backup)} ${shellQuote(b.file)}`, 10000);
      return { ok: false, error: `改写成功但 nginx 重载失败，已全部还原：${reload.error}` };
    }
    return { ok: true, changed, backups: backups.map((b) => b.backup), newCert, newKey };
  }

  /* 停用「引用某张证书」的站点：把配置文件改名成 *.disabled-frpconsole-<时间戳>。
   * nginx 的 include 都是按 *.conf 匹配，改了后缀就不会再被加载；连同目录下的软链接一起处理。
   * 全部改完跑 nginx -t，失败就把所有文件改回原名 —— 站点不会在「半停用」状态。 */
  async disableNginxSites({ files } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const list = (Array.isArray(files) ? files : []).map((f) => validNginxConfPath(f)).filter(Boolean);
    if (!list.length) return { ok: false, error: '没有可停用的 nginx 站点配置' };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const nginxBin = (await this.detectNginxBinary()) || 'nginx';
    const stamp = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
    const done = [];
    for (const file of list) {
      const target = `${file}.disabled-frpconsole-${stamp}`;
      const mv = await this.exec(`${prefix}mv -f ${shellQuote(file)} ${shellQuote(target)}`, 10000);
      if (!mv.ok) {
        for (const d of done) await this.exec(`${prefix}mv -f ${shellQuote(d.to)} ${shellQuote(d.from)}`, 10000);
        return { ok: false, error: `停用 ${file} 失败：${(mv.stderr || '').trim() || '权限不足'}` };
      }
      done.push({ from: file, to: target });
    }
    const test = await this.exec(`${prefix}${shellQuote(nginxBin)} -t 2>&1`, 15000);
    const testText = `${test.stdout || ''}\n${test.stderr || ''}`;
    if (!test.ok && !/syntax is ok|test is successful/i.test(testText)) {
      for (const d of done) await this.exec(`${prefix}mv -f ${shellQuote(d.to)} ${shellQuote(d.from)}`, 10000);
      return { ok: false, error: `停用后 nginx 校验失败，已全部恢复：${(test.stderr || test.stdout || '').trim()}` };
    }
    const reload = await this.reloadNginx();
    if (!reload.ok) {
      for (const d of done) await this.exec(`${prefix}mv -f ${shellQuote(d.to)} ${shellQuote(d.from)}`, 10000);
      return { ok: false, error: `停用后 nginx 重载失败，已全部恢复：${reload.error}` };
    }
    return { ok: true, disabled: done };
  }

  /* nginx server_name：多个域名空格分隔，通配符 `*.x` 原样传给 nginx。 */
  nginxServerName(domains) {    const names = (Array.isArray(domains) ? domains : [domains]).map((d) => String(d || '').trim()).filter(Boolean);
    return names.length ? names.join(' ') : 'localhost';
  }

  /* 写 frp-console.conf：80/443 终止 TLS，反代给 frps 的 HTTP vhost。confDir 缺省自动探测（宝塔/标准）。 */
  async writeNginxProxyConfig({ serverNames, certDir, certPath, keyPath, frpsHttpPort = 8080, confDir, rootRedirect = '', upstreams = {} }) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    if (!confDir) {
      const info = await this.detectNginxConfDir();
      confDir = info.dir;
    }
    const confPath = `${confDir}/frp-console.conf`;
    /* 顺手把以前散落在 conf.d 里的备份搬走（幂等，失败不影响写入）。
     * 真机上曾堆到 13 个：不影响 nginx 运行，但引用扫描要绕开它们、
     * 人手还原时也容易挑到旧备份。 */
    await this.tidyNginxBackups(prefix).catch(() => {});
    /* 写前校验（1.2.72）：证书文件不在就别写进 nginx。
     * 支持直接传 certPath/keyPath 原地复用服务器已有的宝塔 / certbot 证书，不再强制上传到 /etc/nginx/ssl。 */
    const certFile = certPath || `${certDir}/fullchain.pem`;
    const keyFile = keyPath || `${certDir}/key.pem`;
    const existence = await this.exec(
      `${prefix}test -f ${shellQuote(certFile)} && echo CERT_OK || echo CERT_MISSING; ${prefix}test -f ${shellQuote(keyFile)} && echo KEY_OK || echo KEY_MISSING`,
      10000,
    );
    const exOut = String(existence.stdout || '');
    if (!/CERT_OK/.test(exOut) || !/KEY_OK/.test(exOut)) {
      return {
        ok: false,
        error: `证书文件不存在，已拒绝写入 nginx 配置（${shellQuote(certFile)} / ${shellQuote(keyFile)}）：请重新部署证书或检查上传是否成功`,
      };
    }
    /* 根路径 302：很多服务根路径是 404，入口在 /panel/ 这类子路径上。
     * nginx 已经在这里替用户终止 TLS，顺手把 / 跳过去，根路径也就可用了。
     * 这个值是裸插进配置行的（`return 302 <path>;`），所以在这里再挡一道：
     * 只接受以 / 开头、不含空白/引号/分号/反斜杠/换行的路径，
     * 免得一个坏路径把整份 nginx 配置写坏（`nginx -t` 失败后站点就起不来了）。 */
    const rawRedirect = String(rootRedirect || '').trim();
    const redirectPath = /^\/[^\s;"'\\\r\n]*$/.test(rawRedirect) ? rawRedirect : '';
    const redirectLines = redirectPath
      ? [
        '    location = / {',
        `        return 302 ${redirectPath};`,
        '    }',
      ]
      : [];
    /* 一个 server 块里所有 server_name 共用一个上游；它们指向不同端口时没法用一个
     * location 表达，退回 frps vhost 端口（老行为，至少不会把配置写坏）。
     * 为什么要按域名挑端口：用户完全可以把站点发布成 tcp 代理（jellyfin → 26296），
     * 这时 nginx 把 443 的流量推给 frps 的 8080 只会得到 404 —— 真机上就是这样。 */
    const names = String(serverNames || '').split(/\s+/).filter(Boolean);
    const picked = [...new Set(names.map((n) => Number(upstreams[n]) || Number(frpsHttpPort)).filter((p) => p > 0))];
    const upstreamPort = picked.length === 1 ? picked[0] : (Number(frpsHttpPort) || 8080);
    const proxyLines = [
      '    location / {',
      `        proxy_pass http://127.0.0.1:${upstreamPort};`,
      '        proxy_set_header Host $host;',
      '        proxy_set_header X-Real-IP $remote_addr;',
      '        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;',
      '        proxy_set_header X-Forwarded-Proto $scheme;',
      '    }',
    ];
    const block80 = ['server {', '    listen 80;', `    server_name ${serverNames};`, ...redirectLines, ...proxyLines, '}'].join('\n');
    const block443 = [
      'server {',
      '    listen 443 ssl;',
      `    server_name ${serverNames};`,
      `    ssl_certificate ${certFile};`,
      `    ssl_certificate_key ${keyFile};`,
      ...redirectLines,
      ...proxyLines,
      '}',
    ].join('\n');
    /* 与已有配置合并：只替换「server_name 命中本次域名」的块，别把同一台机器上
     * 其它域名的 80/443 站点顶掉（1.2.98 之前正是那样，导致别的域名拿到错证书）。 */
    const existed = firstLine((await this.exec(`[ -f ${shellQuote(confPath)} ] && echo yes || true`, 6000)).stdout) === 'yes';
    const current = existed ? await this.exec(`cat ${shellQuote(confPath)} 2>/dev/null || true`, 10000) : { stdout: '' };
    const domains = String(serverNames || '').split(/\s+/).filter(Boolean);
    const conf = mergeNginxConf(String(current.stdout || ''), { domains, blocks: [block80, block443] });
    const stamp = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
    const bak = existed ? await this.nginxBackup(confPath, prefix, stamp) : { ok: false, backup: '' };
    const b64 = Buffer.from(conf, 'utf8').toString('base64');
    const tmp = '/tmp/frp-console-nginx.conf';
    await this.exec(`base64 -d > ${tmp}`, 15000, { stdin: `${b64}\n` });
    const install = await this.exec(`${prefix}install -m 644 ${tmp} ${shellQuote(confPath)}`, 10000);
    await this.exec(`rm -f ${tmp} 2>/dev/null || true`, 6000);
    if (!install.ok) {
      const why = (install.stderr || install.stdout || '权限不足').trim();
      return { ok: false, error: `写入 nginx 配置失败：${why}${explainFsError(why)}` };
    }
    /* 原子校验与回滚：写完立即跑 nginx -t，不通过则自动还原旧文件（或删掉新建文件），
     * 确保绝不会因为坏配置把服务器上原有的 nginx 站点带崩。 */
    const nginxBin = (await this.detectNginxBinary()) || 'nginx';
    const test = await this.exec(`${prefix}${shellQuote(nginxBin)} -t 2>&1`, 15000);
    const testText = `${test.stdout || ''}\n${test.stderr || ''}`.trim();
    const testOk = /syntax is ok|test is successful/i.test(testText) && !/\[emerg\]|\[error\]/i.test(testText);
    if (!testOk) {
      if (existed && bak.ok && bak.backup) {
        await this.exec(`${prefix}cp -p ${shellQuote(bak.backup)} ${shellQuote(confPath)} 2>/dev/null || true`, 8000);
      } else if (!existed) {
        await this.exec(`${prefix}rm -f ${shellQuote(confPath)} 2>/dev/null || true`, 8000);
      }
      return {
        ok: false,
        rolledBack: true,
        error: `nginx 配置校验未通过，已自动回滚（未影响现有站点）：${testText.split('\n').slice(0, 3).join(' ')}`,
      };
    }
    return { ok: true, confPath, content: conf, mergedDomains: domains };
  }

  /* 配置体检（1.2.72）：nginx -t 能不能过 + 所有 ssl_certificate(_key) 指向的文件还在不在。
   * 为什么需要：证书可能在「程序之外」被删掉（手动 rm / certbot / 换面板留旧配置），
   * 配置里还指着它，nginx 平时靠旧 worker 撑着看不出问题，一旦 reload 或重启整站起不来。
   * 全程只读：一条 nginx -t + 一条批量 test -f，不改任何东西。 */
  async checkNginxHealth() {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const nginxBin = await this.detectNginxBinary();
    if (!nginxBin) {
      return {
        ok: true,
        skipped: true,
        testOk: true,
        testText: '',
        refCount: 0,
        fileCount: 0,
        missing: [],
        missingCount: 0,
        ownConf: '',
        checkedAt: Date.now(),
      };
    }
    const sudo = await this.detectSudo();
    const prefix = sudo.ok ? sudo.prefix : '';
    const test = await this.exec(`${prefix}${shellQuote(nginxBin)} -t 2>&1`, 20000);
    const testText = `${test.stdout || ''}\n${test.stderr || ''}`.trim();
    const testOk = /syntax is ok|test is successful/i.test(testText) && !/\[emerg\]|\[error\]/i.test(testText);

    /* 收集所有被引用的证书/私钥路径，以及引用它的配置文件（用于回显「哪个站点」）。
     * 范围与删除证书时的引用检查一致：/etc/nginx + 宝塔的 vhost 目录。 */
    const grep = await this.exec(
      "grep -rnoE '^[[:space:]]*ssl_certificate(_key)?[[:space:]]+[^;]+;' /etc/nginx /www/server/panel/vhost/nginx 2>/dev/null | head -n 400 || true",
      20000,
    );
    const refs = parseCertRefs(String(grep.stdout || ''));
    const unique = Array.from(new Set(refs.map((r) => r.path))).slice(0, 60);
    let missing = [];
    if (unique.length) {
      const cmd = unique.map((p) => `[ -e ${shellQuote(p)} ] || echo ${shellQuote(`MISSING ${p}`)}`).join('; ');
      const chk = await this.exec(cmd, 20000);
      missing = parseMissingPaths(String(chk.stdout || ''));
    }

    /* 缺失文件 → 是哪个配置文件的哪个站点。只对缺失项做，最多 12 个文件。 */
    const confInfo = await this.detectNginxConfDir();
    const ownConf = `${confInfo.dir}/frp-console.conf`;
    const detail = [];
    for (const path of missing.slice(0, 12)) {
      const owners = refs.filter((r) => r.path === path);
      const files = Array.from(new Set(owners.map((o) => o.file))).slice(0, 6);
      const sites = [];
      for (const f of files) {
        const names = await this.exec(`grep -hoE '^[[:space:]]*server_name[[:space:]]+[^;]+;' ${shellQuote(f)} 2>/dev/null | head -n 3 || true`, 8000);
        for (const n of String(names.stdout || '').split('\n')) {
          const v = (n.match(/server_name\s+([^;]+);/) || [])[1];
          if (v) for (const one of v.trim().split(/\s+/)) if (one && !sites.includes(one)) sites.push(one);
        }
      }
      detail.push({
        path,
        files,
        sites,
        ours: files.includes(ownConf),
        foreign: files.some((f) => f !== ownConf),
      });
    }
    return {
      ok: true,
      testOk,
      testText: testText.split('\n').slice(0, 6).join('\n'),
      refCount: refs.length,
      fileCount: unique.length,
      missing: detail,
      missingCount: missing.length,
      ownConf,
      checkedAt: Date.now(),
    };
  }

  /* 一键修复（1.2.72）：把「引用缺失证书」的 server 块从**我们自己生成的**
   * frp-console.conf 里摘掉并 reload；别人家的配置（宝塔站点等）只报告，不动手。 */
  async repairNginxCertRefs({ paths = [] } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const needles = (Array.isArray(paths) ? paths : []).map((p) => String(p || '').trim()).filter(Boolean);
    if (!needles.length) return { ok: false, error: '没有需要修复的证书引用' };
    const confInfo = await this.detectNginxConfDir();
    const confPath = `${confInfo.dir}/frp-console.conf`;
    const cat = await this.exec(`cat ${shellQuote(confPath)} 2>/dev/null || true`, 10000);
    const original = String(cat.stdout || '');
    if (!original.trim()) return { ok: true, changed: false, note: '没有 frp-console.conf，无需修复' };
    const stripped = removeServerBlocks(original, needles);
    if (!stripped.removed) {
      return { ok: true, changed: false, note: '引用缺失证书的块不在 frp-console.conf 里（属于其它站点配置），未改动', confPath };
    }
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const stamp = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
    const bak = await this.nginxBackup(confPath, prefix, stamp);
    const backup = bak.ok ? bak.backup : '';
    const b64 = Buffer.from(stripped.text, 'utf8').toString('base64');
    const tmp = '/tmp/frp-console-nginx.repair.conf';
    await this.exec(`base64 -d > ${tmp}`, 15000, { stdin: `${b64}\n` });
    const install = await this.exec(`${prefix}install -m 644 ${tmp} ${shellQuote(confPath)}`, 10000);
    await this.exec(`rm -f ${tmp} 2>/dev/null || true`, 6000);
    if (!install.ok) {
      const why = (install.stderr || install.stdout || '权限不足').trim();
      return { ok: false, error: `写入 nginx 配置失败：${why}${explainFsError(why)}` };
    }
    const nginxBin = (await this.detectNginxBinary()) || 'nginx';
    const test = await this.exec(`${prefix}${shellQuote(nginxBin)} -t 2>&1`, 15000);
    const testText = `${test.stdout || ''}\n${test.stderr || ''}`.trim();
    if (/\[emerg\]|\[error\]/i.test(testText)) {
      await this.exec(`${prefix}cp -p ${shellQuote(backup)} ${shellQuote(confPath)} 2>/dev/null || true`, 8000);
      return { ok: false, error: `摘掉引用块后 nginx -t 仍失败，已还原：${testText.split('\n').slice(0, 3).join(' ')}` };
    }
    const reload = await this.reloadNginx();
    return { ok: true, changed: true, confPath, backup, reloaded: !!reload.ok, note: '已摘掉引用缺失证书的块并重新加载 nginx' };
  }

  /* 只读：把某个配置里「引用这些证书」的那几行连同上下文取出来，给用户看现场。
   * 体检报出「其它站点配置引用了不存在的证书」时，光给路径用户没法判断该不该动。 */
  async readConfAround({ file, paths = [], context = 6 } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const target = validNginxConfPath(file);
    if (!target) {
      return { ok: false, error: `只支持查看 nginx 目录下的配置：${String(file || '').trim()}` };
    }
    const needles = (Array.isArray(paths) ? paths : []).map((p) => String(p || '').trim()).filter(Boolean);
    const cat = await this.exec(`cat ${shellQuote(target)} 2>/dev/null || true`, 12000);
    const all = String(cat.stdout || '').split('\n');
    if (!all.length || (all.length === 1 && !all[0].trim())) return { ok: false, error: `读不到 ${target}` };
    const hit = all.findIndex((line) => needles.some((n) => line.includes(n)));
    const start = Math.max(0, (hit < 0 ? 0 : hit) - context);
    const end = Math.min(all.length, (hit < 0 ? 0 : hit) + context + 1);
    return {
      ok: true,
      file: target,
      totalLines: all.length,
      hitLine: hit >= 0 ? hit + 1 : 0,
      startLine: start + 1,
      lines: all.slice(start, end).map((text, i) => ({ no: start + i + 1, text })),
    };
  }

  /* 「其它站点」里那条悬空引用，给一个固定动作：把那几行**注释掉**（不删文件、不删整块），
   * 备份 + nginx -t + reload，失败还原。为什么不是删块：那不是我们生成的配置，
   * 注释掉既解除了悬空引用，又把原文留在文件里，用户随时能改回来。 */
  async commentCertRef({ file, paths = [] } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const target = validNginxConfPath(file);
    if (!target) {
      return { ok: false, error: `只支持修改 nginx 目录下的配置：${String(file || '').trim()}` };
    }
    const needles = (Array.isArray(paths) ? paths : []).map((p) => String(p || '').trim()).filter(Boolean);
    if (!needles.length) return { ok: false, error: '没有指定要处理的证书路径' };
    const cat = await this.exec(`cat ${shellQuote(target)} 2>/dev/null || true`, 12000);
    const original = String(cat.stdout || '');
    if (!original.trim()) return { ok: false, error: `读不到 ${target}` };
    const stamp = new Date().toISOString().slice(0, 16).replace('T', ' ');
    const lines = original.split('\n');
    let changedLines = 0;
    const afterCert = lines.map((line) => {
      if (/^\s*#/.test(line)) return line;
      if (!/(ssl_certificate(_key)?|ssl_trusted_certificate)\s+[^;]+;/.test(line)) return line;
      if (!needles.some((n) => line.includes(n))) return line;
      changedLines += 1;
      return `# ${line.trimEnd()}   # 由 FRP 控制台注释：证书文件不存在（${stamp}）`;
    });
    if (!changedLines) return { ok: true, changed: false, note: '没有找到需要注释的行（可能已被处理）' };
    /* 注释掉缺失证书后，若该配置里已经没有任何有效的 ssl_certificate 行，
     * 残留的 `listen 443 ssl;` 会让 nginx -t 直接报 "no ssl_certificate is defined" 并回滚，
     * 这里顺手把对应的 443 SSL 监听行也注释掉（保留 80 HTTP 访问，且随时可取消注释恢复）。 */
    const hasActiveCert = afterCert.some((line) => !/^\s*#/.test(line) && /^\s*ssl_certificate\s+[^;]+;/.test(line));
    const next = hasActiveCert
      ? afterCert
      : afterCert.map((line) => {
        if (/^\s*#/.test(line)) return line;
        if (/^\s*listen\s+[^;]*(?::443\b|\b443\b)[^;]*\bssl\b[^;]*;/i.test(line)
          || /^\s*listen\s+[^;]*(?::443\b|\b443\b)[^;]*\bquic\b[^;]*;/i.test(line)) {
          changedLines += 1;
          return `# ${line.trimEnd()}   # 由 FRP 控制台注释：已关闭失效 HTTPS 监听（${stamp}）`;
        }
        return line;
      });
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const nginxBin = (await this.detectNginxBinary()) || 'nginx';
    const stampFile = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
    const bak = await this.nginxBackup(target, prefix, stampFile);
    const backup = bak.ok ? bak.backup : '';
    const b64 = Buffer.from(next.join('\n'), 'utf8').toString('base64');
    const tmp = '/tmp/frp-console-nginx.comment.conf';
    await this.exec(`base64 -d > ${tmp}`, 15000, { stdin: `${b64}\n` });
    const install = await this.exec(`${prefix}install -m 644 ${tmp} ${shellQuote(target)}`, 10000);
    await this.exec(`rm -f ${tmp} 2>/dev/null || true`, 6000);
    if (!install.ok) {
      const why = (install.stderr || install.stdout || '权限不足').trim();
      return { ok: false, error: `写入失败：${why}${explainFsError(why)}` };
    }
    const test = await this.exec(`${prefix}${shellQuote(nginxBin)} -t 2>&1`, 15000);
    const testText = `${test.stdout || ''}\n${test.stderr || ''}`.trim();
    if (/\[emerg\]|\[error\]/i.test(testText)) {
      await this.exec(`${prefix}cp -p ${shellQuote(backup)} ${shellQuote(target)} 2>/dev/null || true`, 8000);
      return { ok: false, error: `注释后 nginx -t 失败，已还原：${testText.split('\n').slice(0, 3).join(' ')}` };
    }
    const reload = await this.reloadNginx();
    return { ok: true, changed: true, file: target, backup, changedLines, reloaded: !!reload.ok };
  }

  /* 我们自己生成的 frp-console.conf 里，把「引用了某张已删证书」的 server 块摘掉。
   * 强制删除证书的现场是：文件删了，我们的 443 段还指着它 → nginx -t 失败 →
   * 站点靠旧 worker 撑着，用户重启 nginx 就整站起不来。这个文件是我们自己生成的，
   * 摘掉对应块是安全且可预期的修复，比只弹一句警告有用。 */
  async stripCertFromOwnConfig({ certPath, keyPath } = {}) {
    if (!this.connected) return { ok: true, changed: false };
    const needles = [certPath, keyPath].map((s) => String(s || '').trim()).filter(Boolean);
    if (!needles.length) return { ok: true, changed: false };
    const confInfo = await this.detectNginxConfDir();
    const confPath = `${confInfo.dir}/frp-console.conf`;
    const cat = await this.exec(`cat ${shellQuote(confPath)} 2>/dev/null || true`, 8000);
    const original = String(cat.stdout || '');
    if (!original.trim()) return { ok: true, changed: false };
    const stripped = removeServerBlocks(original, needles);
    if (!stripped.removed) return { ok: true, changed: false };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const stamp = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 14);
    const bak = await this.nginxBackup(confPath, prefix, stamp);
    const backup = bak.ok ? bak.backup : '';
    const b64 = Buffer.from(stripped.text, 'utf8').toString('base64');
    const tmp = '/tmp/frp-console-nginx.strip.conf';
    await this.exec(`base64 -d > ${tmp}`, 15000, { stdin: `${b64}\n` });
    const install = await this.exec(`${prefix}install -m 644 ${tmp} ${shellQuote(confPath)}`, 10000);
    await this.exec(`rm -f ${tmp} 2>/dev/null || true`, 6000);
    if (!install.ok) {
      const why = (install.stderr || install.stdout || '权限不足').trim();
      return { ok: false, changed: false, error: `写入 nginx 配置失败：${why}${explainFsError(why)}` };
    }
    const nginxBin = (await this.detectNginxBinary()) || 'nginx';
    const test = await this.exec(`${prefix}${shellQuote(nginxBin)} -t 2>&1`, 15000);
    const testText = `${test.stdout || ''}\n${test.stderr || ''}`;
    if (!test.ok && !/syntax is ok|test is successful/i.test(testText)) {
      await this.exec(`${prefix}cp -p ${shellQuote(backup)} ${shellQuote(confPath)} 2>/dev/null || true`, 8000);
      return { ok: false, changed: false, error: `摘掉引用块后 nginx 校验仍失败，已还原配置：${(test.stderr || test.stdout || '').trim()}` };
    }
    return { ok: true, changed: true, removed: stripped.removed, confPath, backup };
  }

  /* nginx -t 校验 + reload。 */
  async reloadNginx() {
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const prefix = sudo.prefix;
    const nginxBin = (await this.detectNginxBinary()) || 'nginx';
    const test = await this.exec(`${prefix}${shellQuote(nginxBin)} -t 2>&1`, 15000);
    const testText = `${test.stdout || ''}\n${test.stderr || ''}`;
    if (!test.ok && !/syntax is ok|test is successful/i.test(testText)) {
      const raw = (test.stderr || test.stdout || '未知错误').trim();
      /* nginx 根本没装时，这里拿到的是 "bash: line 1: nginx: command not found"，
       * 说成「配置校验失败」会让用户去改配置，方向全错。 */
      if (/command not found|No such file or directory/i.test(raw)) {
        return { ok: false, error: '这台服务器上没有可用的 nginx（命令找不到）：先安装 nginx，再部署证书', nginxMissing: true };
      }
      return { ok: false, error: `nginx 配置校验失败：${raw}` };
    }
    const reload = await this.exec(`${prefix}systemctl reload nginx 2>&1 || ${prefix}service nginx reload 2>&1 || ${prefix}${shellQuote(nginxBin)} -s reload 2>&1`, 15000);
    if (!reload.ok) {
      const raw = (reload.stderr || reload.stdout || '未知错误').trim();
      if (/command not found|No such file or directory/i.test(raw)) {
        return { ok: false, error: '这台服务器上没有可用的 nginx（命令找不到）：先安装 nginx，再部署证书', nginxMissing: true };
      }
      return { ok: false, error: `nginx reload 失败：${raw}` };
    }
    return { ok: true };
  }

  /* 终止指定 PID（kill）。返回被 kill 的 PID 列表与每条结果说明；调用方随后重新探测确认端口是否释放。 */
  async killPids(pids) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const sudo = await this.detectSudo();
    if (!sudo.ok) return sudo;
    const list = [...new Set((pids || []).map(Number).filter((n) => n && n > 1))];
    if (!list.length) return { ok: false, error: '没有可终止的进程' };
    const note = [];
    for (const pid of list) {
      const r = await this.exec(`${sudo.prefix}kill ${pid} 2>&1 || true`, 8000);
      const msg = firstLine(`${r.stdout || ''}${r.stderr || ''}`);
      note.push(msg ? `PID ${pid}：${msg}` : `PID ${pid}`);
    }
    return { ok: true, killed: list, note };
  }

  /* 终止监听指定端口的非 frps 进程（探测 PID → kill）。供「端口冲突」弹窗的「终止占用进程」用。 */
  async killPortOccupants(ports) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const target = (ports || []).map(Number).filter((p) => p && p > 0);
    if (!target.length) return { ok: false, error: '没有要处理的端口' };
    const result = await this.exec('ss -lntp 2>/dev/null || netstat -ltnp 2>/dev/null', 10000);
    const listeners = this.parseListeners(result.stdout || '');
    const pids = [];
    for (const l of listeners) {
      if (target.includes(l.port) && l.process && !/^frps/i.test(l.process)) {
        pids.push(...(l.pids || []));
      }
    }
    if (!pids.length) return { ok: true, killed: [], note: ['这些端口现在没有非 frps 进程占用'] };
    return this.killPids(pids);
  }

  /* 在服务器上找一个 >= start 的空闲 TCP 端口（从当前监听端口里排除）。 */
  async findFreePort(start = 10000) {
    const result = await this.exec('ss -lntp 2>/dev/null || netstat -ltnp 2>/dev/null', 10000);
    const used = new Set(this.parseListeners(result.stdout || '').map((l) => l.port));
    let p = Math.max(1024, Math.floor(Number(start) || 10000));
    while (used.has(p)) p += 1;
    return p;
  }

  /* 把配置内容里的端口按 remap {旧端口: 新端口} 替换（bindPort / vhostHTTPPort / vhostHTTPSPort / Dashboard），
   * 返回新的 TOML 文本。用于「端口冲突」弹窗的「自动换端口」。 */
  remapConfigPorts(content, remap) {
    const parsed = frpsParseConfig(content);
    if (!parsed.ok) return { ok: false, error: parsed.error };
    const data = parsed.data;
    for (const [oldPort, newPort] of Object.entries(remap || {})) {
      const o = Number(oldPort);
      const n = Number(newPort);
      if (!o || !n || o === n) continue;
      if (data.bindPort === o) data.bindPort = n;
      if (data.vhostHTTPPort === o) data.vhostHTTPPort = n;
      if (data.vhostHTTPSPort === o) data.vhostHTTPSPort = n;
      if (data.webServer && typeof data.webServer === 'object' && data.webServer.port === o) data.webServer.port = n;
    }
    return { ok: true, content: tomlStringify(data), remap };
  }

  // 从 journalctl / 日志里挑出第一行报错原因，用于「重启后没起来」时告诉用户到底为什么。
  failureReason(logRes) {
    const lines = String((logRes && logRes.content) || '').split(/\r?\n/).filter(Boolean);
    for (let i = lines.length - 1; i >= 0; i--) {
      const line = lines[i];
      if (!/error|fatal|panic|address already in use|bind:|failed/i.test(line)) continue;
      const msg = line.replace(/^.*?frps(?:\[\d+\])?:\s*/, '').trim();
      if (msg) return msg;
    }
    return '';
  }

  async writeConfig(content, { restart = false } = {}) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    if (!this.configPath) return { ok: false, error: '未找到 frps 配置文件' };

    // 端口冲突预检：配置里要监听的 TCP 端口若已被其它进程（如 nginx 占 80/443）占用，
    // frps 会 bind 失败并陷入 systemd auto-restart 死循环。这里提前拦截，不写坏配置。
    const ports = this.configPorts(content);
    const details = await this.portConflictDetails(ports);
    const conflicts = details.map((d) => `${d.label}（${d.port}）已被 ${d.process} 占用`);
    if (conflicts.length) {
      return { ok: false, error: `配置端口与现有服务冲突，frps 会启动失败：${conflicts.join('；')}。请改用空闲端口，或先停掉占用进程。`, conflicts, conflictDetails: details };
    }

    const ext = /\.ini$/i.test(this.configPath) ? 'ini' : 'toml';
    const remoteTmp = `/tmp/frps-console-new.${ext}`;
    const base64 = Buffer.from(content, 'utf8').toString('base64');
    const writeResult = await this.exec(`base64 -d > ${remoteTmp}`, 12000, { stdin: `${base64}\n` });
    if (!writeResult.ok) return { ok: false, error: writeResult.stderr || '写入临时文件失败' };

    const verifyCommand = await this.verifyCommandFor(remoteTmp);
    if (verifyCommand) {
      const verify = await this.exec(verifyCommand, 12000);
      const message = `${verify.stdout}\n${verify.stderr}`;
      if (!verify.ok && !/unknown command|not supported|no such file/i.test(message)) {
        await this.exec(`rm -f ${remoteTmp} 2>/dev/null || true`, 6000);
        return { ok: false, error: `配置校验未通过：${(verify.stderr || verify.stdout || 'frps verify 失败').trim()}` };
      }
    }

    const stamp = await this.exec('date +%Y%m%d-%H%M%S', 8000);
    const backup = `${this.configPath}.bak-${(stamp.stdout || '').trim() || 'manual'}`;
    const backupResult = await this.exec(`cp -p ${shellQuote(this.configPath)} ${shellQuote(backup)}`, 10000);
    if (!backupResult.ok) {
      await this.exec(`rm -f ${remoteTmp} 2>/dev/null || true`, 6000);
      return { ok: false, error: `备份失败：${backupResult.stderr || '未知错误'}` };
    }

    const moveResult = await this.exec(`cp ${remoteTmp} ${shellQuote(this.configPath)}`, 10000);
    await this.exec(`rm -f ${remoteTmp} 2>/dev/null || true`, 6000);
    /* 配置里有 auth.token / 面板口令：正式文件与备份都收紧到 600，备份只留最近 10 份。 */
    await this.exec(`chmod 600 ${shellQuote(this.configPath)} ${shellQuote(backup)} 2>/dev/null || true`, 8000);
    await this.exec(`ls -1t ${shellQuote(this.configPath)}.bak-* 2>/dev/null | tail -n +11 | xargs -r rm -f`, 8000);
    await this.exec(`ls -1 ${shellQuote(this.configPath)}.bak-* 2>/dev/null | xargs -r chmod 600`, 8000);
    if (!moveResult.ok) {
      const why = (moveResult.stderr || '未知错误').trim();
      return { ok: false, error: `写入失败：${why}${explainFsError(why)}` };
    }

    let restarted = null;
    let firewall = null;
    if (restart) {
      restarted = await this.control('restart');
      // systemctl restart 命令成功 ≠ frps 真的起来了（端口冲突会让 systemd 陷入 auto-restart）。
      // 起来后校验状态；没起来就取日志、回滚配置，把服务恢复成原样再报错。
      const runningAfter = !!(restarted && restarted.after && restarted.after.status === 'running');
      if (!runningAfter) {
        const logRes = await this.logs(40);
        const reason = this.failureReason(logRes) || (restarted && restarted.error) || ((restarted && restarted.after && restarted.after.statusText) || '');
        const rollback = await this.exec(`cp -p ${shellQuote(backup)} ${shellQuote(this.configPath)}`, 10000);
        if (rollback.ok) await this.control('restart');
        return {
          ok: false,
          error: `重启后 frps 未运行${reason ? `：${reason}` : ''}。已回滚到修改前的配置。`,
          backup,
          rolledBack: !!rollback.ok,
          restarted,
        };
      }
      // frps 起来了，顺手放开防火墙端口，避免下次被防火墙拦截。
      firewall = await this.openFirewallPorts(ports);
    }
    return { ok: true, backup, restarted, firewall };
  }

  /* 从 frps 的日志尾巴里抽出「为什么没起来」，最常见的是端口被占。 */
  explainStartFailure(logTail) {
    const text = String(logTail || '');
    if (!text.trim()) return '';
    const errLine = pickFailureLine(text);
    if (/address already in use/i.test(text)) {
      return `${errLine ? `（日志：${errLine}）` : ''}；这个端口已经被别的程序占用了——在服务器上执行 ss -lntp 找出占用者并停掉，或把 frps 的 bindPort 换成空闲端口`;
    }
    /* 配置解析失败时，只贴 Go 的原始报错不够，得告诉用户下一步怎么做。 */
    if (/unmarshal|json: /i.test(text)) {
      return `${errLine ? `（日志：${errLine}）` : ''}；frps 读不了这份配置（字段类型或写法不对）——在服务器页的「配置文件」里改正后保存，保存前会先跑一遍 frps 自己的校验`;
    }
    return errLine ? `（日志最后一条错误：${errLine}）` : '';
  }

  async control(action) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    if (!['start', 'stop', 'restart'].includes(action)) return { ok: false, error: '未知操作' };
    /* info 是连上那一刻的快照：服务器上 unit 被删/被 mask 之后还拿着旧值，
     * 会走错分支（例如明明没有 unit 了，还去 systemctl start，得到一句英文 not found）。 */
    await this.inspect().catch(() => null);
    const info = this.info || {};
    const actionText = { start: '启动', stop: '停止', restart: '重启' }[action];
    const before = { status: info.status, service: info.serviceName, docker: info.docker && info.docker.name };

    if (info.dockerRunning || (info.docker && info.docker.name)) {
      const result = await this.dockerCommand(action, info.docker.name);
      if (!result.ok) return { ok: false, error: `Docker ${actionText}失败：${(result.stderr || result.stdout || '未知错误').trim()}` };
      const after = await this.inspect();
      const afterInfo = after.info || null;
      if ((action === 'start' || action === 'restart') && afterInfo && afterInfo.status && afterInfo.status !== 'running') {
        return { ok: false, error: `Docker ${actionText}后 frps 未运行（${afterInfo.statusText}）`, via: 'docker', container: info.docker.name, before, after: afterInfo };
      }
      return { ok: true, via: 'docker', container: info.docker.name, before, after: afterInfo };
    }

    if (info.hasUnit && info.serviceName) {
      const result = await this.sudoSystemctl(action, shellQuote(info.serviceName));
      if (!result.ok) {
        return { ok: false, error: `${actionText}失败：${explainServiceError((result.stderr || result.stdout || '请确认当前账户有 systemctl 权限').trim(), info.serviceName || 'frps')}` };
      }
      const after = await this.inspect();
      const afterInfo = after.info || null;
      if ((action === 'start' || action === 'restart') && afterInfo && afterInfo.status && afterInfo.status !== 'running') {
        /* 只说「未运行」等于让用户猜：把 frps 自己的日志尾巴带出来，
         * 并把最常见的「端口被占」翻译成人话。 */
        const logs = await this.exec(`journalctl -u ${shellQuote(info.serviceName)} -n 25 --no-pager 2>&1 | tail -n 25`, 12000).catch(() => null);
        const tail = String((logs && (logs.stdout || logs.stderr)) || '').trim();
        const extra = this.explainStartFailure(tail);
        return { ok: false, error: `${actionText}后 frps 未运行（${afterInfo.statusText}）${extra}`, via: 'systemd', service: info.serviceName, before, after: afterInfo, logTail: tail.slice(-800) };
      }
      if (action === 'start' || action === 'restart') await this.openFirewallForConfig();
      return { ok: true, via: 'systemd', service: info.serviceName, before, after: afterInfo };
    }

    if (action === 'stop' || action === 'restart') {
      if (!info.processAlive || !info.pids || !info.pids.length) {
        return { ok: false, error: '未检测到 frps 进程或 systemd 服务，无法停止' };
      }
      await this.exec(`kill ${info.pids.join(' ')} 2>/dev/null || true`, 8000);
      if (action === 'stop') {
        const after = await this.inspect();
        // inspect() 失败时 info 为 undefined，不能直接取属性。
        const stopped = !(after.ok && after.info && after.info.processAlive);
        return { ok: true, via: 'process', stopped, after: after.info || null };
      }
      // restart: 等旧进程退出后再拉起
      await new Promise((r) => setTimeout(r, 1200));
    }

    if ((action === 'start' || action === 'restart') && info.masked) {
      /* 裸起一个 frps 只会让 systemd 与它抢端口，重启后还没了；
       * 用户要的是「把它重新纳入服务管理」，直接说清怎么做。 */
      return {
        ok: false,
        error: `${actionText}失败：${info.maskedUnit || 'frps.service'} 已被 mask（systemd 禁止启动它）。在服务器上执行 \`systemctl unmask ${info.maskedUnit || 'frps'}\` 之后再用服务方式启动；本程序不会绕过 systemd 直接裸起进程，否则会和 systemd 抢端口、重启后也会丢`,
        via: 'masked',
        maskedUnit: info.maskedUnit || '',
      };
    }

    if (action === 'start' || action === 'restart') {
      const bin = info.binaryPath || 'frps';
      const config = this.configPath;
      if (!config) return { ok: false, error: '未找到配置文件，无法启动 frps' };
      const command = `setsid nohup ${shellQuote(bin)} -c ${shellQuote(config)} >> /var/log/frps.log 2>&1 < /dev/null & echo started`;
      let result = await this.exec(command, 10000);
      if (!result.ok) {
        result = await this.exec(`nohup ${shellQuote(bin)} -c ${shellQuote(config)} >> /var/log/frps.log 2>&1 < /dev/null & echo started`, 10000);
      }
      if (!result.ok) return { ok: false, error: `启动失败：${explainServiceError((result.stderr || result.stdout || '请确认 frps 路径与配置').trim(), 'frps')}` };
      await new Promise((r) => setTimeout(r, 1200));
      const after = await this.inspect();
      const afterInfo = after.info || null;
      if (afterInfo && afterInfo.status && afterInfo.status !== 'running') {
        return { ok: false, error: `${actionText}后 frps 未运行（${afterInfo.statusText}）`, via: 'process', pid: afterInfo.pids || [], after: afterInfo };
      }
      await this.openFirewallForConfig();
      return { ok: true, via: 'process', pid: afterInfo.pids || [], after: afterInfo };
    }

    return { ok: false, error: '没有可用的启动方式' };
  }

  async logs(lines = 200) {
    if (!this.connected) return { ok: false, error: '尚未连接服务器' };
    const count = Math.min(1000, Math.max(10, Number(lines) || 200));
    const info = this.info || {};

    /* 1) journalctl：已做过 inspect() 时直接用 info.serviceName；
     *    「实时日志」页按需建的短期 SSH 会话没有跑过 inspect()（info 为空），
     *    此时先快查默认 frps 单元，无输出再按 systemctl list-units 轻量探测实际 unit 名。 */
    const triedUnits = new Set();
    const tryJournal = async (unit) => {
      const name = String(unit || '').trim();
      if (!name || triedUnits.has(name)) return null;
      triedUnits.add(name);
      const r = await this.exec(`journalctl -u ${shellQuote(name)} -n ${count} --no-pager 2>/dev/null`, 15000);
      if (r.ok && hasRealJournalOutput(r.stdout)) {
        return { ok: true, source: `journalctl -u ${name}`, content: r.stdout };
      }
      return null;
    };

    if (info.hasUnit && info.serviceName) {
      const hit = await tryJournal(info.serviceName);
      if (hit) return hit;
    } else if (!info.hasUnit) {
      const hitDefault = await tryJournal('frps');
      if (hitDefault) return hitDefault;
      const unitsRes = await this.exec(
        "systemctl list-units --type=service --all --no-pager --no-legend 'frp*' 2>/dev/null",
        10000,
      );
      if (unitsRes.ok && unitsRes.stdout.trim()) {
        const ranked = rankServiceUnits(parseServiceUnits(unitsRes.stdout));
        for (const candidate of ranked.slice(0, 3)) {
          const hitDiscovered = await tryJournal(candidate.unit);
          if (hitDiscovered) return hitDiscovered;
        }
      }
    }

    /* 2) Docker 容器日志：info.docker 未知时轻量探测名称或镜像含 frps 的容器。 */
    let dockerName = info.docker && info.docker.name ? String(info.docker.name).trim() : '';
    if (!dockerName && !info.docker) {
      const ps = await this.exec("docker ps --format '{{.Names}}\\t{{.Image}}' 2>/dev/null", 8000);
      if (ps.ok && ps.stdout.trim()) {
        for (const raw of ps.stdout.split(/\r?\n/)) {
          const [name = '', image = ''] = raw.split('\t');
          const combined = `${name} ${image}`.toLowerCase();
          if (combined.includes('frps') || (combined.includes('frp') && !combined.includes('frpc'))) {
            dockerName = name.trim();
            break;
          }
        }
      }
    }
    if (dockerName) {
      const dockerLog = await this.exec(`docker logs --tail ${count} ${shellQuote(dockerName)} 2>&1`, 15000);
      if (dockerLog.ok && dockerLog.stdout.trim()) {
        return { ok: true, source: `docker logs ${dockerName}`, content: dockerLog.stdout };
      }
    }

    /* 3) 日志文件兜底：优先读 frps 配置里声明的 log.to / log_file，再试常见日志路径。 */
    const fileCandidates = [];
    const cfgCandidates = [
      info.configPath || '',
      '/etc/frp/frps.toml',
      '/etc/frp/frps.ini',
      '/opt/frp/frps.toml',
    ].filter(Boolean);
    const cfgProbe = await this.exec(
      `for c in ${cfgCandidates.map(shellQuote).join(' ')}; do if [ -r "$c" ]; then grep -E '^[[:space:]]*(log\\.to|to|log_file)[[:space:]]*=' "$c" 2>/dev/null | head -n 5; break; fi; done`,
      8000,
    );
    if (cfgProbe.ok && cfgProbe.stdout.trim()) {
      for (const line of cfgProbe.stdout.split(/\r?\n/)) {
        const m = /^\s*(?:log\.to|to|log_file)\s*=\s*["']?([^"'\s#]+)["']?/.exec(line);
        const target = m ? m[1].trim() : '';
        if (target && target !== 'console' && target.startsWith('/') && !fileCandidates.includes(target)) {
          fileCandidates.push(target);
        }
      }
    }
    for (const p of ['/var/log/frps.log', '/var/log/frps/frps.log', '/var/log/frp/frps.log', '/etc/frp/frps.log']) {
      if (!fileCandidates.includes(p)) fileCandidates.push(p);
    }

    const marker = '__FRP_LOG_FILE__:';
    const tailCmd = `for f in ${fileCandidates.map(shellQuote).join(' ')}; do if [ -s "$f" ] && [ -r "$f" ]; then printf '${marker}%s\\n' "$f"; tail -n ${count} "$f" 2>/dev/null; break; fi; done`;
    const tail = await this.exec(tailCmd, 12000);
    if (tail.ok && tail.stdout.trim()) {
      const linesOut = tail.stdout.split(/\r?\n/);
      if (linesOut[0] && linesOut[0].startsWith(marker)) {
        const matchedFile = linesOut[0].slice(marker.length).trim() || 'frps.log';
        const body = linesOut.slice(1).join('\n');
        if (body.trim()) return { ok: true, source: matchedFile, content: body };
      } else {
        return { ok: true, source: 'frps.log', content: tail.stdout };
      }
    }

    return { ok: false, error: '没有读取到日志，可确认 journalctl / docker logs / /var/log/frps.log' };
  }
}

/* 按 80/443 监听进程与 Docker 容器，把服务器精确归为 4 类网关状态：
 *   - clean            : 80/443 空闲且未装宿主机 nginx（可安全自动安装）
 *   - host-nginx       : 宿主机原生 nginx 或宝塔 nginx（可安全追加 frp-console.conf 共存）
 *   - external-gateway : 1Panel OpenResty / NPM / Caddy / Traefik / Apache / Docker 网关（走外部网关共存模式，不装 nginx、不强杀）
 *   - unknown-conflict : 其它非 Web 进程占用 80/443（只提示进程名与 PID，不提供一键强杀） */
function classifyGateway({ installed = false, managedBy = '', caddyManaged = false, p80 = [], p443 = [], dockerContainers = [] } = {}) {
  const allListeners = [...(p80 || []), ...(p443 || [])];
  // 若本控制台已托管 Caddy 且 80/443 由 caddy 占用（或空闲），优先识别为 managed-caddy
  if (caddyManaged && (allListeners.length === 0 || allListeners.every((l) => /^caddy$/i.test(String((l && l.process) || ''))))) {
    return {
      mode: 'managed-caddy',
      gatewayName: 'Caddy（自动 HTTPS）',
      gatewayKind: 'caddy',
      isDocker: false,
      dockerNetworkHint: '',
    };
  }
  // 80/443 有监听时，只有明确属于「宿主机已装 nginx」才算 host-nginx，绝不允许回落到 clean
  if (allListeners.length > 0) {
    const allHostNginx = installed && allListeners.every((l) => /^nginx$/i.test(String((l && l.process) || '')));
    if (allHostNginx) {
      return {
        mode: 'host-nginx',
        gatewayName: managedBy ? `${managedBy} nginx` : 'nginx',
        gatewayKind: 'nginx',
        isDocker: false,
        dockerNetworkHint: '',
      };
    }
    const procs = Array.from(new Set(allListeners.map((l) => String((l && l.process) || '').trim()).filter(Boolean)));
    const procBlob = procs.join(' ').toLowerCase();
    const isDockerProc = /docker-proxy|containerd|podman|rootlesskit/i.test(procBlob);

    const webContainers = (dockerContainers || []).filter((c) => {
      const ports = String(c.ports || '');
      const text = `${c.name || ''} ${c.image || ''}`.toLowerCase();
      return /(:80->|:443->|0\.0\.0\.0:80\b|0\.0\.0\.0:443\b|\[::\]:80\b|\[::\]:443\b)/.test(ports)
        || /1panel.*openresty|openresty|nginx-proxy-manager|nginx|caddy|traefik|baota|bt-panel/.test(text);
    });
    const matchContainer = (re) => webContainers.find((c) => re.test(`${c.name || ''} ${c.image || ''}`));

    const c1Panel = matchContainer(/1panel.*openresty|1panel-openresty/i);
    if (c1Panel) {
      return {
        mode: 'external-gateway',
        gatewayName: '1Panel OpenResty',
        gatewayKind: '1panel',
        isDocker: true,
        dockerNetworkHint: '1Panel 默认使用 host 网络，反代目标直接填 http://127.0.0.1:<端口> 即可',
      };
    }
    const cNpm = matchContainer(/nginx-proxy-manager|jc21/i);
    if (cNpm) {
      return {
        mode: 'external-gateway',
        gatewayName: 'Nginx Proxy Manager',
        gatewayKind: 'npm',
        isDocker: true,
        dockerNetworkHint: 'Docker 桥接容器内请填写宿主机网关（如 172.17.0.1:<端口> 或宿主机内网 IP）',
      };
    }
    const cTraefik = matchContainer(/traefik/i);
    if (cTraefik || /\btraefik\b/i.test(procBlob)) {
      return {
        mode: 'external-gateway',
        gatewayName: 'Traefik',
        gatewayKind: 'traefik',
        isDocker: !!cTraefik || isDockerProc,
        dockerNetworkHint: (cTraefik || isDockerProc) ? '若 Traefik 在 Docker 桥接网络中，上游地址请使用宿主机网关 IP（如 172.17.0.1:<端口>）' : '',
      };
    }
    const cCaddy = matchContainer(/caddy/i);
    if (cCaddy || /\bcaddy\b/i.test(procBlob)) {
      return {
        mode: 'external-gateway',
        gatewayName: 'Caddy',
        gatewayKind: 'caddy',
        isDocker: !!cCaddy || isDockerProc,
        dockerNetworkHint: (cCaddy || isDockerProc) ? '若 Caddy 在 Docker 桥接网络中，上游地址请使用宿主机网关 IP（如 172.17.0.1:<端口>）' : '',
      };
    }
    const cOpenResty = matchContainer(/openresty/i);
    if (cOpenResty || /\bopenresty\b/i.test(procBlob)) {
      return {
        mode: 'external-gateway',
        gatewayName: 'OpenResty',
        gatewayKind: 'openresty',
        isDocker: !!cOpenResty || isDockerProc,
        dockerNetworkHint: (cOpenResty || isDockerProc) ? '容器为 host 网络时填 http://127.0.0.1:<端口>，桥接网络填 172.17.0.1:<端口>' : '',
      };
    }
    if (/\b(apache2|httpd)\b/i.test(procBlob) || matchContainer(/httpd|apache/i)) {
      return {
        mode: 'external-gateway',
        gatewayName: 'Apache',
        gatewayKind: 'apache',
        isDocker: isDockerProc,
        dockerNetworkHint: '',
      };
    }
    const cNginx = matchContainer(/nginx|baota|bt-panel/i);
    if (cNginx || (!installed && procs.length > 0 && procs.every((p) => /^nginx$/i.test(p)))) {
      return {
        mode: 'external-gateway',
        gatewayName: cNginx ? `Docker 网关（${cNginx.name}）` : 'Docker / 容器 nginx',
        gatewayKind: 'docker-nginx',
        isDocker: true,
        dockerNetworkHint: 'host 网络容器填 http://127.0.0.1:<端口>，桥接容器填宿主机网关 IP（如 172.17.0.1:<端口>）',
      };
    }
    if (isDockerProc || webContainers.length > 0) {
      const hitName = webContainers[0] ? webContainers[0].name : '';
      return {
        mode: 'external-gateway',
        gatewayName: hitName ? `Docker 网关（${hitName}）` : 'Docker 容器网关',
        gatewayKind: 'docker',
        isDocker: true,
        dockerNetworkHint: 'host 网络容器填 http://127.0.0.1:<端口>，桥接容器填宿主机网关 IP（如 172.17.0.1:<端口>）',
      };
    }
    return {
      mode: 'unknown-conflict',
      gatewayName: procs.join('、') || '未知进程（当前账号无权读取进程名）',
      gatewayKind: 'unknown',
      isDocker: false,
      dockerNetworkHint: '',
    };
  }
  if (installed) {
    return {
      mode: 'host-nginx',
      gatewayName: managedBy ? `${managedBy} nginx` : 'nginx',
      gatewayKind: 'nginx',
      isDocker: false,
      dockerNetworkHint: '',
    };
  }
  return {
    mode: 'clean',
    gatewayName: '',
    gatewayKind: 'none',
    isDocker: false,
    dockerNetworkHint: '',
  };
}

/* 判断 journalctl 输出是否包含真实日志行（过滤 `-- No entries --` / `-- Logs begin ...` 等占位提示）。 */
function hasRealJournalOutput(text) {
  const lines = String(text || '').split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  return lines.some((l) => !/^--\s*(No entries|Logs begin|Journal begins|Boot\s)/i.test(l));
}

// 解析用户手动输入的端口（支持单端口、范围、逗号/空格分隔），返回 { ok, ranges:[{start,end,label}] } 或 { ok:false, error }。
/* 从 `ufw status` 的文本里判断某个端口/协议是否已放行（纯函数，便于单测）。
 * ufw 输出的「To」列可能是：45441/tcp、45441、16000:16002/udp、80,443/tcp、Anywhere。
 * 第二列是动作：ALLOW / LIMIT（限速放行，也算放行）/ DENY / REJECT。 */
function ufwAllowsPort(statusText, port, proto = 'tcp') {
  const n = Number(port);
  const p = proto === 'udp' ? 'udp' : 'tcp';
  const lines = String(statusText || '').split(/\r?\n/);
  for (const raw of lines) {
    const line = raw.trim();
    if (!line) continue;
    if (/^Status:/i.test(line) || /^To\s+Action\s+From/i.test(line) || /^-{2,}/.test(line)) continue;
    const tokens = line.split(/\s+/);
    if (tokens.length < 2) continue;
    const to = tokens[0];
    const action = tokens[1].toUpperCase();
    /* 只有放行类动作才算「已打开」。 */
    if (action !== 'ALLOW' && action !== 'LIMIT' && action !== 'ALLOW IN') continue;
    if (/^Anywhere/i.test(to)) {
      return { allowed: true, detail: `ufw 有「所有端口放行」规则（${action}）` };
    }
    const [spec, specProto] = to.split('/');
    if (specProto && specProto.toLowerCase() !== p) continue;
    for (const piece of String(spec || '').split(',')) {
      const part = piece.trim();
      if (!part) continue;
      const range = part.match(/^(\d+)(?::(\d+))?$/);
      if (!range) continue;
      const start = Number(range[1]);
      const end = range[2] ? Number(range[2]) : start;
      if (n >= start && n <= end) {
        return { allowed: true, detail: `ufw 已放行 ${n}/${p}（规则 ${to} ${action}）` };
      }
    }
  }
  return { allowed: false, detail: `ufw 的放行列表里没有 ${n}/${p}` };
}

function parsePortInput(text) {
  const ranges = [];
  const seen = new Set();
  for (const part of String(text || '').split(/[,，;\s]+/)) {
    const p = part.trim();
    if (!p) continue;
    let start;
    let end;
    if (/^\d{1,5}$/.test(p)) {
      start = Number(p);
      end = start;
    } else {
      const m = /^(\d{1,5})\s*[-–—:]\s*(\d{1,5})$/.exec(p);
      if (!m) return { ok: false, error: `无法识别的端口：${p}` };
      start = Number(m[1]);
      end = Number(m[2]);
      if (start > end) [start, end] = [end, start];
    }
    if (start < 1 || end > 65535) return { ok: false, error: `端口超出 1-65535 范围：${p}` };
    const key = `${start}-${end}`;
    if (seen.has(key)) continue;
    seen.add(key);
    ranges.push({ start, end, label: start === end ? `${start}` : `${start}-${end}` });
  }
  if (!ranges.length) return { ok: false, error: '请输入要放行的端口' };
  return { ok: true, ranges };
}

/* 把 shell 里的文件系统错误翻译成用户能动手的提示。
 * root 遇到 "Operation not permitted" 基本只有三种原因：文件被 chattr +i 冻结、
 * 分区只读挂载、SELinux/AppArmor 拦了——所以要把这几条出路写出来。
 */
/* systemctl 的报错也是英文原话，翻译成能动手的提示。 */
function explainServiceError(text, unit = 'frps') {
  const raw = String(text || '').trim();
  if (/Unit\s+\S+\s+(?:not found|could not be found)/i.test(raw) || /could not be found/i.test(raw)) {
    return `${raw}（这台服务器上没有 ${unit}.service 服务单元：用「从零初始化」重装 frps，或先手工把 systemd 服务建回来）`;
  }
  if (/is masked/i.test(raw)) return `${raw}（服务被 mask 了：${'systemctl unmask ' + unit} 之后再启动）`;
  if (/Start request repeated too quickly|start request repeated/i.test(raw)) {
    return `${raw}（systemd 因为反复启动失败而暂停了：先 systemctl reset-failed ${unit}，再看 journalctl -u ${unit} 找原因）`;
  }
  if (/Job for .* failed because the control process exited with error code/i.test(raw)) {
    return `${raw}（frps 进程启动后立刻退出了：看 journalctl -u ${unit} -n 30 或 /var/log/frps.log）`;
  }
  return raw;
}

function explainFsError(text) {
  const raw = String(text || '');
  if (/Operation not permitted/i.test(raw)) {
    return '（root 也被拒绝了：文件可能被设成不可修改——用 lsattr 看有没有 i 属性，chattr -i 去掉；也可能是分区只读挂载或 SELinux/AppArmor 拦截）';
  }
  if (/Read-only file system/i.test(raw)) return '（分区是只读挂载：remount 成 rw 之后再试）';
  if (/No space left on device/i.test(raw)) return '（磁盘满了：清一些空间再试）';
  if (/Permission denied/i.test(raw)) return '（权限不足：确认用的是 root 或免密 sudo）';
  if (/Too many open files/i.test(raw)) return '（服务器打开文件数到上限了：调大 fs.file-max 或 nofile）';
  return '';
}
module.exports = {
  explainFsError,
  explainServiceError, shellQuote, validNginxConfPath, validRemoteCertPath, ServerSession, parseServiceUnits, rankServiceUnits, parsePortInput, removeServerBlocks, ufwAllowsPort, parseCertRefs, parseMissingPaths, mergeNginxConf, nginxServerBlockSpans, maskedUnitFromUnitFiles, pickFailureLine, hasRealJournalOutput, classifyGateway, renderCaddyRoutes, parseCaddyDomains, removeCaddyDomainBlock };
