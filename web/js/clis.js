import { api } from './api.js';
import { mountTerminal } from './terminal.js';
import { escapeHtml, toast } from './ui.js';

// Settings > Agent CLIs: which AI CLIs are installed on this machine, and a button that installs or updates each one.
// The installer runs on the server in a terminal of its own (/ws/install?id=<cli>), shown under the list.

let view = { clis: {}, checking: true };
let deps = { meta: () => ({}) };
let shown = null; // { key, term }
const listeners = new Set();

export const cliView = () => view;
export const onClis = (fn) => listeners.add(fn);

const $ = (id) => document.getElementById(id);

export function initClis(options) {
  deps = { ...deps, ...options };
  $('cli-list').addEventListener('click', async (e) => {
    const button = e.target.closest('[data-cli]');
    if (!button) return;
    const { cli: key, act } = button.dataset;
    try {
      if (act === 'install') {
        setClis(await api('POST', `/api/clis/${encodeURIComponent(key)}/install`));
        showTerminal(key);
      } else if (act === 'log') showTerminal(key);
      else if (act === 'stop') setClis(await api('POST', `/api/clis/${encodeURIComponent(key)}/stop`));
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  $('btn-cli-refresh').addEventListener('click', async () => {
    $('btn-cli-refresh').disabled = true;
    try {
      setClis(await api('GET', '/api/clis?refresh=1'));
    } catch (err) {
      toast(err.message, 'error');
    } finally {
      $('btn-cli-refresh').disabled = false;
    }
  });
  $('cli-term-close').addEventListener('click', hideTerminal);
  $('settings-dialog').addEventListener('close', hideTerminal);
}

export function setClis(next) {
  view = next ?? view;
  renderClis();
  for (const fn of listeners) fn(view);
}

export function renderClis() {
  const list = $('cli-list');
  if (!list) return;
  const types = deps.meta().types ?? {};
  list.innerHTML = Object.entries(view.clis ?? {})
    .map(([key, c]) => {
      const st = c.installer?.state ?? 'stopped';
      const running = st === 'running' || st === 'stopping';
      const ended = st === 'exited' || st === 'stopped';
      const failed = st === 'exited' && c.installer.exitCode !== 0 && c.installer.exitCode !== null;
      const status = running
        ? '<span class="cli-state busy">installing...</span>'
        : c.path
          ? `<span class="cli-state ok" title="${escapeHtml(c.path)}">${escapeHtml(c.version || 'installed')}</span>`
          : view.checking && !view.checkedAt
            ? '<span class="cli-state">checking...</span>'
            : '<span class="cli-state off">not installed</span>';
      return `
        <div class="cli-row" style="--c:${types[key]?.color ?? '#94a3b8'}">
          <span class="type-dot"></span>
          <div class="cli-main">
            <div class="cli-name"><b>${escapeHtml(c.label)}</b> <code>${escapeHtml(c.command)}</code> ${status}${failed ? ` <span class="cli-state off">installer failed (exit ${c.installer.exitCode})</span>` : ''}</div>
            <code class="cli-cmd ellipsis" title="${escapeHtml(c.install)}">${escapeHtml(c.install.split('\n').pop())}</code>
          </div>
          ${(ended && c.installer?.hasOutput) || running ? `<button type="button" class="btn small" data-cli="${key}" data-act="log">${running ? 'Show' : 'Log'}</button>` : ''}
          ${running
            ? `<button type="button" class="btn small danger" data-cli="${key}" data-act="stop">Stop</button>`
            : `<button type="button" class="btn small ${c.path ? '' : 'primary'}" data-cli="${key}" data-act="install">${c.path ? 'Update' : 'Install'}</button>`}
        </div>`;
    })
    .join('');
}

function showTerminal(key) {
  const c = view.clis[key];
  $('cli-term').hidden = false;
  $('cli-term-title').textContent = `${c?.label ?? key} installer`;
  if (shown?.key === key) return shown.term.focus();
  hideTerminal(false);
  $('cli-term').hidden = false;
  shown = { key, term: mountTerminal($('cli-term-body'), key, { endpoint: '/ws/install', what: 'installer', theme: deps.meta().settings?.terminalTheme }) };
  requestAnimationFrame(() => {
    shown?.term.fit();
    shown?.term.focus();
    $('cli-term').scrollIntoView({ block: 'nearest' });
  });
}

function hideTerminal(hide = true) {
  shown?.term.dispose();
  shown = null;
  $('cli-term-body').innerHTML = '';
  if (hide !== false) $('cli-term').hidden = true;
}
