export const isLive = (status) => status.state === 'running' || status.state === 'stopping';

// working | idle | waiting | stopping | crashed | off  — drives both the robots and the list animations
export function moodOf(status) {
  if (status.state === 'running') return status.activity ?? 'working';
  if (status.state === 'stopping') return 'stopping';
  if (status.state === 'exited' && status.exitCode !== 0) return 'crashed';
  return 'off';
}

const ACTIVITY = {
  working: { label: 'working', color: '#4ade80' },
  waiting: { label: 'your turn', color: '#facc15' },
  idle: { label: 'idle', color: '#93c5fd' },
};

export function statusInfo(status) {
  switch (status.state) {
    case 'running':
      return ACTIVITY[status.activity] ?? { label: 'running', color: '#4ade80' };
    case 'stopping':
      return { label: 'stopping...', color: '#fb923c' };
    case 'exited':
      return status.exitCode === 0
        ? { label: 'exited', color: '#9ca3af' }
        : { label: `crashed (${status.exitCode})`, color: '#f87171' };
    default:
      return { label: 'stopped', color: '#9ca3af' };
  }
}

export function shellLabel(agent, meta) {
  const key = isLive(agent.status) && agent.status.shell ? agent.status.shell : agent.shell === 'default' ? meta.settings.defaultShell : agent.shell;
  return meta.shells[key]?.label ?? key;
}

export function formatBytes(n) {
  if (n == null || !Number.isFinite(n)) return '';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${i === 0 ? v : v.toFixed(v >= 100 ? 0 : 1)} ${units[i]}`;
}

export const formatRate = (bytesPerSecond) => `${formatBytes(Math.max(0, Math.round(bytesPerSecond || 0)))}/s`;

export function escapeHtml(value) {
  return String(value ?? '').replace(/[&<>"']/g, (ch) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[ch]);
}

export function toast(message, kind = '') {
  const el = document.createElement('div');
  el.className = `toast ${kind}`;
  el.textContent = message;
  document.getElementById('toasts').append(el);
  setTimeout(() => el.remove(), kind === 'error' || kind === 'warn' ? 8000 : 3000);
}

// SSH sessions use the same states, worded as a connection.
export function sshStatusInfo(status) {
  switch (status.state) {
    case 'running':
      return { label: 'connected', color: '#4ade80' };
    case 'stopping':
      return { label: 'disconnecting...', color: '#fb923c' };
    case 'exited':
      return status.exitCode === 0
        ? { label: 'disconnected', color: '#9ca3af' }
        : { label: `failed (${status.exitCode})`, color: '#f87171' };
    default:
      return { label: 'not connected', color: '#9ca3af' };
  }
}

// Fills the header above an embedded / popped-out terminal: #<prefix>-dot, -title, -status, -cmd and -toggle.
function fillHead(prefix, { color, title, info, mood, cmd, toggle, disabled }) {
  const $ = (part) => document.getElementById(`${prefix}-${part}`);
  $('dot').style.setProperty('--c', color);
  $('title').textContent = title;
  const status = $('status');
  status.textContent = info.label;
  status.style.color = info.color;
  status.dataset.mood = mood;
  $('cmd').textContent = cmd;
  $('toggle').textContent = toggle;
  $('toggle').disabled = disabled;
}

export function fillTerminalHead(agent, meta, busy, prefix = 'drawer') {
  const live = isLive(agent.status);
  const cmd = live ? agent.status.command : agent.resolvedCommand;
  fillHead(prefix, {
    color: meta.types[agent.type]?.color ?? '#94a3b8',
    title: agent.name,
    info: statusInfo(agent.status),
    mood: moodOf(agent.status),
    cmd: `${shellLabel(agent, meta)} > ${cmd || '(shell only)'}`,
    toggle: live ? 'Stop' : 'Start',
    disabled: busy || agent.status.state === 'stopping',
  });
}

export function fillSshHead(server, busy, prefix = 'drawer') {
  const live = isLive(server.status);
  fillHead(prefix, {
    color: server.color,
    title: server.name,
    info: sshStatusInfo(server.status),
    mood: sshMood(server.status),
    cmd: live ? server.status.command : server.resolvedCommand,
    toggle: live ? 'Disconnect' : server.status.state === 'stopped' ? 'Connect' : 'Reconnect',
    disabled: busy || server.status.state === 'stopping',
  });
}

// A Konsole tab (konsole.js) in a pop-out window.
export function fillKonsoleHead(tab, busy, prefix = 'drawer') {
  const live = isLive(tab.status);
  fillHead(prefix, {
    color: '#22d3ee',
    title: tab.name || tab.display,
    info: live ? { label: 'running', color: '#93c5fd' } : tab.status.state === 'exited' ? { label: `exited (${tab.status.exitCode})`, color: tab.status.exitCode ? '#f87171' : '#9ca3af' } : { label: 'not running', color: '#9ca3af' },
    mood: moodOf(tab.status),
    cmd: `${tab.display}  ·  ${tab.cwd}`,
    toggle: live ? 'Stop' : 'Start',
    disabled: busy || tab.status.state === 'stopping',
  });
}

// Drives the status animations. A quiet connection is just "idle": there is no "your turn" in a remote shell.
export const sshMood = (status) => (status.state === 'running' ? (status.activity === 'working' ? 'working' : 'idle') : moodOf(status));

// Docker terminal / log sessions
export function dockerSessionInfo(session) {
  switch (session.state) {
    case 'running':
      return { label: session.kind === 'logs' ? 'following' : 'connected', color: '#4ade80' };
    case 'starting':
      return { label: 'starting...', color: '#fb923c' };
    case 'stopped':
      return { label: 'stopped', color: '#9ca3af' };
    default:
      return session.exitCode && session.kind === 'exec'
        ? { label: `exited (${session.exitCode})`, color: '#f87171' }
        : { label: 'ended', color: '#9ca3af' };
  }
}

export function fillDockerHead(session, { color, hostName, cli = 'docker' }, busy, prefix = 'dt') {
  const running = session.state === 'running';
  const what = session.kind === 'logs' ? `${cli} ${session.command} ${session.containerName}` : `${cli} exec -it ${session.user ? `-u ${session.user} ` : ''}${session.containerName} ${session.command}`;
  fillHead(prefix, {
    color,
    title: `${session.containerName}${session.kind === 'logs' ? ' (logs)' : ''}`,
    info: dockerSessionInfo(session),
    mood: running ? 'idle' : 'off',
    cmd: `${hostName} > ${what}`,
    toggle: running ? 'Stop' : 'Reopen',
    disabled: busy,
  });
}
