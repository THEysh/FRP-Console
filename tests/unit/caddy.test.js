'use strict';
/* Caddy 自动 HTTPS 辅助函数与网关分类单测 */
const test = require('node:test');
const assert = require('node:assert/strict');
const {
  classifyGateway,
  renderCaddyRoutes,
  parseCaddyDomains,
  removeCaddyDomainBlock,
  validRemoteCertPath,
  ServerSession,
} = require('../../src/main/ssh');

test('renderCaddyRoutes：去重排序并过滤通配符与非法域名', () => {
  const { content, domains } = renderCaddyRoutes([
    { domain: 'b.example.com', upstreamPort: 8080 },
    { domain: '*.example.com', upstreamPort: 8080 }, // 通配符被忽略
    { domain: 'a.example.com', upstreamPort: 18080 },
    { domain: 'a.example.com', upstreamPort: 9000 }, // 后写覆盖
    { domain: 'bad domain', upstreamPort: 8080 },
  ]);
  assert.deepEqual(domains, ['a.example.com', 'b.example.com']);
  assert.match(content, /FRP-Console managed/);
  assert.match(content, /a\.example\.com \{\n    reverse_proxy 127\.0\.0\.1:9000\n\}/);
  assert.match(content, /b\.example\.com \{\n    reverse_proxy 127\.0\.0\.1:8080\n\}/);
  assert.deepEqual(parseCaddyDomains(content), ['a.example.com', 'b.example.com']);
});

test('removeCaddyDomainBlock：精准摘除指定域名块，保留其它域名', () => {
  const { content } = renderCaddyRoutes([
    { domain: 'a.example.com', upstreamPort: 8080 },
    { domain: 'b.example.com', upstreamPort: 8080 },
  ]);
  const res = removeCaddyDomainBlock(content, 'a.example.com');
  assert.equal(res.removed, true);
  assert.deepEqual(parseCaddyDomains(res.text), ['b.example.com']);

  const miss = removeCaddyDomainBlock(res.text, 'not-exist.example.com');
  assert.equal(miss.removed, false);
});

test('classifyGateway：区分托管 Caddy 与用户自建外部 Caddy', () => {
  const managed = classifyGateway({
    installed: false,
    caddyManaged: true,
    p80: [{ port: 80, process: 'caddy', pids: [11] }],
    p443: [{ port: 443, process: 'caddy', pids: [11] }],
  });
  assert.equal(managed.mode, 'managed-caddy');
  assert.equal(managed.gatewayKind, 'caddy');

  const external = classifyGateway({
    installed: false,
    caddyManaged: false,
    p80: [{ port: 80, process: 'caddy', pids: [22] }],
    p443: [{ port: 443, process: 'caddy', pids: [22] }],
  });
  assert.equal(external.mode, 'external-gateway');
  assert.equal(external.gatewayName, 'Caddy');
});

test('parseCertificates：识别 Caddy 证书路径并标记 source=caddy', () => {
  const s = new ServerSession();
  const sample = [
    '@@CERT /var/lib/caddy/.local/share/caddy/certificates/acme-v02.api.letsencrypt.org-directory/app.example.com/app.example.com.crt',
    'subject=CN = app.example.com',
    "issuer=C = US, O = Let's Encrypt, CN = R10",
    'notAfter=Feb 28 00:00:00 2027 GMT',
    'X509v3 Subject Alternative Name:',
    '    DNS:app.example.com',
    '@@KEY /var/lib/caddy/.local/share/caddy/certificates/acme-v02.api.letsencrypt.org-directory/app.example.com/app.example.com.key',
    '@@END',
  ].join('\n');
  const list = s.parseCertificates(sample);
  assert.equal(list.length, 1);
  assert.equal(list[0].source, 'caddy');
  assert.equal(list[0].domain, 'app.example.com');
  assert.equal(list[0].issuer, "Let's Encrypt");
  assert.match(list[0].keyPath, /app\.example\.com\.key$/);
});

test('validRemoteCertPath：放行 5 类标准证书目录，拦截越权路径与 ../ 穿越', () => {
  assert.equal(validRemoteCertPath('/etc/nginx/ssl/a/fullchain.pem'), '/etc/nginx/ssl/a/fullchain.pem');
  assert.equal(validRemoteCertPath('/www/server/panel/vhost/cert/a/fullchain.pem'), '/www/server/panel/vhost/cert/a/fullchain.pem');
  assert.equal(validRemoteCertPath('/etc/letsencrypt/live/a/fullchain.pem'), '/etc/letsencrypt/live/a/fullchain.pem');
  assert.equal(
    validRemoteCertPath('/var/lib/caddy/.local/share/caddy/certificates/acme/a/a.crt'),
    '/var/lib/caddy/.local/share/caddy/certificates/acme/a/a.crt',
  );
  assert.equal(validRemoteCertPath('/etc/shadow'), '');
  assert.equal(validRemoteCertPath('/etc/nginx/../../etc/shadow'), '');
  assert.equal(validRemoteCertPath('relative/path.pem'), '');
});
