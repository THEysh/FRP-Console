'use strict';
/* 跨平台本机端口扫描解析单测（Linux ss / macOS lsof） */
const test = require('node:test');
const assert = require('node:assert/strict');
const { parseLinuxSs, parseUnixLsof } = require('../../src/main/netport');

test('parseLinuxSs：解析 IPv4 / IPv6 / 接口后缀与进程信息', () => {
  const sample = [
    'State  Recv-Q Send-Q Local Address:Port Peer Address:Port Process',
    'LISTEN 0      128    127.0.0.1:3000     0.0.0.0:*         users:(("node",pid=4201,fd=19))',
    'LISTEN 0      511    [::]:443           [::]:*            users:(("nginx",pid=812,fd=6))',
    'LISTEN 0      128    *:8080             *:*',
    'LISTEN 0      4096   127.0.0.53%lo:53   0.0.0.0:*',
  ].join('\n');

  const map = parseLinuxSs(sample);
  assert.equal(map.size, 4);

  const p3000 = map.get(3000);
  assert.equal(p3000.pid, 4201);
  assert.equal(p3000.name, 'node');
  assert.deepEqual([...p3000.hosts], ['127.0.0.1']);

  const p443 = map.get(443);
  assert.equal(p443.pid, 812);
  assert.equal(p443.name, 'nginx');
  assert.deepEqual([...p443.hosts], ['::']);

  const p8080 = map.get(8080);
  assert.equal(p8080.pid, 0);
  assert.deepEqual([...p8080.hosts], ['0.0.0.0']);

  const p53 = map.get(53);
  assert.deepEqual([...p53.hosts], ['127.0.0.53']);
});

test('parseUnixLsof：解析 macOS/Linux lsof -F pcn 输出', () => {
  const sample = [
    'p1024',
    'cPython',
    'n127.0.0.1:8000',
    'n[::1]:8000',
    'p2048',
    'cnode',
    'n*:5173 (LISTEN)',
  ].join('\n');

  const map = parseUnixLsof(sample);
  assert.equal(map.size, 2);

  const p8000 = map.get(8000);
  assert.equal(p8000.pid, 1024);
  assert.equal(p8000.name, 'Python');
  assert.deepEqual([...p8000.hosts].sort(), ['127.0.0.1', '::1']);

  const p5173 = map.get(5173);
  assert.equal(p5173.pid, 2048);
  assert.equal(p5173.name, 'node');
  assert.deepEqual([...p5173.hosts], ['0.0.0.0']);
});
