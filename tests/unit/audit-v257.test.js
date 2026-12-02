'use strict';
/* 2026-12-02 全链路横向对齐审查 P0 / P1 回归单测 (v1.2.257)。 */
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const { ServerSession } = require('../../src/main/ssh');
const acme = require('../../src/main/acme');
const frpsConfig = require('../../src/main/frpsconfig');
const config = require('../../src/main/config');
const dnscheck = require('../../src/main/dnscheck');

test('P0-1: writeNginxProxyConfig() 原地复用宝塔/certbot 证书时写入真实 privkey.pem 路径', async () => {
  const session = new ServerSession();
  session.connected = true;
  session._sudoCache = { ok: true, prefix: '' };
  session.detectNginxConfDir = async () => ({ dir: '/etc/nginx/conf.d', managedBy: '' });
  session.tidyNginxBackups = async () => {};
  session.nginxBackup = async () => ({ ok: false, backup: '' });
  let writtenConf = '';
  session.exec = async (cmd, _timeout, opts) => {
    if (cmd.includes('CERT_OK')) return { ok: true, stdout: 'CERT_OK\nKEY_OK\n' };
    if (cmd.includes(' -t')) return { ok: true, stdout: 'nginx: configuration file /etc/nginx/nginx.conf test is successful\n' };
    if (cmd.includes('base64 -d') && opts && opts.stdin) {
      writtenConf = Buffer.from(opts.stdin.trim(), 'base64').toString('utf8');
      return { ok: true, stdout: '' };
    }
    return { ok: true, stdout: '' };
  };
  const res = await session.writeNginxProxyConfig({
    serverNames: 'ja.theysh.cn',
    certDir: '/www/server/panel/vhost/cert/ja.theysh.cn',
    certPath: '/www/server/panel/vhost/cert/ja.theysh.cn/fullchain.pem',
    keyPath: '/www/server/panel/vhost/cert/ja.theysh.cn/privkey.pem',
    frpsHttpPort: 8080,
  });
  assert.equal(res.ok, true);
  assert.match(writtenConf, /ssl_certificate \/www\/server\/panel\/vhost\/cert\/ja\.theysh\.cn\/fullchain\.pem;/);
  assert.match(writtenConf, /ssl_certificate_key \/www\/server\/panel\/vhost\/cert\/ja\.theysh\.cn\/privkey\.pem;/);
  assert.doesNotMatch(writtenConf, /\/key\.pem;/);
});

test('P0-2 & P0-3: inspect() 脚本统一使用 stat %y|%s 并检测 Caddy 托管配置', async () => {
  const session = new ServerSession();
  session.connected = true;
  let captured = '';
  session.exec = async (script) => {
    captured = script;
    return {
      ok: true,
      stdout: '@@HOSTNAME\ntest\n@@CONFIG\n/etc/frp/frps.toml\n@@CONFIG_STAMP\n2026-12-02 20:30:00 +0800|100\n@@NGINX_PROXY\nyes\n@@CONFIG_CONTENT\nbindPort = 7000\n',
    };
  };
  const res = await session.inspect();
  assert.equal(res.ok, true);
  assert.match(captured, /stat -c '%y\|%s'/);
  assert.match(captured, /frp-console\.caddy/);
  assert.equal(session._inspectCache.configStamp, '2026-12-02 20:30:00 +0800|100');
  assert.equal(session._inspectCache.nginxProxy, true);
});

test('P0-4: AcmeManager.importCertificate() 保留对象形式 info.domains 中的全部 SAN', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'frp-acme-imp-'));
  const acmeLib = require('acme-client');
  const origReadInfo = acmeLib.crypto.readCertificateInfo;
  const origSplit = acmeLib.crypto.splitPemChain;
  acmeLib.crypto.readCertificateInfo = () => ({
    domains: { commonName: 'a.example.com', altNames: ['a.example.com', 'b.example.com', '*.example.com'] },
    notBefore: new Date('2026-01-01T00:00:00Z'),
    notAfter: new Date('2027-01-01T00:00:00Z'),
  });
  acmeLib.crypto.splitPemChain = () => ['CERT_LEAF'];
  try {
    const mgr = new acme.AcmeManager({ userDataDir: tmp });
    const out = mgr.importCertificate({
      domain: 'a.example.com',
      certPem: 'DUMMY_CERT',
      keyPem: 'DUMMY_KEY',
    });
    assert.equal(out.ok, true);
    assert.deepEqual(out.domains, ['a.example.com', 'b.example.com', '*.example.com']);
  } finally {
    acmeLib.crypto.readCertificateInfo = origReadInfo;
    acmeLib.crypto.splitPemChain = origSplit;
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('P1-5: detectFirewall() 合并为单次 SSH 往返且 detectSudo() 走会话缓存', async () => {
  const session = new ServerSession();
  session.connected = true;
  let fwCalls = 0;
  let sudoCalls = 0;
  session.exec = async (cmd) => {
    if (cmd.includes('UFW_ACTIVE')) {
      fwCalls += 1;
      return { ok: true, stdout: 'IPTABLES\n' };
    }
    if (cmd.includes('id -u')) {
      sudoCalls += 1;
      return { ok: true, stdout: '0\n' };
    }
    return { ok: true, stdout: '' };
  };
  const fw = await session.detectFirewall();
  assert.equal(fw.manager, 'iptables');
  assert.equal(fwCalls, 1, 'iptables-only 机器也只应发 1 次 SSH exec');

  const s1 = await session.detectSudo();
  const s2 = await session.detectSudo();
  assert.equal(s1.ok, true);
  assert.equal(s2.ok, true);
  assert.equal(sudoCalls, 1, '同会话内 detectSudo 应命中缓存');
});

test('P1-9: allowPortsToText() 与 formatAllowPorts() 兼容数字与字符串数组不清空', () => {
  assert.equal(frpsConfig.allowPortsToText([20000, '30000-40000', { single: 50000 }]), '20000,30000-40000,50000');
  assert.equal(config.formatAllowPorts([20000, '30000-40000', { start: 50000, end: 50010 }]), '20000,30000-40000,50000-50010');
});

test('P2: checkNginxHealth() 无宿主机 nginx 时直接跳过且 testOk=true', async () => {
  const session = new ServerSession();
  session.connected = true;
  session.detectNginxBinary = async () => '';
  const health = await session.checkNginxHealth();
  assert.equal(health.ok, true);
  assert.equal(health.skipped, true);
  assert.equal(health.testOk, true);
});

test('P2: closeFirewallRules() 正确解析 iptables 冒号端口范围 8000:9000/tcp', async () => {
  const session = new ServerSession();
  session.connected = true;
  session._sudoCache = { ok: true, prefix: '' };
  session.detectFirewall = async () => ({ manager: 'iptables', active: true });
  const cmds = [];
  session.exec = async (cmd) => { cmds.push(cmd); return { ok: true, stdout: '' }; };
  const res = await session.closeFirewallRules(['8000:9000/tcp']);
  assert.equal(res.ok, true);
  assert.deepEqual(res.removed, ['8000:9000/tcp']);
  assert.ok(cmds.some((c) => c.includes('--dport 8000:9000')));
});

test('dnscheck: 免 Token 自动识别 Cloudflare 橙云 IP 段并返回 proxied', () => {
  assert.equal(dnscheck.isCloudflareIp('172.67.157.153'), true);
  assert.equal(dnscheck.isCloudflareIp('104.21.33.19'), true);
  assert.equal(dnscheck.isCloudflareIp('154.36.178.229'), false);
  assert.equal(dnscheck.isCloudflareIp('8.148.198.61'), false);

  const judged = dnscheck.judgeResolution({
    name: 'www.theysh.cn',
    serverAddr: '154.36.178.229',
    sources: [
      { id: 'cf', ok: true, status: 0, records: [{ type: 'A', value: '172.67.157.153' }, { type: 'A', value: '104.21.33.19' }] },
      { id: 'local', ok: true, records: [{ type: 'A', value: '172.67.157.153' }] },
    ],
  });
  assert.equal(judged.verdict, 'proxied');
  assert.equal(judged.tone, 'ok');
  assert.equal(judged.proxied, true);
});

test('writeCaddyRoutes() 合并为单次原子 SSH exec（替代 8 次串行 RTT）', async () => {
  const session = new ServerSession();
  session.connected = true;
  session._sudoCache = { ok: true, prefix: '' };
  let calls = 0;
  let receivedStdin = '';
  session.exec = async (script, _timeout, opts) => {
    calls += 1;
    receivedStdin = (opts && opts.stdin) || '';
    assert.match(script, /caddy validate/);
    assert.match(script, /systemctl reload caddy/);
    return { ok: true, stdout: '@@CADDY_OK\n', stderr: '' };
  };
  const res = await session.writeCaddyRoutes([{ domain: 'finder.theysh.cn', upstreamPort: 8080 }]);
  assert.equal(res.ok, true);
  assert.equal(calls, 1, 'writeCaddyRoutes 应只发起 1 次 SSH exec');
  assert.deepEqual(res.domains, ['finder.theysh.cn']);
  const decoded = Buffer.from(receivedStdin.trim(), 'base64').toString('utf8');
  assert.match(decoded, /finder\.theysh\.cn/);
});
