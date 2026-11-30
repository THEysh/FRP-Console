'use strict';
/* P1-2（1.2.243）：连接切换竞态端到端回归。
 *
 * 复现「自动连接 B 期间切到 C」：用认证延迟的慢 SSH 让 A 的连接挂在握手阶段，
 * 期间切到 B；A 的 server:connect 完成时必须被 sessionEpoch 作废（stale），
 * activeServerId 不能被顶回 A——否则会把 B 的界面/配置顶成 A 这台机器。
 */
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { waitPort } = require('../helpers/frps.cjs');

const SLOW_PORT = 22466; // 独立端口，避开 runner 的 22422
const AUTH_DELAY_MS = 2500;

module.exports = {
  id: 'connect-switch-race',
  title: '切换竞态：慢连接期间切走，在途 server:connect 被作废（activeServerId 不被顶回）',
  needs: ['app'],
  async run(ctx) {
    let slowSshd = null;
    let inst = null;
    try {
      /* 起一个「认证延迟」的慢 SSH：让 server:connect 挂在 SSH 握手阶段，制造切换窗口。 */
      slowSshd = spawn(
        process.execPath,
        [
          path.join(__dirname, '..', 'fixtures', 'fake-sshd.cjs'),
          String(SLOW_PORT), 'mixed', 'slow-server', 'slow-token-1234567890', '', '0', '', '', '7000', '0.61.0',
        ],
        {
          cwd: path.join(__dirname, '..'),
          env: { ...process.env, FAKE_SSHD_AUTH_DELAY_MS: String(AUTH_DELAY_MS) },
          stdio: 'ignore',
          windowsHide: true,
        },
      );
      const ready = await waitPort(SLOW_PORT, '127.0.0.1', 15000);
      ctx.check('慢 SSH 已就绪', ready === true, String(ready));

      const work = path.join(ctx.dataDir, 'race');
      fs.mkdirSync(work, { recursive: true });
      const cfgA = path.join(work, 'a.toml');
      const cfgB = path.join(work, 'b.toml');
      fs.writeFileSync(cfgA, ['serverAddr = "127.0.0.1"', 'serverPort = 17911', 'log.to = "./a.log"', ''].join('\n'), 'utf8');
      fs.writeFileSync(cfgB, ['serverAddr = "127.0.0.1"', 'serverPort = 17912', 'log.to = "./b.log"', ''].join('\n'), 'utf8');

      inst = await ctx.startApp({
        cdpOffset: 41,
        seed: (dir) => {
          const ud = path.join(dir, 'frp-console-data');
          fs.mkdirSync(ud, { recursive: true });
          fs.writeFileSync(
            path.join(ud, 'settings.json'),
            JSON.stringify({
              version: 2,
              runMode: 'managed',
              adminPort: 7491,
              configPath: cfgA,
              logPath: path.join(work, 'a.log'),
              servers: [
                { id: 'prof-slow-a', name: '慢机器A', host: '127.0.0.1', port: SLOW_PORT, username: 'root' },
                { id: 'prof-b', name: '机器B', host: '127.0.0.2', port: 22, username: 'root' },
              ],
              connections: [
                { id: 'c-slow-a', name: '慢机器A', configPath: cfgA, logPath: path.join(work, 'a.log'), adminPort: 7491, host: '127.0.0.1', port: SLOW_PORT, username: 'root', serverId: 'prof-slow-a', enabled: true },
                { id: 'c-b', name: '机器B', configPath: cfgB, logPath: path.join(work, 'b.log'), adminPort: 7492, host: '127.0.0.2', port: 22, username: 'root', serverId: 'prof-b', enabled: true },
              ],
              activeConnectionId: 'c-slow-a',
              activeServerId: 'prof-slow-a',
            }, null, 2),
            'utf8',
          );
        },
      });

      /* 关键复现：不 await 慢连接，立刻切到 B，等慢连接 settle 后看 activeServerId 有没有被顶回 A。 */
      const race = JSON.parse(
        await inst.eval(`(async () => {
          const slow = FRP.serverConnect({ connectionId: 'c-slow-a', password: 'labpass', adoptProfile: false, remember: false });
          const sw = await FRP.connectionActive('c-b');
          const aResult = await slow.catch((e) => ({ ok: false, error: String((e && e.message) || e) }));
          const st = (await FRP.serverState()).data;
          return JSON.stringify({
            swOk: !!(sw && sw.ok),
            aOk: !!(aResult && aResult.ok),
            aStale: !!(aResult && aResult.stale),
            aError: String((aResult && aResult.error) || '').slice(0, 120),
            activeServerId: st.activeServerId || '',
            connected: !!st.connected,
            connHost: st.host || '',
            epoch: st.epoch,
          });
        })()`),
      );

      ctx.check('切到 B 成功', race.swOk === true, JSON.stringify(race));
      ctx.check('A 的在途连接被作废（stale）而非成功', race.aStale === true && race.aOk === false, JSON.stringify(race));
      ctx.check('activeServerId 停在 B，没有被顶回 A', race.activeServerId === 'prof-b', JSON.stringify(race));
      ctx.check('SSH 会话没有残留连在 A 上', race.connected === false, JSON.stringify(race));
    } finally {
      if (inst) { try { await inst.stop(); } catch {} }
      if (slowSshd) { try { process.kill(slowSshd.pid, 'SIGKILL'); } catch {} }
    }
  },
};
