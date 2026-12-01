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
      key: '-----BEGIN PRIVATE KEY-----\nTEST\n-----END PRIVATE KEY-----\n',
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
