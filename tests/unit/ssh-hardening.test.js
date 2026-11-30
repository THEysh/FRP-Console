'use strict';
/* 第一档 SSH 加固的纯函数与 exec 行为单测：
 *  - shellQuote：防注入的引号规则
 *  - validNginxConfPath：nginx 路径白名单 + ../ 规范化
 *  - exec：stdin 传密不进 argv、超时关流、输出上限
 * （connect 被顶掉悬挂 Promise 依赖 ssh2 Client，无法在 node 下 mock，交给 e2e。） */
const test = require('node:test');
const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const ssh = require('../../src/main/ssh');

test('shellQuote：普通值包单引号，内部单引号正确转义', () => {
  assert.equal(ssh.shellQuote('frps'), "'frps'");
  assert.equal(ssh.shellQuote("a'b"), "'a'\\''b'");
});

test('shellQuote：空格 / 分号 / 反引号不再被 shell 解释', () => {
  assert.equal(ssh.shellQuote('x; rm -rf /'), "'x; rm -rf /'");
  assert.equal(ssh.shellQuote('a b'), "'a b'");
});

test('validNginxConfPath：白名单内放行', () => {
  assert.equal(ssh.validNginxConfPath('/etc/nginx/conf.d/x.conf'), '/etc/nginx/conf.d/x.conf');
  assert.equal(ssh.validNginxConfPath('/www/server/panel/vhost/cert/example.com/fullchain.pem'), '/www/server/panel/vhost/cert/example.com/fullchain.pem');
  assert.equal(ssh.validNginxConfPath('/www/server/panel/vhost/nginx/example.com.conf'), '/www/server/panel/vhost/nginx/example.com.conf');
});

test('validNginxConfPath：../ 穿越被拦截', () => {
  assert.equal(ssh.validNginxConfPath('/etc/nginx/../../tmp/x.conf'), '');
  assert.equal(ssh.validNginxConfPath('/etc/nginx/sites-enabled/../../../etc/cron.d/x'), '');
  assert.equal(ssh.validNginxConfPath('/www/server/panel/vhost/../../etc/passwd'), '');
});

test('validNginxConfPath：规范化掉 ../ 后仍在白名单内则返回规范化路径', () => {
  assert.equal(ssh.validNginxConfPath('/etc/nginx/sites-enabled/../conf.d/x.conf'), '/etc/nginx/conf.d/x.conf');
});

test('validNginxConfPath：相对路径 / 前缀混淆 / 空输入被拒', () => {
  assert.equal(ssh.validNginxConfPath('etc/nginx/x.conf'), '');
  assert.equal(ssh.validNginxConfPath('/etc/nginxfoo/x.conf'), '');
  assert.equal(ssh.validNginxConfPath(''), '');
  assert.equal(ssh.validNginxConfPath('/tmp/x.conf'), '');
});

function mockStream() {
  const stream = new EventEmitter();
  stream.stderr = new EventEmitter();
  stream.ended = null;
  stream.closed = false;
  stream.end = (data) => { stream.ended = data; };
  stream.close = () => { stream.closed = true; };
  return stream;
}

test('exec：stdin 内容经流写入并 end，不进 argv', async () => {
  const s = new ssh.ServerSession();
  s.connected = true;
  let capturedCmd = '';
  let stream = null;
  s.client = {
    exec: (cmd, opts, cb) => {
      capturedCmd = cmd;
      stream = mockStream();
      cb(null, stream);
      setImmediate(() => stream.emit('close', 0));
    },
  };
  const res = await s.exec('base64 -d > /tmp/x', 15000, { stdin: 'aGVsbG8=' });
  assert.equal(capturedCmd, 'base64 -d > /tmp/x');
  assert.equal(stream.ended, 'aGVsbG8=');
  assert.equal(res.ok, true);
});

test('exec：超时时 close 掉 SSH channel', async () => {
  const s = new ssh.ServerSession();
  s.connected = true;
  let stream = null;
  s.client = {
    exec: (cmd, opts, cb) => {
      stream = mockStream();
      cb(null, stream);
    },
  };
  const res = await s.exec('sleep 30', 20, {});
  assert.equal(res.ok, false);
  assert.equal(res.stderr, '命令执行超时');
  assert.equal(stream.closed, true);
});

test('exec：stdout 超过上限后停止累加（防内存顶爆）', async () => {
  const s = new ssh.ServerSession();
  s.connected = true;
  let stream = null;
  s.client = {
    exec: (cmd, opts, cb) => {
      stream = mockStream();
      cb(null, stream);
    },
  };
  const p = s.exec('cat /big', 15000, { maxOutputBytes: 10 });
  stream.emit('data', Buffer.from('12345'));
  stream.emit('data', Buffer.from('67890'));
  stream.emit('data', Buffer.from('ABCDE'));
  stream.emit('close', 0);
  const res = await p;
  assert.equal(res.stdout, '1234567890');
});
