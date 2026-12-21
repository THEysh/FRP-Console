'use strict';
/* 2026-12-02 深度链路审查 P0 / P1 回归单测。 */
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const https = require('node:https');
const { EventEmitter } = require('node:events');

const acme = require('../../src/main/acme');
const config = require('../../src/main/config');
const { FrpcManager } = require('../../src/main/frpc');
const { ReconnectSupervisor } = require('../../src/main/supervisor');
const { CloudflareDns } = require('../../src/main/dns');
const { ServerSession } = require('../../src/main/ssh');

test('P0-1: AcmeManager.renew() 不会因串行锁重入而永久死锁', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'frp-acme-renew-'));
  try {
    const mgr = new acme.AcmeManager({ userDataDir: tmp });
    const dir = path.join(tmp, 'certs', 'a.example.com');
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, 'metadata.json'), JSON.stringify({
      primary: 'a.example.com',
      domains: ['a.example.com'],
      email: 'ops@example.com',
    }));
    let issueCalls = 0;
    mgr._issue = async (opts) => {
      issueCalls += 1;
      return { ok: true, domains: opts.domains };
    };
    const res = await Promise.race([
      mgr.renew('a.example.com'),
      new Promise((_, reject) => setTimeout(() => reject(new Error('renew deadlocked')), 1500)),
    ]);
    assert.equal(issueCalls, 1);
    assert.deepEqual(res, { ok: true, domains: ['a.example.com'] });
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('P1-3: AcmeManager.storeCertificate() 保留既有 metadata.nginx 记录', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'frp-acme-store-'));
  try {
    const mgr = new acme.AcmeManager({ userDataDir: tmp });
    const dir = path.join(tmp, 'certs', 'b.example.com');
    fs.mkdirSync(dir, { recursive: true });
    const prevNginx = {
      ok: true,
      serverHost: '1.2.3.4',
      serverNames: 'b.example.com',
      at: '2026-12-01T00:00:00.000Z',
    };
    fs.writeFileSync(path.join(dir, 'metadata.json'), JSON.stringify({
      primary: 'b.example.com',
      domains: ['b.example.com'],
      nginx: prevNginx,
    }));
    const fullchain = fs.readFileSync(path.join(__dirname, '..', 'e2e', 'fixtures', 'tls', 'fullchain.pem'), 'utf8');
    mgr.storeCertificate({
      domains: ['b.example.com'],
      email: 'ops@example.com',
      fullchain,
      key: 'dummy-test-key\n',
    });
    const onDisk = JSON.parse(fs.readFileSync(path.join(dir, 'metadata.json'), 'utf8'));
    assert.deepEqual(onDisk.nginx, prevNginx);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('P0-2: config.normalize() 保留 transport.proxyProtocolVersion 为字符串 v1/v2', () => {
  const normalized = config.normalize({
    serverAddr: '1.2.3.4',
    serverPort: 7000,
    proxies: [
      {
        name: 'web-pp2',
        type: 'tcp',
        localIP: '127.0.0.1',
        localPort: 8080,
        remotePort: 18080,
        transport: { useEncryption: true, proxyProtocolVersion: 'v2' },
      },
      {
        name: 'web-pp1',
        type: 'tcp',
        localIP: '127.0.0.1',
        localPort: 8080,
        remotePort: 18081,
        transport: { proxyProtocolVersion: 'v1' },
      },
    ],
  });
  assert.equal(normalized.proxies[0].transport.proxyProtocolVersion, 'v2');
  assert.equal(normalized.proxies[0].transport.useEncryption, true);
  assert.equal(normalized.proxies[1].transport.proxyProtocolVersion, 'v1');
});

test('P1-1: FrpcManager.isChildAlive 在 killed=true 但尚未退出时仍为 true', () => {
  const mgr = new FrpcManager({});
  mgr.child = { killed: true, exitCode: null, signalCode: null };
  assert.equal(mgr.isChildAlive, true);

  mgr.child = { killed: true, exitCode: 0, signalCode: null };
  assert.equal(mgr.isChildAlive, false);

  mgr.child = { killed: true, exitCode: null, signalCode: 'SIGTERM' };
  assert.equal(mgr.isChildAlive, false);
});

test('P1-5: ReconnectSupervisor.arm() 在 running 期间不重复排队定时器', async () => {
  let restarts = 0;
  let releaseRestart;
  let scheduled = [];
  const sup = new ReconnectSupervisor({
    timers: {
      setTimeout: (fn) => {
        const id = scheduled.length + 1;
        scheduled.push({ id, fn, cleared: false });
        return id;
      },
      clearTimeout: (id) => {
        const hit = scheduled.find((t) => t.id === id);
        if (hit) hit.cleared = true;
      },
    },
    restart: () => new Promise((resolve) => {
      restarts += 1;
      releaseRestart = () => resolve({ ok: true });
    }),
  });
  sup.arm('exit');
  assert.equal(sup.state, 'waiting');
  assert.equal(scheduled.length, 1);

  // 触发定时器进入 running
  const runPromise = scheduled[0].fn();
  assert.equal(sup.state, 'running');
  assert.equal(restarts, 1);

  // running 期间再次 arm 必须被忽略，不能挂出第二个 timer
  sup.arm('duplicate');
  assert.equal(sup.timer, null);
  assert.equal(scheduled.length, 1);
  assert.equal(sup.state, 'running');

  releaseRestart();
  await runPromise;
  assert.equal(restarts, 1);
  assert.equal(sup.state, 'stable');
  sup.cancel();
});

test('P1-6: CloudflareDns.setARecord() 保留 *. 通配符前缀而非落到裸域', async () => {
  const seen = [];
  const origRequest = https.request;
  https.request = (first, second, third) => {
    const opts = typeof second === 'function' ? first : second;
    const cb = typeof second === 'function' ? second : third;
    const req = new EventEmitter();
    const chunks = [];
    req.write = (c) => chunks.push(Buffer.from(c));
    req.setTimeout = () => {};
    req.destroy = () => {};
    req.end = () => {
      const urlStr = typeof first === 'string'
        ? first
        : (first && first.href ? first.href : `https://${opts.hostname || ''}${opts.path || ''}`);
      const bodyStr = Buffer.concat(chunks).toString('utf8');
      const body = bodyStr ? JSON.parse(bodyStr) : null;
      seen.push({ method: opts.method, url: urlStr, body });
      const res = new EventEmitter();
      res.statusCode = 200;
      let payload = { success: false };
      if (urlStr.includes('/zones?')) {
        payload = { success: true, result: [{ id: 'zone-1', name: 'example.com' }] };
      } else if (opts.method === 'GET' && urlStr.includes('/dns_records?')) {
        payload = { success: true, result: [] };
      } else if (opts.method === 'POST' && urlStr.endsWith('/dns_records')) {
        payload = { success: true, result: { id: 'rec-1', name: body.name } };
      }
      cb(res);
      process.nextTick(() => {
        res.emit('data', Buffer.from(JSON.stringify(payload)));
        res.emit('end');
      });
    };
    return req;
  };
  try {
    const dns = new CloudflareDns('fake-token');
    const out = await dns.setARecord('*.example.com', '1.2.3.4');
    assert.equal(out.name, '*.example.com');
    const post = seen.find((r) => r.method === 'POST');
    assert.ok(post, '应发起 POST 创建 A 记录');
    assert.equal(post.body.name, '*.example.com');
    assert.equal(post.body.content, '1.2.3.4');
    const query = seen.find((r) => r.method === 'GET' && r.url.includes('/dns_records?'));
    assert.ok(query.url.includes(encodeURIComponent('*.example.com')));
  } finally {
    https.request = origRequest;
  }
});

test('ServerSession.inspect() 标准 systemd 部署仅需 1 次 SSH RTT 并填充配置缓存', async () => {
  const session = new ServerSession();
  session.connected = true;
  let execCalls = 0;
  session.exec = async () => {
    execCalls += 1;
    return {
      ok: true,
      code: 0,
      stderr: '',
      stdout: [
        '@@HOSTNAME', 'jp-vps',
        '@@OS', 'Ubuntu 24.04 LTS',
        '@@KERNEL', '6.8.0',
        '@@ARCH', 'x86_64',
        '@@UPTIME', 'up 3 days',
        '@@SERVICE', 'frps.service loaded active running frps server',
        '@@UNIT_FILES', 'frps.service enabled',
        '@@PROCESS', '1234 /usr/local/bin/frps -c /etc/frp/frps.toml',
        '@@BIN', '/usr/local/bin/frps',
        '@@BIN_EXEC', 'yes',
        '@@VERSION', '0.61.0',
        '@@LISTEN', 'LISTEN 0 4096 *:7000 *:* users:(("frps",pid=1234,fd=6))',
        '@@DOCKER', '',
        '@@DOCKER_RESTART', '',
        '@@CONFIG', '/etc/frp/frps.toml',
        '@@UNIT_NAME', 'frps.service',
        '@@UNIT_ACTIVE', 'active',
        '@@UNIT_ENABLED', 'enabled',
        '@@UNIT_EXEC', 'ExecStart=/usr/local/bin/frps -c /etc/frp/frps.toml',
        '@@CONFIG_STAMP', '1733000000:128',
        '@@CONFIG_VERIFY', 'frps: the configuration file /etc/frp/frps.toml syntax is ok',
        '@@VERIFY_RC:0',
        '@@NGINX_PROXY', 'yes',
        '@@CONFIG_CONTENT', 'bindPort = 7000', 'auth.token = "abc123"',
      ].join('\n'),
    };
  };
  const res = await session.inspect();
  assert.equal(res.ok, true);
  assert.equal(execCalls, 1, '标准部署应只发起 1 次 SSH exec');
  assert.equal(res.info.status, 'running');
  assert.equal(res.info.version, '0.61.0');
  assert.equal(res.info.boot, 'enabled');
  assert.equal(res.info.configPath, '/etc/frp/frps.toml');
  assert.equal(res.info.configExists, true);
  assert.equal(res.info.binaryExists, true);
  assert.ok(session._inspectCache, '应写入 _inspectCache 供 loadServerSnapshot 零 RTT 复用');
  assert.equal(session._inspectCache.configContent, 'bindPort = 7000\nauth.token = "abc123"');
  assert.equal(session._inspectCache.configStamp, '1733000000:128');
  assert.equal(session._inspectCache.verifyOk, true);
  assert.equal(session._inspectCache.nginxProxy, true);
});

test('ServerSession.scanCertificates() 脚本不含非法逗号，单证服务器不会被吞掉', async () => {
  const session = new ServerSession();
  session.connected = true;
  session.detectSudo = async () => ({ ok: true, prefix: '' });
  let capturedScript = '';
  session.exec = async (script) => {
    capturedScript = script;
    return {
      ok: true,
      code: 0,
      stderr: '',
      stdout: [
        '@@CERT /etc/nginx/ssl/wildcard.theysh.cn/fullchain.pem',
        'subject=CN = *.theysh.cn',
        'issuer=C = US, O = Let\'s Encrypt, CN = R10',
        'notAfter=Feb 28 00:00:00 2027 GMT',
        '@@KEY /etc/nginx/ssl/wildcard.theysh.cn/key.pem',
        '@@END',
        '@@DONE',
      ].join('\n'),
    };
  };
  const res = await session.scanCertificates();
  assert.equal(res.ok, true);
  assert.equal(res.certs.length, 1);
  assert.equal(res.certs[0].domain, '*.theysh.cn');
  assert.doesNotMatch(capturedScript, /\$\([^)]+\),/, 'for f in 列表里不能出现紧贴 $(...) 的逗号');
});

test('ServerSession.detectNginx() 单次 SSH RTT 完成探测并识别 missingCertFiles', async () => {
  const session = new ServerSession();
  session.connected = true;
  let execCalls = 0;
  session.exec = async (cmd) => {
    execCalls += 1;
    assert.match(cmd, /@@FRP_NGINX_BIN@@/);
    assert.match(cmd, /@@FRP_CERT_CHECK@@/);
    return {
      ok: true,
      stdout: [
        '@@FRP_NGINX_BIN@@',
        '/usr/sbin/nginx',
        '@@FRP_NGINX_VER@@',
        'nginx version: nginx/1.22.1',
        '@@FRP_SS@@',
        'LISTEN 0 511 0.0.0.0:80 0.0.0.0:* users:(("nginx",pid=100,fd=6))',
        'LISTEN 0 511 0.0.0.0:443 0.0.0.0:* users:(("nginx",pid=100,fd=7))',
        '@@FRP_DOCKER@@',
        '@@FRP_CONF_DIR@@',
        '/etc/nginx/conf.d\t',
        '@@FRP_CADDY_BIN@@',
        '@@FRP_CADDY_VER@@',
        '@@FRP_CADDY_CONF@@',
        '@@FRP_PROXY_EXISTS@@',
        'yes',
        '@@FRP_PROXY_CONF@@',
        'server {',
        '  server_name finder.theysh.cn;',
        '  ssl_certificate /etc/nginx/ssl/finder.theysh.cn/fullchain.pem;',
        '}',
        '@@FRP_CERT_CHECK@@',
        'MISSING /etc/nginx/ssl/finder.theysh.cn/fullchain.pem',
      ].join('\n'),
    };
  };
  const det = await session.detectNginx();
  assert.equal(execCalls, 1, 'detectNginx() 应该合并为 1 次 SSH exec 调用');
  assert.equal(det.version, '1.22.1');
  assert.equal(det.proxyConfigured, true);
  assert.deepEqual(det.serverNames, ['finder.theysh.cn']);
  assert.deepEqual(det.missingCertFiles, ['/etc/nginx/ssl/finder.theysh.cn/fullchain.pem']);
});

test('ServerSession.commentCertRef() 同步注释失效证书与 listen 443 ssl 并兼容宝塔 nginx 路径', async () => {
  const session = new ServerSession();
  session.connected = true;
  session.detectSudo = async () => ({ ok: true, prefix: '' });
  session.detectNginxBinary = async () => '/www/server/nginx/sbin/nginx';
  session.nginxBackup = async () => ({ ok: true, backup: '/var/backups/frp-console-nginx/www.theysh.cn.conf.bak' });
  session.reloadNginx = async () => ({ ok: true });
  let writtenText = '';
  let testCmd = '';
  const sampleConf = [
    'server {',
    '    listen 80;',
    '    listen 443 ssl http2;',
    '    server_name www.theysh.cn;',
    '    ssl_certificate    /www/server/panel/vhost/cert/www.theysh.cn/fullchain.pem;',
    '    ssl_certificate_key    /www/server/panel/vhost/cert/www.theysh.cn/privkey.pem;',
    '}',
  ].join('\n');
  session.exec = async (cmd, _t, opts) => {
    if (cmd.startsWith('cat ')) return { ok: true, stdout: sampleConf };
    if (cmd.startsWith('base64 -d')) {
      writtenText = Buffer.from(String(opts.stdin || '').trim(), 'base64').toString('utf8');
      return { ok: true, stdout: '' };
    }
    if (cmd.includes('-t 2>&1')) {
      testCmd = cmd;
      return { ok: true, stdout: 'syntax is ok\ntest is successful' };
    }
    return { ok: true, stdout: '' };
  };
  const res = await session.commentCertRef({
    file: '/www/server/panel/vhost/nginx/www.theysh.cn.conf',
    paths: [
      '/www/server/panel/vhost/cert/www.theysh.cn/fullchain.pem',
      '/www/server/panel/vhost/cert/www.theysh.cn/privkey.pem',
    ],
  });
  assert.equal(res.ok, true);
  assert.equal(res.changed, true);
  assert.equal(res.changedLines, 3, '应同时注释 fullchain.pem、privkey.pem 和 listen 443 ssl');
  assert.match(writtenText, /^#.*listen 443 ssl http2;/m);
  assert.match(writtenText, /^#.*fullchain\.pem;/m);
  assert.match(writtenText, /^#.*privkey\.pem;/m);
  assert.match(writtenText, /^\s*listen 80;/m, 'HTTP 80 监听应保留');
  assert.match(testCmd, /\/www\/server\/nginx\/sbin\/nginx.*-t/, '应使用 detectNginxBinary() 路径执行 -t');
});

test('ServerSession.downloadFrpsOnServer() 校验参数与远端 SHA-256 下载脚本', async () => {
  const session = new ServerSession();
  session.connected = true;
  // 非 https 地址必须被拒绝
  const badUrl = await session.downloadFrpsOnServer({
    arch: 'amd64',
    version: '0.61.0',
    releaseUrl: 'http://example.com/frp.tar.gz',
    checksumsUrl: 'https://github.com/fatedier/frp/releases/download/v0.61.0/frp_sha256_checksums.txt',
  });
  assert.equal(badUrl.ok, false);

  let capturedScript = '';
  session.exec = async (cmd) => {
    capturedScript = cmd;
    return { ok: true, stdout: '@@FRPS_DL_OK@@\n' };
  };
  const okRes = await session.downloadFrpsOnServer({
    arch: 'amd64',
    version: '0.61.0',
    releaseUrl: 'https://github.com/fatedier/frp/releases/download/v0.61.0/frp_0.61.0_linux_amd64.tar.gz',
    checksumsUrl: 'https://github.com/fatedier/frp/releases/download/v0.61.0/frp_sha256_checksums.txt',
  });
  assert.equal(okRes.ok, true);
  assert.match(okRes.remoteTmp, /^\/tmp\/frps-console-frps-\d+$/);
  assert.match(capturedScript, /sha256sum/);
  assert.match(capturedScript, /--connect-timeout 8/);
});

test('frpsBinary 内置双架构官方 SHA-256 与 frps.gz 候选路径', () => {
  const frpsBinary = require('../../src/main/frpsBinary');
  assert.match(frpsBinary.OFFICIAL_SHA256.amd64, /^[0-9a-f]{64}$/);
  assert.match(frpsBinary.OFFICIAL_SHA256.arm64, /^[0-9a-f]{64}$/);
  const cands = frpsBinary.localGzCandidates('amd64');
  assert.ok(cands.some((p) => p.endsWith('frps.gz')), '应包含 frps.gz 离线内置候选路径');
});

test('ServerSession.bootstrap() 直接上传内置 frps.gz 并在远端 gzip -dc 解压', async () => {
  const zlib = require('node:zlib');
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'frp-boot-gz-'));
  const gzFile = path.join(tmpDir, 'frps.gz');
  fs.writeFileSync(gzFile, zlib.gzipSync(Buffer.from('fake-frps-elf-binary')));
  try {
    const session = new ServerSession();
    session.connected = true;
    session.info = { arch: 'x86_64' };
    session.detectSudo = async () => ({ ok: true, prefix: '' });
    let uploadedSrc = '';
    let uploadedDest = '';
    let ranGunzip = false;
    session.uploadFile = async (src, dest) => {
      uploadedSrc = src;
      uploadedDest = dest;
      return { ok: true };
    };
    session.exec = async (cmd) => {
      if (cmd.includes('command -v gzip')) return { ok: true, stdout: 'yes\n' };
      if (cmd.includes('gzip -dc')) {
        ranGunzip = true;
        return { ok: false, stderr: 'stop-after-gunzip' };
      }
      return { ok: true, stdout: '' };
    };
    const res = await session.bootstrap({ content: 'bindPort = 7000\n', localBinary: gzFile });
    assert.equal(uploadedSrc, gzFile, '应直接上传内置 .gz 文件而不写只读安装目录');
    assert.match(uploadedDest, /\.gz$/, '远端临时目标应为 .gz');
    assert.equal(ranGunzip, true, '上传后应在远端执行 gzip -dc 解压');
    assert.equal(res.ok, false);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('upload-s3.cjs encodeS3Key 保留路径斜杠并正确编码特殊字符', () => {
  const { encodeS3Key, s3RequestWithRetry } = require('../../tools/upload-s3.cjs');
  assert.equal(typeof s3RequestWithRetry, 'function');
  assert.equal(encodeS3Key('/releases/FRP-Console-Setup-1.2.265-x64.exe'), 'releases/FRP-Console-Setup-1.2.265-x64.exe');
  assert.equal(encodeS3Key('releases/file (1).yml'), 'releases/file%20%281%29.yml');
});

test('normalizeServerProfile 与 mergeDuplicateServers 正确规范化并保留 gatewayMode / caddySyncedDomains', () => {
  const { normalizeServerProfile, mergeDuplicateServers } = require('../../src/main/settings');
  const p1 = normalizeServerProfile({
    host: '8.137.92.155',
    gatewayMode: 'managed-caddy',
    caddySyncedDomains: [' Finder.Theysh.cn ', 'jellyfin.theysh.cn', 'finder.theysh.cn', ''],
  });
  assert.equal(p1.gatewayMode, 'managed-caddy');
  assert.deepEqual(p1.caddySyncedDomains, ['finder.theysh.cn', 'jellyfin.theysh.cn']);

  const bad = normalizeServerProfile({ host: '1.2.3.4', gatewayMode: 'invalid-mode', caddySyncedDomains: 'not-array' });
  assert.equal(bad.gatewayMode, '');
  assert.deepEqual(bad.caddySyncedDomains, []);

  const merged = mergeDuplicateServers([
    normalizeServerProfile({ id: 'a', host: '8.137.92.155', lastConnectedAt: 200 }),
    normalizeServerProfile({ id: 'b', host: '8.137.92.155', lastConnectedAt: 100, gatewayMode: 'managed-caddy', caddySyncedDomains: ['finder.theysh.cn'] }),
  ]);
  assert.equal(merged.servers.length, 1);
  assert.equal(merged.servers[0].gatewayMode, 'managed-caddy');
  assert.deepEqual(merged.servers[0].caddySyncedDomains, ['finder.theysh.cn']);
});
