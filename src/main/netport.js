'use strict';

const { execFileP, powershell } = require('./util');

function normalizeHost(raw) {
  const s = String(raw || '').trim();
  if (!s || s === '*') return '0.0.0.0';
  if (s === '[::]') return '::';
  if (s.startsWith('[') && s.endsWith(']')) return s.slice(1, -1);
  // ss 有时输出 127.0.0.53%lo 或 fe80::1%eth0，去掉接口后缀
  return s.replace(/%[^%]+$/, '');
}

function addEntry(entries, { port, host, pid = 0, name = '' }) {
  if (!port || !Number.isInteger(port) || port < 1 || port > 65535) return;
  const cleanHost = normalizeHost(host);
  if (!entries.has(port)) {
    entries.set(port, { port, hosts: new Set(), pid: pid || 0, name: name || '' });
  }
  const item = entries.get(port);
  item.hosts.add(cleanHost);
  if (!item.pid && pid) item.pid = pid;
  if (!item.name && name) item.name = name;
}

/* 解析 Linux `ss -tlnp` 输出：
 *   LISTEN 0 128 127.0.0.1:8080 0.0.0.0:* users:(("node",pid=1234,fd=18))
 *   LISTEN 0 128 [::]:443 [::]:* users:(("nginx",pid=567,fd=6)) */
function parseLinuxSs(stdout) {
  const entries = new Map();
  for (const line of String(stdout || '').split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || /^State\b/i.test(trimmed)) continue;
    const parts = trimmed.split(/\s+/);
    if (parts.length < 4) continue;
    // ss -tlnp: State Recv-Q Send-Q Local Peer [Process]
    const local = parts[3];
    const m = /^(.*):(\d+)$/.exec(local);
    if (!m) continue;
    const port = Number(m[2]);
    const host = m[1];
    const rest = parts.slice(5).join(' ');
    const pm = /\(\("([^"]+)",pid=(\d+)/.exec(rest);
    addEntry(entries, { port, host, pid: pm ? Number(pm[2]) : 0, name: pm ? pm[1] : '' });
  }
  return entries;
}

/* 解析 macOS / Linux `lsof -iTCP -sTCP:LISTEN -nP -F pcn` 输出：
 *   p1234
 *   cnode
 *   n127.0.0.1:3000
 *   n*:8080 */
function parseUnixLsof(stdout) {
  const entries = new Map();
  let curPid = 0;
  let curName = '';
  for (const line of String(stdout || '').split(/\r?\n/)) {
    if (!line) continue;
    const tag = line[0];
    const val = line.slice(1);
    if (tag === 'p') {
      curPid = Number(val) || 0;
      curName = '';
    } else if (tag === 'c') {
      curName = val.trim();
    } else if (tag === 'n') {
      // 可能带 "(LISTEN)" 后缀
      const addr = val.replace(/\s*\([^)]*\)\s*$/, '').trim();
      const m = /^(.*):(\d+)$/.exec(addr);
      if (!m) continue;
      addEntry(entries, { port: Number(m[2]), host: m[1], pid: curPid, name: curName });
    }
  }
  return entries;
}

function finalizeListeners(entries, pidToName, processError = '') {
  const listeners = [...entries.values()].map((item) => {
    const hosts = [...item.hosts].sort();
    const scopes = [...new Set(hosts.map(classifyHost))].sort((a, b) => scopeRank(b) - scopeRank(a));
    return {
      port: item.port,
      pid: item.pid,
      process: item.name || (pidToName && pidToName.get(item.pid)) || '',
      risk: riskOfPort(item.port),
      hosts,
      address: hosts.join(', '),
      loopbackOnly: hosts.every((h) => /^(127\.0\.0\.1|::1)$/.test(h)),
      scopes,
      scope: scopes[0] || 'other',
    };
  });
  listeners.sort((a, b) => a.port - b.port);
  return { ok: true, listeners, processError };
}

/**
 * 列出本机 TCP 监听端口。
 * 结果同时带上进程名与监听地址，前端可直接用于“一键发布代理”。
 */
async function listListeners() {
  if (process.platform === 'linux') {
    const ss = await execFileP('ss', ['-tlnp'], { timeout: 15000 });
    if (ss.ok) {
      const entries = parseLinuxSs(ss.stdout);
      const missing = [...entries.values()].filter((i) => !i.name).length;
      const hint = missing && missing === entries.size
        ? '当前权限下无法读取全部进程名（仅显示当前用户进程）'
        : '';
      return finalizeListeners(entries, null, hint);
    }
    const lsof = await execFileP('lsof', ['-iTCP', '-sTCP:LISTEN', '-nP', '-F', 'pcn'], { timeout: 15000 });
    if (lsof.ok || lsof.stdout) return finalizeListeners(parseUnixLsof(lsof.stdout), null, '');
    return { ok: false, error: '无法读取本机端口列表（需要 ss 或 lsof）', listeners: [] };
  }

  if (process.platform === 'darwin') {
    const lsof = await execFileP('lsof', ['-iTCP', '-sTCP:LISTEN', '-nP', '-F', 'pcn'], { timeout: 15000 });
    if (lsof.ok || lsof.stdout) return finalizeListeners(parseUnixLsof(lsof.stdout), null, '');
    return { ok: false, error: '无法读取本机端口列表（lsof 不可用）', listeners: [] };
  }

  const netstat = await execFileP('netstat.exe', ['-ano', '-p', 'tcp'], { timeout: 15000 });
  if (!netstat.ok) return { ok: false, error: '无法读取本机端口列表', listeners: [] };

  const entries = new Map();
  for (const line of netstat.stdout.split(/\r?\n/)) {
    const parts = line.trim().split(/\s+/);
    if (parts.length < 5) continue;
    if (!/LISTENING|侦听/i.test(parts[3])) continue;
    const local = parts[1];
    const portMatch = /:(\d+)$/.exec(local);
    if (!portMatch) continue;
    const port = Number(portMatch[1]);
    if (!port) continue;
    const pid = Number(parts[4]) || 0;
    const host = local.slice(0, local.length - String(port).length - 1).replace(/^\[|\]$/g, '');
    if (!entries.has(port)) {
      entries.set(port, { port, hosts: new Set(), pid });
    }
    entries.get(port).hosts.add(host);
  }

  const { names: pidToName, error: processError } = await processNames();

  /* 覆盖率要报出来。
   * tasklist 在权限不足时会“成功”返回一个只有部分进程的列表：
   * 实测 105 个监听端口里只有 12 个能对上进程名，界面上却一句提示都没有，
   * 用户只会以为那些端口不属于任何程序。 */
  const pids = [...new Set([...entries.values()].map((item) => item.pid))].filter(Boolean);
  const missing = pids.filter((pid) => !pidToName.get(pid));
  const coverage = pids.length ? (pids.length - missing.length) / pids.length : 1;
  const coverageError = missing.length && coverage < 0.8
    ? `${missing.length} / ${pids.length} 个端口的进程名读不出来（权限不足时常见；以管理员身份运行可看到全部）`
    : '';

  return finalizeListeners(entries, pidToName, coverageError || processError);
}

/* 这些端口一旦直接发布到公网，等于把本机的高危服务（文件共享、远程桌面、数据库）
 * 敞开给全网：要么本身就没有像样的认证（Redis/Memcached/Elasticsearch），要么一旦被
 * 暴力破解就是整台机器。界面上必须显眼地标出来，而不是和普通 HTTP 端口长得一样。
 * 只做静态判断，不联网、不探测。 */
const RISKY_PORTS = new Map([
  [135, 'RPC'], [137, 'NetBIOS'], [139, 'NetBIOS 文件共享'], [445, 'SMB 文件共享'],
  [3389, '远程桌面 RDP'], [5985, 'WinRM'], [5900, 'VNC'],
  [1433, 'SQL Server'], [3306, 'MySQL'], [5432, 'PostgreSQL'],
  [6379, 'Redis'], [27017, 'MongoDB'], [9200, 'Elasticsearch'], [11211, 'Memcached'],
]);
const CAREFUL_PORTS = new Map([[21, 'FTP（明文）'], [23, 'Telnet（明文）'], [22, 'SSH']]);

function riskOfPort(port) {
  const p = Number(port);
  if (RISKY_PORTS.has(p)) return { level: 'danger', label: RISKY_PORTS.get(p) };
  if (CAREFUL_PORTS.has(p)) return { level: 'warn', label: CAREFUL_PORTS.get(p) };
  return null;
}

/* 把监听地址归成几类，前端好标注“这个服务到底是只给自己、还是整个局域网/公网都能连”。
 * 只按 IP 段做静态判断，不联网、不查 DNS。 */
function classifyHost(host) {
  const text = String(host || '').trim();
  if (!text) return 'other';
  // IPv4 映射的 IPv6 地址（::ffff:127.0.0.1）还原成 IPv4 再判。
  if (/^::ffff:/i.test(text)) return classifyHost(text.replace(/^::ffff:/i, ''));
  if (/^(127\.\d+\.\d+\.\d+|::1)$/.test(text)) return 'loopback';
  if (/^(0\.0\.0\.0|\[::\]|::)$/.test(text)) return 'all';
  // 172.17~172.31 是 Docker 默认网桥/自定义网络的惯用段，单独标出来，
  // 避免用户误以为这是自己局域网里的另一台机器。
  if (/^172\.(1[7-9]|2\d|3[01])\.\d+\.\d+$/.test(text)) return 'docker';
  if (/^(10\.\d+\.\d+\.\d+|192\.168\.\d+\.\d+|172\.(1[6-9]|2\d|3[01])\.\d+\.\d+|169\.254\.\d+\.\d+)$/.test(text)) return 'lan';
  return 'public';
}

/* “开放程度”排序：越靠前越说明这个端口暴露给越多的来源。
 * 有多个地址时取最开放的那个作为主标签。 */
function scopeRank(scope) {
  return { all: 5, public: 4, lan: 3, docker: 2, loopback: 1, other: 0 }[scope] || 0;
}

/**
 * PID → 进程名。
 * 注意：这里**不能用 Get-Process**。在 Electron（GUI 子系统、无控制台）里派生 powershell 时，
 * Get-Process 会直接以退出码 1 静默失败（没有 stdout、也没有错误记录），
 * 于是“进程”列永远显示“未知”。
 *
 * 而且单一来源会漏：.NET 的 GetProcesses() 只看得到 70 来个进程（另一个会话/权限更高的
 * 进程拿不到），tasklist 更全但个别受限进程会缺。两个来源合并，才能把监听端口对上号。
 */
async function processNames() {
  const names = new Map();
  const psError = [];

  const tasklist = await execFileP('tasklist.exe', ['/FO', 'CSV', '/NH'], { timeout: 15000 });
  if (tasklist.ok) {
    for (const line of tasklist.stdout.split(/\r?\n/)) {
      const cells = line.match(/"([^"]*)"/g);
      if (!cells || cells.length < 2) continue;
      const name = cells[0].replace(/"/g, '');
      const pid = Number(cells[1].replace(/"/g, ''));
      if (pid) names.set(pid, name.replace(/\.exe$/i, ''));
    }
  } else {
    psError.push('tasklist 不可用');
  }

  const script = '[System.Diagnostics.Process]::GetProcesses() | ForEach-Object { try { "$($_.Id)=$($_.ProcessName)" } catch { } }';
  const ps = await powershell(script, { timeout: 20000 });
  if (ps.ok) {
    for (const line of ps.stdout.split(/\r?\n/)) {
      const match = /^(\d+)=(.+)$/.exec(line.trim());
      if (match && !names.has(Number(match[1]))) names.set(Number(match[1]), match[2].trim());
    }
  } else {
    const reason = (ps.stderr || '').split(/\r?\n/).map((s) => s.trim())
      .filter((line) => line && !line.startsWith('#< CLIXML'))[0] || `退出码 ${ps.code}`;
    psError.push(reason.slice(0, 80));
  }

  return { names, error: names.size ? '' : `读不到进程名：${psError.join('；')}` };
}

module.exports = { listListeners, classifyHost, riskOfPort, parseLinuxSs, parseUnixLsof };
