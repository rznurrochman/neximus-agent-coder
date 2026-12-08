// What the desktop app has in the agent window that the Electron pages lacked, for the web version:
//  - Terminals: shell tabs of the agent besides its CLI (/api/agents/:id/shells, /ws/shell?id=)
//  - History: search what the agents printed (their recorded sessions) and replay a recording
//  - Review: the uncommitted changes hunk by hunk, Accept (stage) / Reject (undo), then commit
//  - the ⋯ menu of the window: Parallel agent (a git worktree), Merge back, Plugins
//  - the command palette (Ctrl+K, or Ctrl+Shift+P)
// Loaded by app.js; it hooks into the agent window's markup (index.html #agent-window). initWsExtra() hands it the
// window's state when app.js gives it; without it the open agent is found from the page.
import { api } from './api.js';
import { escapeHtml, toast } from './ui.js';
import { createBulk } from './bulk.js';
import { mountTerminal } from './terminal.js';
import { themeFor } from './themes.js';
import { onThemeChange } from './appearance.js';
import { Terminal } from '/vendor/xterm/lib/xterm.mjs';
import { FitAddon } from '/vendor/xterm-addon-fit/lib/addon-fit.mjs';

const $ = (id) => document.getElementById(id);
const enc = encodeURIComponent;

// hooks from app.js (all optional): openAgentId() -> the agent of the window, openWindow(id, tab)
let hooks = {};
export function initWsExtra(h = {}) {
  hooks = h;
}

{
  const link = document.createElement('link');
  link.rel = 'stylesheet';
  link.href = '/css/ws-extra.css';
  document.head.append(link);
}

// ---------- the agents (as the server lists them) ----------

let agentsCache = [];
async function loadAgents() {
  try {
    agentsCache = await api('GET', '/api/agents');
  } catch {
    // keeps the last list
  }
  return agentsCache;
}
const agentById = (id) => agentsCache.find((a) => a.id === id);

// The agent whose window is open (null when it is closed).
function openAgentId() {
  if ($('agent-window')?.hidden) return null;
  const fromApp = hooks.openAgentId?.();
  if (fromApp !== undefined) return fromApp;
  const card = document.querySelector('.agent-card.selected[data-id]');
  if (card) return card.dataset.id;
  const name = $('aw-name')?.textContent ?? '';
  const same = agentsCache.filter((a) => a.name === name);
  return same.length === 1 ? same[0].id : null;
}

// Opens an agent's window (on a tab of app.js, or one of ours).
function openAgent(id, tab = 'cli') {
  const appTab = ['cli', 'todo', 'notes', 'info', 'git'].includes(tab) ? tab : 'cli';
  if (hooks.openWindow) hooks.openWindow(id, appTab);
  else {
    const card = document.querySelector(`.agent-card[data-id="${CSS.escape(id)}"]`);
    const button = card?.querySelector(appTab === 'todo' ? '[data-action="todo"]' : '[data-action="open"]');
    if (!button) {
      document.querySelector('.view-tab[data-view="agents"]')?.click();
      return toast('Open the agent from the list first (it is hidden by the search or a filter).');
    }
    button.click();
  }
  if (!['cli', 'todo', 'notes', 'info', 'git'].includes(tab)) requestAnimationFrame(() => showTab(tab));
}

// ---------- small dialogs ----------

function dialog(html, cls = '') {
  const d = document.createElement('dialog');
  d.className = `dialog nx-x-dialog ${cls}`;
  d.innerHTML = html;
  document.body.append(d);
  d.addEventListener('close', () => d.remove());
  d.addEventListener('click', (e) => {
    if (e.target.closest('[data-close]')) d.close();
  });
  d.showModal();
  return d;
}

function ask(title, text, value = '', { okLabel = 'OK' } = {}) {
  return new Promise((resolve) => {
    const d = dialog(`<form method="dialog">
        <h3>${escapeHtml(title)}</h3>
        <p class="nx-x-text">${escapeHtml(text)}</p>
        <input type="text" name="v" value="${escapeHtml(value)}" spellcheck="false" autocomplete="off" />
        <div class="dialog-actions"><button type="button" class="btn" data-close>Cancel</button><button class="btn primary" value="ok">${escapeHtml(okLabel)}</button></div>
      </form>`);
    const input = d.querySelector('input');
    input.select();
    let result = null;
    d.querySelector('form').addEventListener('submit', () => {
      result = input.value.trim() || null;
    });
    d.addEventListener('close', () => resolve(result));
  });
}

function confirmBox(title, text, okLabel = 'OK', danger = false) {
  return new Promise((resolve) => {
    const d = dialog(`<form method="dialog">
        <h3>${escapeHtml(title)}</h3>
        <p class="nx-x-text">${escapeHtml(text)}</p>
        <div class="dialog-actions"><button type="button" class="btn" data-close>Cancel</button><button class="btn ${danger ? 'danger confirm' : 'primary'}" value="ok">${escapeHtml(okLabel)}</button></div>
      </form>`);
    let ok = false;
    d.querySelector('form').addEventListener('submit', () => (ok = true));
    d.addEventListener('close', () => resolve(ok));
  });
}

const when = (ms) => new Date(ms).toLocaleString([], { year: 'numeric', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
const clock = (secs) => {
  const s = Math.max(0, Math.floor(secs));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const pad = (n) => String(n).padStart(2, '0');
  return h ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
};
const kb = (n) => (n >= 1048576 ? `${(n / 1048576).toFixed(1)} MB` : `${Math.max(1, Math.round(n / 1024))} KB`);

// ---------- the tabs of the agent window ----------

const TABS = [
  { key: 'x-shells', label: 'Terminals', title: 'Shell terminals of this agent, besides its CLI' },
  { key: 'x-history', label: 'History', title: 'Search what this agent printed, and replay its recorded sessions' },
  { key: 'x-review', label: 'Review', title: 'Review the uncommitted changes hunk by hunk, then commit' },
];
let current = null; // our tab that is shown, or null
let shownFor = null; // the agent our tab shows

function installWindow() {
  const win = $('agent-window');
  const tabs = $('aw-tabs');
  if (!win || !tabs || tabs.querySelector('[data-xtab]')) return;
  for (const t of TABS) {
    const b = document.createElement('button');
    b.type = 'button';
    b.dataset.xtab = t.key;
    b.title = t.title;
    b.textContent = t.label;
    tabs.append(b);
    const pane = document.createElement('div');
    pane.className = `aw-pane nx-x-pane ${t.key}`;
    pane.dataset.pane = t.key;
    pane.hidden = true;
    win.append(pane);
  }
  tabs.addEventListener('click', (e) => {
    const x = e.target.closest('[data-xtab]');
    if (x) showTab(x.dataset.xtab);
    else if (e.target.closest('[data-tab]')) leaveTab();
  });
  // the ⋯ menu of the window
  const more = document.createElement('button');
  more.className = 'aw-btn';
  more.id = 'aw-more';
  more.title = 'More: parallel agent, merge back, plugins, command palette';
  more.setAttribute('aria-label', 'More');
  more.innerHTML = '&#8943;';
  $('aw-max')?.before(more);
  more.addEventListener('click', (e) => {
    e.stopPropagation();
    const r = more.getBoundingClientRect();
    windowMenu(r.right, r.bottom + 4);
  });
  // another agent in the window, or the window closed: our tab follows
  const follow = new MutationObserver(() => {
    if (!current) return;
    const appPaneShown = [...win.querySelectorAll(':scope > [data-pane]:not(.nx-x-pane)')].some((p) => !p.hidden);
    if (win.hidden || appPaneShown) return leaveTab();
    const id = openAgentId();
    if (id && id !== shownFor) renderTab();
  });
  follow.observe(win, { attributes: true, attributeFilter: ['hidden'], subtree: true });
  follow.observe($('aw-name'), { childList: true, characterData: true, subtree: true });
}

async function showTab(key) {
  const win = $('agent-window');
  if (!win || win.hidden) return;
  // the app's own tabs and panes step aside (app.js shows them again when one of its tabs is clicked)
  for (const b of $('aw-tabs').querySelectorAll('[data-tab]')) b.classList.remove('active');
  for (const b of $('aw-tabs').querySelectorAll('[data-xtab]')) b.classList.toggle('active', b.dataset.xtab === key);
  current = key;
  shownFor = openAgentId();
  for (const p of win.querySelectorAll(':scope > [data-pane]')) p.hidden = p.dataset.pane !== key;
  await loadAgents();
  renderTab();
}

function leaveTab() {
  if (!current) return;
  for (const b of $('aw-tabs').querySelectorAll('[data-xtab]')) b.classList.remove('active');
  for (const p of $('agent-window').querySelectorAll('.nx-x-pane')) p.hidden = true;
  current = null;
  shownFor = null;
  shellsPane.dispose();
}

function renderTab() {
  const id = openAgentId();
  shownFor = id;
  const pane = $('agent-window').querySelector(`.nx-x-pane[data-pane="${current}"]`);
  if (!pane) return;
  if (!id) {
    pane.innerHTML = '<div class="empty">Open an agent first.</div>';
    return;
  }
  if (current !== 'x-shells') shellsPane.dispose();
  if (current === 'x-shells') shellsPane.render(pane, id);
  else if (current === 'x-history') historyView(pane, { agentId: id });
  else if (current === 'x-review') reviewView(pane, id);
}

// ---------- Terminals: the shell tabs of an agent ----------

const shellsPane = {
  agentId: null,
  active: null,
  term: null,
  dispose() {
    this.term?.dispose();
    this.term = null;
    this.mountedKey = null;
  },
  async render(pane, agentId, { focusNew = null } = {}) {
    if (this.agentId !== agentId) {
      this.dispose();
      this.active = null;
    }
    this.agentId = agentId;
    if (!pane.querySelector('.nx-x-shells')) {
      pane.innerHTML = `<div class="nx-x-shells">
          <div class="nx-x-bar"><div class="nx-x-shtabs" role="tablist"></div><span class="spacer"></span>
            <button type="button" class="btn small" data-new title="A new shell in the agent's folder">+ Terminal</button>
            <button type="button" class="btn small" data-new-in title="A new shell in a folder of the agent">+ In folder…</button></div>
          <div class="nx-x-shbody"></div>
        </div>`;
      pane.addEventListener('click', (e) => this.click(e, pane));
      pane.addEventListener('dblclick', (e) => {
        const tab = e.target.closest('[data-shell]');
        if (tab) this.rename(pane, tab.dataset.shell, tab.dataset.title);
      });
    }
    let tabs = [];
    try {
      tabs = await api('GET', `/api/agents/${enc(agentId)}/shells`);
    } catch (err) {
      return toast(err.message, 'error');
    }
    if (focusNew) this.active = focusNew;
    if (!tabs.some((t) => t.id === this.active)) this.active = tabs[0]?.id ?? null;
    pane.querySelector('.nx-x-shtabs').innerHTML = tabs
      .map(
        (t) => `<span class="nx-x-shtab ${t.id === this.active ? 'active' : ''}" data-shell="${escapeHtml(t.id)}" data-title="${escapeHtml(t.title)}" title="Double-click to rename">
          <button type="button" class="nx-x-shname" data-pick>&#9002; ${escapeHtml(t.title)}${t.live ? '' : ' <i>(ended)</i>'}</button>
          <button type="button" class="nx-x-shclose" data-close-shell aria-label="Close ${escapeHtml(t.title)}" title="Close this terminal (its shell ends)">&#10005;</button></span>`,
      )
      .join('');
    const body = pane.querySelector('.nx-x-shbody');
    if (!this.active) {
      this.dispose();
      body.innerHTML = '<div class="empty nx-x-center">No terminals yet. <b>+ Terminal</b> opens a shell in the agent\'s folder; it keeps running when you close the page.</div>';
      return;
    }
    if (this.mountedKey !== this.active || !this.term) {
      this.dispose();
      body.innerHTML = '';
      const host = document.createElement('div');
      host.className = 'drawer-body nx-x-term';
      body.append(host);
      this.term = mountTerminal(host, this.active, { endpoint: '/ws/shell', what: 'terminal' });
      this.mountedKey = this.active;
      requestAnimationFrame(() => this.term?.focus());
    }
  },
  async click(e, pane) {
    const id = this.agentId;
    if (e.target.closest('[data-new]') || e.target.closest('[data-new-in]')) {
      let dir = '';
      if (e.target.closest('[data-new-in]')) {
        dir = await ask('New terminal', "The folder, inside the agent's folder (e.g. src/server):", '', { okLabel: 'Open' });
        if (dir === null) return;
      }
      try {
        const r = await api('POST', `/api/agents/${enc(id)}/shells`, { dir });
        this.render(pane, id, { focusNew: r.id });
      } catch (err) {
        toast(err.message, 'error');
      }
      return;
    }
    const tab = e.target.closest('[data-shell]');
    if (!tab) return;
    if (e.target.closest('[data-close-shell]')) {
      try {
        await api('DELETE', `/api/agents/${enc(id)}/shells/${enc(tab.dataset.shell)}`);
        if (this.active === tab.dataset.shell) this.dispose();
        this.render(pane, id);
      } catch (err) {
        toast(err.message, 'error');
      }
    } else if (e.target.closest('[data-pick]')) {
      this.active = tab.dataset.shell;
      this.render(pane, id);
    }
  },
  async rename(pane, key, title) {
    const name = await ask('Rename the terminal', 'Its new name:', title, { okLabel: 'Rename' });
    if (!name) return;
    try {
      await api('PUT', `/api/agents/${enc(this.agentId)}/shells/${enc(key)}`, { title: name });
      this.render(pane, this.agentId);
    } catch (err) {
      toast(err.message, 'error');
    }
  },
};

// Opens the agent's window on its Terminals tab with a new shell.
async function newShellOf(id) {
  try {
    const r = await api('POST', `/api/agents/${enc(id)}/shells`, {});
    shellsPane.active = r.id;
    shellsPane.agentId = id;
    openAgent(id, 'x-shells');
  } catch (err) {
    toast(err.message, 'error');
  }
}

// ---------- History: search the recordings, list them, replay one ----------

// Fills `root` with the search and the recordings, of one agent (agentId) or of all of them (agentId null).
function historyView(root, { agentId = null } = {}) {
  let scopeAll = !agentId;
  root.innerHTML = `<div class="nx-x-history">
      <form class="nx-x-bar nx-x-search">
        <input type="search" name="q" placeholder="Search what ${agentId ? 'this agent' : 'the agents'} printed…" spellcheck="false" autocomplete="off" />
        ${agentId ? '<label class="check small nx-x-scope"><input type="checkbox" name="all" /> All agents</label>' : ''}
        <button class="btn small primary">Search</button>
      </form>
      <div class="nx-x-results" hidden></div>
      <h4 class="nx-x-h">Recorded sessions</h4>
      <div class="bulk-bar nx-x-bulk"></div>
      <div class="nx-x-recs"><div class="empty">Reading…</div></div>
    </div>`;
  const results = root.querySelector('.nx-x-results');
  const recs = root.querySelector('.nx-x-recs');
  const bar = root.querySelector('.nx-x-bulk');
  const scope = () => (scopeAll ? '' : agentId);
  let list = [];
  // the recordings' ids in the bulk selection: "<agent>/<start ms>" (as the server's bulk route takes them)
  const rid = (r) => `${r.agentId}/${r.id}`;
  const byId = (id) => list.find((r) => rid(r) === id);
  const bulk = createBulk({
    one: 'recording',
    many: 'recordings',
    redraw: () => drawRecs(),
    done: () => loadRecs(),
    actions: [
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        subtitle: 'The recorded sessions are deleted from disk: they cannot be replayed or searched any more.',
        applies: (id) => (!byId(id) ? 'gone' : byId(id).live ? 'its agent runs: this session is being recorded now' : true),
        detail: (id) => (byId(id) ? kb(byId(id).size) : null),
        chunk: 5,
        runMany: (ids) => api('POST', '/api/history/recordings/bulk', { action: 'delete', ids }).then((r) => r.results),
      },
    ],
  });
  bulk.attach(recs, bar);
  const drawRecs = () => {
    bulk.update(list.map((r) => ({ id: rid(r), label: `${r.agentName} · ${when(r.startedAt)}` })), list.map(rid));
    bar.innerHTML = bulk.barHtml();
    recs.innerHTML = list.length
      ? list
          .map(
            (r) => `<div class="nx-x-row nx-x-rec ${bulk.rowClass(rid(r))}" data-bulk-row="${escapeHtml(rid(r))}" data-agent="${escapeHtml(r.agentId)}" data-rec="${escapeHtml(r.id)}" data-at="0" data-name="${escapeHtml(r.agentName)}" title="Replay this session">
                ${bulk.checkHtml(rid(r))}${scope() ? '' : `<b>${escapeHtml(r.agentName)}</b>`}<span>${escapeHtml(when(r.startedAt))}</span><span class="muted">${kb(r.size)}</span>${r.live ? '<span class="nx-x-live" title="Its agent runs: this session is being recorded now">● recording</span>' : ''}<button type="button" class="nx-x-play">&#9654; Replay</button></div>`,
          )
          .join('')
      : '<div class="empty">No recordings yet: every session of an agent is recorded from its start on.</div>';
  };
  const loadRecs = async () => {
    try {
      list = await api('GET', `/api/history/recordings?agent=${enc(scope() ?? '')}`);
      drawRecs();
    } catch (err) {
      recs.innerHTML = `<div class="empty">${escapeHtml(err.message)}</div>`;
    }
  };
  root.querySelector('[name=all]')?.addEventListener('change', (e) => {
    scopeAll = e.target.checked;
    loadRecs();
    if (root.querySelector('[name=q]').value.trim()) root.querySelector('form').requestSubmit();
  });
  root.querySelector('form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const q = root.querySelector('[name=q]').value.trim();
    results.hidden = !q;
    if (!q) return;
    results.innerHTML = '<div class="empty">Searching…</div>';
    try {
      const hits = await api('GET', `/api/history/search?q=${enc(q)}&agent=${enc(scope() ?? '')}`);
      const re = new RegExp(q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'gi');
      results.innerHTML = hits.length
        ? `<div class="muted nx-x-count">${hits.length}${hits.length >= 200 ? '+' : ''} lines</div>` +
          hits
            .map(
              (h) => `<button type="button" class="nx-x-row nx-x-hit" data-agent="${escapeHtml(h.agentId)}" data-rec="${escapeHtml(h.recording)}" data-at="${h.at}" data-name="${escapeHtml(h.agentName)}" title="Replay from here">
                <span class="muted nx-x-when">${scope() ? '' : `${escapeHtml(h.agentName)} · `}${escapeHtml(when(h.startedAt))} +${clock(h.at)}</span>
                <code>${escapeHtml(h.line).replace(re, (m) => `<mark>${m}</mark>`)}</code></button>`,
            )
            .join('')
        : `<div class="empty">Nothing found for "${escapeHtml(q)}".</div>`;
    } catch (err) {
      results.innerHTML = `<div class="empty">${escapeHtml(err.message)}</div>`;
    }
  });
  root.addEventListener('click', (e) => {
    // (a click that changed the bulk selection, or on a row's checkbox, does not replay)
    if (e.defaultPrevented || e.target.closest('.bulk-check, .bulk-bar')) return;
    const row = e.target.closest('[data-rec]');
    if (row) replay(row.dataset.agent, row.dataset.rec, Number(row.dataset.at) || 0, row.dataset.name);
  });
  loadRecs();
}

function openHistoryDialog(agentId = null, { recordingsOnly = false } = {}) {
  const name = agentId ? agentById(agentId)?.name : null;
  const d = dialog(`<div class="nx-x-dhead"><h3>${recordingsOnly ? 'Recorded sessions' : 'Search agent history'}${name ? ` · ${escapeHtml(name)}` : ''}</h3><button type="button" class="btn small" data-close>Close</button></div><div class="nx-x-dbody"></div>`, 'nx-x-wide');
  historyView(d.querySelector('.nx-x-dbody'), { agentId });
  if (recordingsOnly) d.querySelector('.nx-x-search').hidden = true;
  else d.querySelector('[name=q]').focus();
}

// The replay of a recording, from `from` seconds on (what came before is shown at once).
async function replay(agentId, rec, from, name) {
  let data;
  try {
    data = await api('GET', `/api/history/recordings/${enc(agentId)}/${enc(rec)}`);
  } catch (err) {
    return toast(err.message, 'error');
  }
  const events = data.events;
  const end = events.length ? events[events.length - 1][0] : 0;
  const d = dialog(`<div class="nx-x-dhead nx-x-player-head">
      <h3>Replay · ${escapeHtml(name || '')}</h3>
      <span class="muted nx-x-time"></span>
      <span class="spacer"></span>
      <button type="button" class="btn small" data-toggle title="Pause / play (Space)">Pause</button>
      <button type="button" class="btn small" data-speed="1" title="Normal speed (1)">1×</button>
      <button type="button" class="btn small" data-speed="2" title="Twice as fast (2)">2×</button>
      <button type="button" class="btn small" data-speed="8" title="Eight times as fast (8)">8×</button>
      <button type="button" class="btn small" data-end title="Jump to the end (End)">End</button>
      <button type="button" class="btn small" data-close>Close</button>
    </div>
    <input type="range" class="nx-x-seek" min="0" max="${Math.max(1, Math.ceil(end))}" step="0.1" value="${from}" aria-label="Position" />
    <div class="drawer-body nx-x-replay"></div>`, 'nx-x-player');
  const host = d.querySelector('.nx-x-replay');
  const term = new Terminal({ cols: data.cols, rows: data.rows, scrollback: 5000, disableStdin: true, convertEol: false, fontSize: 13, fontFamily: getComputedStyle(document.documentElement).getPropertyValue('--mono') || 'monospace', theme: themeFor('auto') });
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.open(host);
  host.style.background = themeFor('auto').background;
  const stopTheme = onThemeChange(() => {
    term.options.theme = themeFor('auto');
    host.style.background = themeFor('auto').background;
  });
  const doFit = () => {
    try {
      if (host.clientWidth > 0) fit.fit();
    } catch {
      // not laid out yet
    }
  };
  const ro = new ResizeObserver(doFit);
  ro.observe(host);
  let next = 0;
  let clockAt = from;
  let speed = 1;
  let playing = true;
  const seekBar = d.querySelector('.nx-x-seek');
  const timeLabel = d.querySelector('.nx-x-time');
  const seek = (t) => {
    term.reset();
    let burst = '';
    next = 0;
    while (next < events.length && events[next][0] <= t) burst += events[next++][1];
    term.write(burst);
    clockAt = t;
  };
  const show = () => {
    timeLabel.textContent = `${clock(clockAt)} / ${clock(end)}`;
    if (document.activeElement !== seekBar) seekBar.value = String(clockAt);
    d.querySelector('[data-toggle]').textContent = playing ? 'Pause' : 'Play';
  };
  seek(from);
  const timer = setInterval(() => {
    if (!playing) return show();
    clockAt += 0.05 * speed;
    // a long quiet moment is skipped (to a second before the next output)
    if (next < events.length && events[next][0] - clockAt > 2) clockAt = events[next][0] - 1;
    let out = '';
    while (next < events.length && events[next][0] <= clockAt) out += events[next++][1];
    if (out) term.write(out);
    if (next >= events.length) {
      clockAt = end;
      playing = false;
    }
    show();
  }, 50);
  seekBar.addEventListener('input', () => seek(Number(seekBar.value)));
  d.addEventListener('click', (e) => {
    if (e.target.closest('[data-toggle]')) {
      if (!playing && next >= events.length) seek(0);
      playing = !playing;
    } else if (e.target.closest('[data-speed]')) {
      speed = Number(e.target.closest('[data-speed]').dataset.speed);
      playing = true;
      for (const b of d.querySelectorAll('[data-speed]')) b.classList.toggle('primary', Number(b.dataset.speed) === speed);
    } else if (e.target.closest('[data-end]')) {
      seek(end + 1);
      playing = false;
    }
    show();
  });
  d.querySelector('[data-speed="1"]').classList.add('primary');
  d.addEventListener('keydown', (e) => {
    if (e.target === seekBar && e.key !== ' ') return;
    const key = { ' ': '[data-toggle]', 1: '[data-speed="1"]', 2: '[data-speed="2"]', 8: '[data-speed="8"]', End: '[data-end]' }[e.key];
    if (key) {
      e.preventDefault();
      d.querySelector(key).click();
    }
  });
  d.addEventListener('close', () => {
    clearInterval(timer);
    ro.disconnect();
    stopTheme();
    term.dispose();
  });
  requestAnimationFrame(doFit);
}

// ---------- Review changes ----------

async function reviewView(root, agentId) {
  root.innerHTML = '<div class="nx-x-review"><div class="empty">Reading the changes…</div></div>';
  const box = root.firstElementChild;
  let data;
  try {
    data = await api('GET', `/api/agents/${enc(agentId)}/review`);
  } catch (err) {
    box.innerHTML = `<div class="empty">${escapeHtml(err.message)}</div>`;
    return;
  }
  let accepted = 0;
  const total = data.hunks.length;
  const head = () => `${total ? `${total} hunk${total === 1 ? '' : 's'} not staged` : 'No unstaged changes'} · ${accepted} accepted now${data.stagedFiles ? ` · ${data.stagedFiles} file${data.stagedFiles === 1 ? '' : 's'} staged` : ''}`;
  const lines = (body) =>
    body
      .split('\n')
      .map((l) => `<span class="${l.startsWith('+') ? 'add' : l.startsWith('-') ? 'del' : ''}">${escapeHtml(l) || ' '}</span>`)
      .join('\n');
  box.innerHTML = `<div class="nx-x-bar"><span class="muted nx-x-sum">${head()}</span><span class="spacer"></span>
      <span class="muted nx-x-keys">A accept · R reject · ↑↓ move</span>
      <button type="button" class="btn small" data-refresh title="Read the changes again">&#10227; Refresh</button></div>
    <div class="nx-x-hunks">${
      total
        ? data.hunks
            .map(
              (h, i) => `<section class="nx-x-hunk" data-i="${i}" tabindex="0">
            <header><code class="ellipsis" title="${escapeHtml(h.file)}">${escapeHtml(h.file)}</code><code class="muted ellipsis">${escapeHtml(h.header)}</code><span class="spacer"></span>
              <span class="nx-x-state"></span>
              <button type="button" class="btn small primary" data-act="accept" title="Stage this hunk (A)">Accept</button>
              <button type="button" class="btn small danger" data-act="reject" title="Undo this change in the file (R)">Reject</button></header>
            <pre class="nx-x-diff">${lines(h.body.replace(/\n$/, ''))}</pre></section>`,
            )
            .join('')
        : '<div class="empty">Nothing to review: no unstaged changes in this repository.</div>'
    }</div>
    <form class="nx-x-bar nx-x-commit"><input type="text" name="msg" placeholder="Commit message" spellcheck="false" autocomplete="off" />
      <button class="btn small primary" title="Commit what is staged (the accepted hunks)">Commit accepted</button></form>`;
  const sum = box.querySelector('.nx-x-sum');
  const act = async (section, what) => {
    if (!section || section.dataset.done) return;
    const h = data.hunks[Number(section.dataset.i)];
    if (what === 'reject' && !(await confirmBox('Reject', 'Undo this change in the file? It cannot be brought back.', 'Reject', true))) return;
    try {
      await api('POST', `/api/agents/${enc(agentId)}/review/apply`, { patch: h.patch, action: what });
    } catch (err) {
      return toast(err.message, 'error');
    }
    section.dataset.done = what;
    section.querySelector('.nx-x-state').textContent = what === 'accept' ? 'Accepted (staged)' : 'Rejected';
    for (const b of section.querySelectorAll('[data-act]')) b.disabled = true;
    if (what === 'accept') accepted++;
    sum.textContent = head();
    const nextOpen = [...box.querySelectorAll('.nx-x-hunk:not([data-done])')][0];
    nextOpen?.focus();
  };
  box.addEventListener('click', async (e) => {
    if (e.target.closest('[data-refresh]')) return reviewView(root, agentId);
    const b = e.target.closest('[data-act]');
    if (b) act(b.closest('.nx-x-hunk'), b.dataset.act);
  });
  box.addEventListener('keydown', (e) => {
    const section = e.target.closest('.nx-x-hunk');
    if (!section || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === 'a' || e.key === 'A') act(section, 'accept');
    else if (e.key === 'r' || e.key === 'R') act(section, 'reject');
    else if (e.key === 'ArrowDown') section.nextElementSibling?.focus();
    else if (e.key === 'ArrowUp') section.previousElementSibling?.focus();
    else return;
    e.preventDefault();
  });
  box.querySelector('.nx-x-commit').addEventListener('submit', async (e) => {
    e.preventDefault();
    const input = box.querySelector('[name=msg]');
    const message = input.value.trim();
    if (!message) return toast('Write a commit message.');
    const button = e.target.querySelector('button');
    button.disabled = true;
    try {
      await api('POST', `/api/agents/${enc(agentId)}/review/commit`, { message });
      toast('Committed the accepted changes', 'ok');
      reviewView(root, agentId);
    } catch (err) {
      toast(err.message, 'error');
      button.disabled = false;
    }
  });
  box.querySelector('.nx-x-hunk')?.focus({ preventScroll: true });
}

// ---------- Parallel agent, Merge back ----------

async function parallelAgent(id) {
  const agent = agentById(id) ?? (await loadAgents()).find((a) => a.id === id);
  if (!agent) return;
  const branch = await ask('Parallel agent', `A new branch and git worktree of ${agent.name}'s repository: a new agent works there, beside ${agent.name}. The branch:`, 'agent/task-1', { okLabel: 'Create' });
  if (!branch) return;
  toast(`Making the worktree of ${branch}…`);
  try {
    const made = await api('POST', `/api/agents/${enc(id)}/parallel`, { branch });
    toast(`New agent on branch ${branch} in ${made.folder}`, 'ok');
    await loadAgents();
    setTimeout(() => openAgent(made.id, 'cli'), 300);
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function mergeBack(id) {
  const agent = agentById(id) ?? (await loadAgents()).find((a) => a.id === id);
  if (!agent?.worktreeOf) return toast('This agent is not a parallel agent (no worktree).');
  const parent = agentById(agent.worktreeOf);
  if (!(await confirmBox('Merge and remove', `Merge ${agent.branch} into ${parent?.name ?? 'its parent'}'s branch, then remove the worktree and this agent?`, 'Merge'))) return;
  toast(`Merging ${agent.branch}…`);
  try {
    const r = await api('POST', `/api/agents/${enc(id)}/merge-back`);
    toast(`Merged ${r.branch} into ${r.parentName}`, 'ok');
    await loadAgents();
    setTimeout(() => openAgent(r.parentId, 'cli'), 300);
  } catch (err) {
    toast(err.message, 'error');
  }
}

// ---------- Plugins ----------

async function runPlugin(action, agentId) {
  try {
    const r = await api('POST', `/api/plugins/${action.index}/run`, agentId ? { agentId } : {});
    if (r.terminal) {
      const d = dialog(`<div class="nx-x-dhead"><h3>${escapeHtml(r.label)}</h3><span class="spacer"></span><button type="button" class="btn small" data-close>Close</button></div><div class="drawer-body nx-x-term nx-x-plugterm"></div>`, 'nx-x-player');
      const t = mountTerminal(d.querySelector('.nx-x-plugterm'), r.terminal, { endpoint: '/ws/shell', what: 'terminal' });
      d.addEventListener('close', () => t.dispose());
      requestAnimationFrame(() => t.focus());
    } else toast(r.message, r.ok ? 'ok' : 'error');
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function openPlugins(agentId = openAgentId()) {
  let data;
  try {
    data = await api('GET', '/api/plugins');
  } catch (err) {
    return toast(err.message, 'error');
  }
  const agent = agentId ? agentById(agentId) : null;
  const d = dialog(`<div class="nx-x-dhead"><h3>Plugins</h3><span class="spacer"></span><button type="button" class="btn small" data-close>Close</button></div>
    <p class="nx-x-text muted">A plugin is a folder with a <code>plugin.json</code> in <code class="nx-x-dir">${escapeHtml(data.dir)}</code> on the server: its actions show here and in the command palette; its events run on the agents' events.
      <button type="button" class="btn small" data-copy>Copy the path</button></p>
    <div class="nx-x-plugins"></div>
    <div class="dialog-actions"><button type="button" class="btn small" data-example>Add an example</button></div>`, 'nx-x-wide');
  const fill = (actions) => {
    d.querySelector('.nx-x-plugins').innerHTML = actions.length
      ? actions
          .map((a) => {
            const needsAgent = a.scope === 'agent' && !agent;
            return `<div class="nx-x-row nx-x-plugin"><b>${escapeHtml(a.plugin)}</b><span>${escapeHtml(a.label)}</span>
              <code class="muted ellipsis" title="${escapeHtml(a.command)}">${escapeHtml(a.command)}</code>
              <span class="muted">${a.scope === 'agent' ? (agent ? `for ${escapeHtml(agent.name)}` : 'for an agent') : 'global'}${a.terminal ? ' · terminal' : ''}</span>
              <button type="button" class="btn small" data-run="${a.index}" ${needsAgent ? 'disabled title="Open an agent first"' : ''}>Run</button></div>`;
          })
          .join('')
      : '<div class="empty">No plugins yet. Make a folder with a plugin.json in the plugins folder (Add an example adds one).</div>';
  };
  fill(data.actions);
  d.addEventListener('click', async (e) => {
    const run = e.target.closest('[data-run]');
    if (run) {
      const action = data.actions.find((a) => a.index === Number(run.dataset.run));
      if (action) runPlugin(action, action.scope === 'agent' ? agentId : null);
    } else if (e.target.closest('[data-copy]')) {
      navigator.clipboard?.writeText(data.dir).then(() => toast('Copied', 'ok'), () => toast(data.dir));
    } else if (e.target.closest('[data-example]')) {
      try {
        data = await api('POST', '/api/plugins/example');
        fill(data.actions);
        toast('Example plugin added: see the command palette', 'ok');
      } catch (err) {
        toast(err.message, 'error');
      }
    }
  });
}

// ---------- the ⋯ menu of the agent window ----------

let menuEl = null;
function closeMenu() {
  menuEl?.remove();
  menuEl = null;
}
document.addEventListener('mousedown', (e) => {
  if (menuEl && !menuEl.contains(e.target)) closeMenu();
});
document.addEventListener('keydown', (e) => e.key === 'Escape' && closeMenu());

async function windowMenu(right, top) {
  closeMenu();
  const id = openAgentId();
  if (!id) return;
  await loadAgents();
  const agent = agentById(id);
  if (!agent) return;
  const items = [
    { act: 'shell', label: 'New terminal', hint: 'shell tab' },
    { act: 'history', label: 'Search history', hint: 'and recordings' },
    { act: 'review', label: 'Review changes', hint: 'hunk by hunk' },
    { act: 'parallel', label: 'Parallel agent…', hint: 'git worktree' },
    { act: 'merge', label: `Merge back${agent.branch ? ` ${agent.branch}` : ''}`, disabled: !agent.worktreeOf, title: agent.worktreeOf ? '' : 'Only for a parallel agent (made with Parallel agent)' },
    { act: 'plugins', label: 'Plugins…' },
    { act: 'palette', label: 'Command palette', hint: 'Ctrl+K' },
  ];
  menuEl = document.createElement('div');
  menuEl.className = 'ctx-menu nx-x-menu';
  menuEl.setAttribute('role', 'menu');
  menuEl.innerHTML = items
    .map((it) => `<button type="button" role="menuitem" class="ctx-item" data-act="${it.act}" ${it.disabled ? 'disabled' : ''} ${it.title ? `title="${escapeHtml(it.title)}"` : ''}><span>${escapeHtml(it.label)}</span>${it.hint ? `<small>${escapeHtml(it.hint)}</small>` : ''}</button>`)
    .join('');
  document.body.append(menuEl);
  const w = menuEl.offsetWidth;
  menuEl.style.left = `${Math.max(8, Math.min(right - w, innerWidth - w - 8))}px`;
  menuEl.style.top = `${Math.min(top, innerHeight - menuEl.offsetHeight - 8)}px`;
  menuEl.addEventListener('click', (e) => {
    const act = e.target.closest('[data-act]')?.dataset.act;
    if (!act) return;
    closeMenu();
    if (act === 'shell') newShellOf(id);
    else if (act === 'history') showTab('x-history');
    else if (act === 'review') showTab('x-review');
    else if (act === 'parallel') parallelAgent(id);
    else if (act === 'merge') mergeBack(id);
    else if (act === 'plugins') openPlugins(id);
    else if (act === 'palette') openPalette();
  });
  menuEl.querySelector('.ctx-item:not(:disabled)')?.focus();
}

// ---------- the command palette ----------

async function paletteCommands() {
  const [agents, plugins] = await Promise.all([loadAgents(), api('GET', '/api/plugins').catch(() => ({ actions: [] }))]);
  const out = [];
  for (const b of document.querySelectorAll('#views .view-tab[data-view]')) {
    if (b.hidden || b.offsetParent === null && getComputedStyle(b).display === 'none') continue;
    out.push({ label: `Go to ${b.dataset.title || b.textContent.trim()}`, run: () => b.click() });
  }
  out.push({ label: 'Add an agent', run: () => (document.querySelector('.view-tab[data-view="agents"]')?.click(), $('btn-add')?.click()) });
  if ($('btn-theme')) out.push({ label: 'Theme: Light / Dark / System', run: () => $('btn-theme').click() });
  out.push({ label: 'Search agent history', run: () => openHistoryDialog(null) });
  out.push({ label: 'Recorded sessions', run: () => openHistoryDialog(null, { recordingsOnly: true }) });
  out.push({ label: 'Plugins…', run: () => openPlugins(null) });
  for (const a of plugins.actions.filter((x) => x.scope !== 'agent')) out.push({ label: `${a.plugin}: ${a.label}`, run: () => runPlugin(a, null) });
  const live = (a) => a.status?.state === 'running' || a.status?.state === 'stopping';
  for (const a of agents) {
    const n = a.name;
    out.push({ label: `Open ${n}`, run: () => openAgent(a.id, 'cli') });
    out.push({
      label: `${live(a) ? 'Stop' : 'Start'} ${n}`,
      run: async () => {
        if (!live(a) && a.type === 'none') return openAgent(a.id, 'cli'); // its start bar asks which CLI
        try {
          await api('POST', `/api/agents/${enc(a.id)}/${live(a) ? 'stop' : 'start'}`);
          toast(`${live(a) ? 'Stopping' : 'Started'} ${n}`, 'ok');
        } catch (err) {
          toast(err.message, 'error');
        }
      },
    });
    out.push({ label: `Todos of ${n}`, run: () => openAgent(a.id, 'todo') });
    out.push({ label: `Notes of ${n}`, run: () => openAgent(a.id, 'notes') });
    out.push({ label: `Git of ${n}`, run: () => openAgent(a.id, 'git') });
    out.push({ label: `Terminal in ${n}`, run: () => newShellOf(a.id) });
    out.push({ label: `History of ${n}`, run: () => openAgent(a.id, 'x-history') });
    out.push({ label: `Review changes of ${n}`, run: () => openAgent(a.id, 'x-review') });
    for (const p of plugins.actions.filter((x) => x.scope === 'agent')) out.push({ label: `${p.plugin}: ${p.label} (${n})`, run: () => runPlugin(p, a.id) });
    out.push({ label: `Parallel agent of ${n} (git worktree)`, run: () => parallelAgent(a.id) });
    if (a.worktreeOf) out.push({ label: `Merge back ${n}`, run: () => mergeBack(a.id) });
  }
  return out;
}

// as the desktop palette: a substring first (earlier is better), else the letters in order
function score(label, q) {
  if (!q) return 0;
  const l = label.toLowerCase();
  const i = l.indexOf(q);
  if (i >= 0) return i;
  let at = 0;
  for (const c of q) {
    at = l.indexOf(c, at) + 1;
    if (!at) return null;
  }
  return 1000 + l.length;
}

let paletteOpen = false;
async function openPalette() {
  if (paletteOpen) return;
  paletteOpen = true;
  let commands = [];
  const d = dialog(`<input type="search" class="nx-x-pq" placeholder="Type a command, a menu or an agent…" spellcheck="false" autocomplete="off" aria-label="Command" />
    <div class="nx-x-plist" role="listbox"></div>
    <div class="muted nx-x-phint">Enter runs · Esc closes · ↑↓ choose</div>`, 'nx-x-palette');
  d.addEventListener('close', () => (paletteOpen = false));
  const input = d.querySelector('.nx-x-pq');
  const list = d.querySelector('.nx-x-plist');
  let shown = [];
  let sel = 0;
  const draw = () => {
    list.innerHTML = shown.length
      ? shown.map((c, i) => `<button type="button" role="option" class="nx-x-pitem ${i === sel ? 'active' : ''}" data-i="${i}" aria-selected="${i === sel}">${escapeHtml(c.label)}</button>`).join('')
      : '<div class="empty">No command matches.</div>';
    list.querySelector('.active')?.scrollIntoView({ block: 'nearest' });
  };
  const filter = () => {
    const q = input.value.trim().toLowerCase();
    shown = commands
      .map((c, i) => ({ c, s: score(c.label, q), i }))
      .filter((x) => x.s !== null)
      .sort((a, b) => a.s - b.s || a.i - b.i)
      .slice(0, 60)
      .map((x) => x.c);
    sel = 0;
    draw();
  };
  const run = (c) => {
    d.close();
    if (c) setTimeout(() => c.run(), 0);
  };
  input.addEventListener('input', filter);
  input.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      sel = Math.max(0, Math.min(shown.length - 1, sel + (e.key === 'ArrowDown' ? 1 : -1)));
      draw();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      run(shown[sel]);
    }
  });
  list.addEventListener('click', (e) => {
    const b = e.target.closest('[data-i]');
    if (b) run(shown[Number(b.dataset.i)]);
  });
  input.focus();
  list.innerHTML = '<div class="empty">Loading…</div>';
  commands = await paletteCommands();
  filter();
}

document.addEventListener(
  'keydown',
  (e) => {
    const k = e.key.toLowerCase();
    const shiftP = e.ctrlKey && e.shiftKey && k === 'p';
    // Ctrl+K: not inside a terminal or an editor, where it has a meaning of its own (kill the line)
    const ctrlK = e.ctrlKey && !e.shiftKey && !e.altKey && k === 'k' && !e.target.closest?.('.xterm, .cm-editor, textarea, [contenteditable]');
    if (!shiftP && !ctrlK) return;
    if (document.querySelector('dialog[open]:not(.nx-x-palette)')) return;
    e.preventDefault();
    e.stopPropagation();
    openPalette();
  },
  true,
);

// ---------- start ----------

if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', installWindow);
else installWindow();
loadAgents();

export { openPalette, openPlugins, openHistoryDialog };
