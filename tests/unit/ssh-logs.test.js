'use strict';
/* ServerSession.logs() 回归单测：
 * 覆盖「实时日志页临时 SSH 会话未执行 inspect()（this.info 为空）」时自动回退
 * journalctl / docker logs / frps.toml 自定义 log.to，以及过滤 `-- No entries --`。 */
const test = require('node:test');
const assert = require('node:assert/strict');
const { ServerSession, hasRealJournalOutput } = require('../../src/main/ssh');

function makeSession(handler, info = null) {
  const s = new ServerSession();
  s.connected = true;
  s.info = info;
  s.exec = async (cmd) => handler(cmd);
  return s;
}

test('hasRealJournalOutput：过滤 -- No entries -- 与空行，保留真实日志', () => {
  assert.equal(hasRealJournalOutput(''), false);
  assert.equal(hasRealJournalOutput('-- No entries --\n'), false);
  assert.equal(hasRealJournalOutput('-- Logs begin at Mon 2026-11-30 --\n-- No entries --\n'), false);
  assert.equal(hasRealJournalOutput('Nov 30 22:00:01 host frps[123]: frps started successfully\n'), true);
});

test('logs：info 为空（短期 SSH 会话）时也能自动通过 journalctl -u frps 读到日志', async () => {
  const s = makeSession((cmd) => {
    if (cmd.includes("journalctl -u 'frps'")) {
      return { ok: true, stdout: 'Nov 30 22:00:01 vps frps[99]: start frps success\n' };
    }
    return { ok: false, stdout: '' };
  }, null);

  const res = await s.logs(100);
  assert.equal(res.ok, true);
  assert.equal(res.source, 'journalctl -u frps');
  assert.match(res.content, /start frps success/);
});

test('logs：frps 单元返回 -- No entries -- 时自动发现自定义 systemd 单元名', async () => {
  const s = makeSession((cmd) => {
    if (cmd.includes("journalctl -u 'frps'")) return { ok: true, stdout: '-- No entries --\n' };
    if (cmd.includes('systemctl list-units')) {
      return { ok: true, stdout: 'frps-prod.service loaded active running FRP Server\n' };
    }
    if (cmd.includes("journalctl -u 'frps-prod'")) {
      return { ok: true, stdout: 'Nov 30 22:05:00 vps frps[200]: listening on :7000\n' };
    }
    return { ok: false, stdout: '' };
  }, null);

  const res = await s.logs(50);
  assert.equal(res.ok, true);
  assert.equal(res.source, 'journalctl -u frps-prod');
  assert.match(res.content, /listening on :7000/);
});

test('logs：无 systemd 时自动探测 docker 容器并读 docker logs', async () => {
  const s = makeSession((cmd) => {
    if (cmd.includes('docker ps')) return { ok: true, stdout: 'my-frps\tsnowdreamtech/frps:0.61.0\n' };
    if (cmd.includes("docker logs --tail 80 'my-frps'")) {
      return { ok: true, stdout: '2026-11-30 22:10:00 [I] [root.go:142] frps started\n' };
    }
    return { ok: false, stdout: '' };
  }, null);

  const res = await s.logs(80);
  assert.equal(res.ok, true);
  assert.equal(res.source, 'docker logs my-frps');
  assert.match(res.content, /frps started/);
});

test('logs：从 frps.toml 提取自定义 log.to 路径并读取日志', async () => {
  const s = makeSession((cmd) => {
    if (cmd.includes('grep -E')) return { ok: true, stdout: 'log.to = "/opt/frp/custom-frps.log"\n' };
    if (cmd.includes('__FRP_LOG_FILE__:') && cmd.includes("'/opt/frp/custom-frps.log'")) {
      return { ok: true, stdout: '__FRP_LOG_FILE__:/opt/frp/custom-frps.log\n2026-11-30 [I] ok\n' };
    }
    return { ok: false, stdout: '' };
  }, null);

  const res = await s.logs(60);
  assert.equal(res.ok, true);
  assert.equal(res.source, '/opt/frp/custom-frps.log');
  assert.match(res.content, /\[I\] ok/);
});
