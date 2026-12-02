'use strict';

const { contextBridge, ipcRenderer } = require('electron');

const invoke = (channel, ...args) => ipcRenderer.invoke(channel, ...args);

/*
 * 每个频道可以有多个订阅者。
 * 早先的实现用 Map 只记住“第一个”回调，第二个订阅同一频道会静默失效；
 * 这里改成按频道挂一个转发器 + 回调集合，退订只摘掉自己那一个。
 */
const bridges = new Map();

function on(channel, callback) {
  if (typeof callback !== 'function') return () => {};
  let bridge = bridges.get(channel);
  if (!bridge) {
    bridge = { callbacks: new Set(), handler: null };
    bridge.handler = (event, payload) => {
      for (const cb of [...bridge.callbacks]) {
        try {
          cb(payload);
        } catch (e) {
          // 单个订阅者出错不能拖垮其它订阅者 / IPC 事件循环
          console.error(`[preload] ${channel} 回调异常`, e);
        }
      }
    };
    ipcRenderer.on(channel, bridge.handler);
    bridges.set(channel, bridge);
  }
  bridge.callbacks.add(callback);
  return () => {
    const current = bridges.get(channel);
    if (!current) return;
    current.callbacks.delete(callback);
    if (!current.callbacks.size) {
      ipcRenderer.removeListener(channel, current.handler);
      bridges.delete(channel);
    }
  };
}

contextBridge.exposeInMainWorld('FRP', {
  init: () => invoke('app:init'),
  refresh: () => invoke('state:refresh'),
  saveSettings: (patch) => invoke('settings:save', patch),
  pickPath: (kind) => invoke('paths:pick', kind),
  revealPath: (which) => invoke('paths:reveal', which),
  saveConfig: (config) => invoke('config:save', config),
  configRaw: () => invoke('config:raw'),
  configVerifyRaw: (content) => invoke('config:verify-raw', { content }),
  configSaveRaw: (content, restart) => invoke('config:save-raw', { content, restart }),
  saveProxy: (mode, originalName, proxy, connectionId, originalConnectionId) => invoke('proxy:save', { mode, originalName, proxy, connectionId: connectionId || '', originalConnectionId: originalConnectionId || '' }),
  deleteProxy: (name, connectionId) => invoke('proxy:delete', { name, connectionId: connectionId || '' }),
  suggestPort: (type, connectionId) => invoke('proxy:suggest-port', connectionId ? { type, connectionId } : type),
  randomPort: (type, connectionId) => invoke('proxy:random-port', connectionId ? { type, connectionId } : type),
  checkPort: (payload) => invoke('proxy:check-port', payload),
  startTunnel: () => invoke('tunnel:start'),
  stopTunnel: () => invoke('tunnel:stop'),
  restartTunnel: () => invoke('tunnel:restart'),
  reloadTunnel: () => invoke('tunnel:reload'),
  /* 多连接：按 id 操作某一条（现有 tunnel:* 仍作用于「当前选中」的那条） */
  connections: () => invoke('connections:list'),
  connectionStart: (id) => invoke('connections:start', id),
  connectionStop: (id) => invoke('connections:stop', id),
  connectionAdd: (payload) => invoke('connections:add', payload),
  connectionUpdate: (payload) => invoke('connections:update', payload),
  connectionSecret: (payload) => invoke('connections:secret', payload),
  connectionRemove: (connId) => invoke('connections:remove', connId),
  connectionActive: (connId) => invoke('connections:active', connId),
  connectionStartAll: () => invoke('connections:start-all'),
  connectionStopAll: () => invoke('connections:stop-all'),
  scanListeners: () => invoke('listen:scan'),
  certList: () => invoke('cert:list'),
  certIssue: (payload) => invoke('cert:issue', payload),
  certRenew: (domain) => invoke('cert:renew', { domain }),
  certRemove: (domain, options) => invoke('cert:remove', { domain, ...(options || {}) }),
  certNginxSync: (payload) => invoke('cert:nginx-sync', typeof payload === 'string' ? { domain: payload } : (payload || {})),
  certServerScan: (payload) => invoke('cert:server-scan', payload),
  certServerScanAll: (payload) => invoke('cert:server-scan-all', payload),
  certServerRemove: (payload) => invoke('cert:server-remove', payload),
  certReplaceRefs: (payload) => invoke('cert:replace-refs', payload),
  certDisableRefs: (payload) => invoke('cert:disable-refs', payload),
  certImport: (payload) => invoke('cert:import', payload),
  dnsState: () => invoke('dns:state'),
  dnsSave: (payload) => invoke('dns:save', payload),
  dnsResolve: (domain) => invoke('dns:resolve', domain),
  dnsSetA: (payload) => invoke('dns:set-a', payload),
  dnsInspect: (payload) => invoke('dns:inspect', payload),
  dnsAddRecord: (payload) => invoke('dns:add-record', payload),
  dnsDelRecord: (payload) => invoke('dns:del-record', payload),
  dnsVerify: (payload) => invoke('dns:verify', payload),
  serverState: () => invoke('server:state'),
  serverKnownHosts: () => invoke('server:known-hosts'),
  serverTrustHost: (payload) => invoke('server:trust-host', payload),
  serverForgetHost: (payload) => invoke('server:forget-host', payload),
  openStartupFolder: () => invoke('app:open-startup-folder'),
  serverRecheck: () => invoke('server:recheck'),
  serverSelect: (id) => invoke('server:select', { id }),
  serverProfileSave: (payload) => invoke('server:profile-save', payload),
  serverProfileDelete: (id, force) => invoke('server:profile-delete', { id, force }),
  serverProfilesDedupe: () => invoke('server:profiles-dedupe'),
  serverProfileClearPassword: (id) => invoke('server:profile-clear-password', { id }),
  serverApply: (id, force) => invoke('server:apply', { id, force }),
  serverBindClient: (payload) => invoke('server:bind-client', payload),
  serverConnect: (payload) => invoke('server:connect', payload),
  serverDisconnect: () => invoke('server:disconnect'),
  serverRefresh: () => invoke('server:refresh'),
  serverReadConfig: () => invoke('server:read-config'),
  serverBootstrap: (fields, options = {}) => invoke('server:bootstrap', { fields, ...options }),
  serverBootstrapCancel: () => invoke('server:bootstrap-cancel'),
  serverUninstall: (payload) => invoke('server:uninstall', payload),
  serverSelfTest: (layer) => invoke('server:selftest', { layer }),
  serverNginxState: () => invoke('server:nginx-state'),
  serverNginxSetup: (payload) => invoke('server:nginx-setup', payload),
  serverNginxFree: () => invoke('server:nginx-free'),
  serverNginxExternal: (payload) => invoke('server:nginx-external', payload),
  serverCaddySetup: (payload) => invoke('server:caddy-setup', payload),
  serverCaddySync: (payload) => invoke('server:caddy-sync', payload),
  serverNginxHealth: (payload) => invoke('server:nginx-health', payload),
  serverNginxRepair: (payload) => invoke('server:nginx-repair', payload),
  serverNginxConfView: (payload) => invoke('server:nginx-conf-view', payload),
  serverNginxCommentRef: (payload) => invoke('server:nginx-comment-ref', payload),
  serverNginxDisableSite: (payload) => invoke('server:nginx-disable-site', payload),
  serverVhostEnable: (payload) => invoke('server:vhost-enable', payload),
  serverFirewallState: () => invoke('server:firewall-state'),
  serverFirewallOpen: () => invoke('server:firewall-open'),
  serverFirewallInstall: () => invoke('server:firewall-install'),
  serverFirewallOpenPorts: (text, proto) => invoke('server:firewall-open-ports', (text && typeof text === 'object') ? text : { text, proto }),
  serverFirewallClose: (payload) => invoke('server:firewall-close', payload),
  serverProbePort: (payload) => invoke('server:probe-port', payload),
  // SSH 交互式终端：打开/关闭走 invoke；按键与尺寸调整是高频小消息，走 send。
  shellOpen: (payload) => invoke('server:shell-open', payload),
  shellInput: (text) => ipcRenderer.send('server:shell-input', { text }),
  shellResize: (rows, cols) => ipcRenderer.send('server:shell-resize', { rows, cols }),
  shellClose: () => invoke('server:shell-close'),
  serverKillPorts: (ports) => invoke('server:kill-ports', { ports }),
  serverControl: (action) => invoke('server:control', { action }),
  serverSaveConfig: (content, restart, resolve) => invoke('server:save-config', { content, restart, resolve }),
  serverRotateWebPassword: () => invoke('server:rotate-web-password'),
  serverLogs: (lines, opts) => invoke('server:logs', typeof lines === 'object' && lines ? lines : { lines, ...(opts || {}) }),
  probeTcp: (host, port, timeout) => invoke('probe:tcp', { host, port, timeout }),
  getLogs: (limit, since) => invoke('logs:get', { limit, since }),
  clearLogs: () => invoke('logs:clear'),
  exportLogs: () => invoke('logs:export'),
  copy: (text) => invoke('clipboard:write', text),
  clipboardRead: () => invoke('clipboard:read'),
  openUrl: (url) => invoke('shell:open', url),
  windowControl: (action) => invoke('window:control', action),
  notify: (kind, title, message) => invoke('app:notification', { kind, title, message }),
  // 自动更新：状态在主进程，渲染层只做展示与触发
  updateState: () => invoke('update:state'),
  checkUpdate: () => invoke('update:check'),
  downloadUpdate: () => invoke('update:download'),
  installUpdate: () => invoke('update:install'),
  on,
});
