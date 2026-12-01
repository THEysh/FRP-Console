'use strict';
/* 80/443 网关分类单测：覆盖裸机、宿主机 nginx/宝塔、1Panel OpenResty、NPM、Caddy、Apache、未知占用 */
const test = require('node:test');
const assert = require('node:assert/strict');
const { classifyGateway } = require('../../src/main/ssh');

test('classifyGateway：80/443 空闲且未装 nginx → clean', () => {
  const g = classifyGateway({ installed: false, p80: [], p443: [] });
  assert.equal(g.mode, 'clean');
  assert.equal(g.gatewayKind, 'none');
});

test('classifyGateway：宿主机原生 nginx 或宝塔 nginx → host-nginx', () => {
  const native = classifyGateway({
    installed: true,
    p80: [{ port: 80, process: 'nginx', pids: [101] }],
    p443: [{ port: 443, process: 'nginx', pids: [101] }],
  });
  assert.equal(native.mode, 'host-nginx');
  assert.equal(native.gatewayName, 'nginx');

  const bt = classifyGateway({
    installed: true,
    managedBy: '宝塔面板',
    p80: [{ port: 80, process: 'nginx', pids: [201] }],
    p443: [],
  });
  assert.equal(bt.mode, 'host-nginx');
  assert.equal(bt.gatewayName, '宝塔面板 nginx');
});

test('classifyGateway：1Panel Docker OpenResty → external-gateway (1panel)', () => {
  const g = classifyGateway({
    installed: false,
    p80: [{ port: 80, process: 'openresty', pids: [501] }],
    p443: [{ port: 443, process: 'openresty', pids: [501] }],
    dockerContainers: [
      { name: '1Panel-openresty-abc1', image: '1panel/openresty:1.25.3.2-1-focal', ports: '' },
    ],
  });
  assert.equal(g.mode, 'external-gateway');
  assert.equal(g.gatewayKind, '1panel');
  assert.equal(g.gatewayName, '1Panel OpenResty');
  assert.equal(g.isDocker, true);
});

test('classifyGateway：Nginx Proxy Manager (docker-proxy) → external-gateway (npm)', () => {
  const g = classifyGateway({
    installed: false,
    p80: [{ port: 80, process: 'docker-proxy', pids: [601] }],
    p443: [{ port: 443, process: 'docker-proxy', pids: [602] }],
    dockerContainers: [
      { name: 'npm', image: 'jc21/nginx-proxy-manager:latest', ports: '0.0.0.0:80->80/tcp, 0.0.0.0:443->443/tcp' },
    ],
  });
  assert.equal(g.mode, 'external-gateway');
  assert.equal(g.gatewayKind, 'npm');
  assert.equal(g.gatewayName, 'Nginx Proxy Manager');
});

test('classifyGateway：Caddy / Apache → external-gateway', () => {
  const caddy = classifyGateway({
    installed: false,
    p443: [{ port: 443, process: 'caddy', pids: [701] }],
  });
  assert.equal(caddy.mode, 'external-gateway');
  assert.equal(caddy.gatewayKind, 'caddy');

  const apache = classifyGateway({
    installed: false,
    p80: [{ port: 80, process: 'apache2', pids: [801] }],
  });
  assert.equal(apache.mode, 'external-gateway');
  assert.equal(apache.gatewayKind, 'apache');
});

test('classifyGateway：未知非 Web 进程占 80/443 → unknown-conflict', () => {
  const g = classifyGateway({
    installed: false,
    p80: [{ port: 80, process: 'python3', pids: [999] }],
    p443: [],
  });
  assert.equal(g.mode, 'unknown-conflict');
  assert.equal(g.gatewayName, 'python3');
});

test('classifyGateway：Docker host 网络 nginx（宿主机未装 nginx）不误判为 clean', () => {
  const g = classifyGateway({
    installed: false,
    p80: [{ port: 80, process: 'nginx', pids: [1201] }],
    p443: [{ port: 443, process: 'nginx', pids: [1201] }],
    dockerContainers: [
      { name: 'web-nginx', image: 'nginx:alpine', ports: '' },
    ],
  });
  assert.equal(g.mode, 'external-gateway');
  assert.equal(g.gatewayKind, 'docker-nginx');
  assert.equal(g.isDocker, true);

  // 即使 docker ps 没返回，只要宿主机未装 nginx 但 80/443 有 nginx 监听，也归类为容器 nginx
  const noDps = classifyGateway({
    installed: false,
    p80: [{ port: 80, process: 'nginx', pids: [1202] }],
    p443: [],
  });
  assert.equal(noDps.mode, 'external-gateway');
  assert.equal(noDps.gatewayKind, 'docker-nginx');
});

test('classifyGateway：非 root 权限 ss 读不到进程名（process=""）时不误判为 clean', () => {
  const g = classifyGateway({
    installed: false,
    p80: [{ port: 80, process: '', pids: [] }],
    p443: [{ port: 443, process: '', pids: [] }],
  });
  assert.equal(g.mode, 'unknown-conflict');
  assert.match(g.gatewayName, /无权读取进程名/);
});
