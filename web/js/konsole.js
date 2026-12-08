import './folder-picker.js';
import { api } from './api.js';
import { contextMenu, copyText } from './sql-api.js';
import { mountTerminal } from './terminal.js';
import { THEMES } from './themes.js';
import { escapeHtml as esc, isLive, moodOf, toast } from './ui.js';

// The Konsole menu: terminals without an agent. The list on the left holds the CLIs found on this machine and the
// saved profiles; each tab runs one of them in a folder. One or two panes (split) show tabs. See server/konsole.js.

const $ = (id) => document.getElementById(id);
const GROUPS = { shell: 'Shells', agent: 'Agent CLIs', tool: 'Tools' };
const GROUP_COLORS = { shell: '#4ade80', agent: '#a78bfa', tool: '#22d3ee', custom: '#fbbf24' };
const STORE_KEY = 'neximus.konsole';

let getMeta = () => ({});
let data = null; // the server's view: clis, tabs, profiles, ...
let visible = false;
let query = '';
let layout = loadLayout(); // { panes: [tab id | null, tab id | null], split, focus }
const mounted = [null, null]; // per pane: { id, term, theme }
const pending = new Set();
let closeArmed = null; // { id, timer }
let profileArmed = null;
let dialogState = null; // { mode: 'new' | 'edit' | 'profile', id, pane }

function loadLayout() {
  try {
    const saved = JSON.parse(localStorage.getItem(STORE_KEY));
    if (saved && Array.isArray(saved.panes)) return { panes: [saved.panes[0] ?? null, saved.panes[1] ?? null], split: Boolean(saved.split), focus: saved.focus === 1 ? 1 : 0 };
  } catch {
    // nothing saved
  }
  return { panes: [null, null], split: false, focus: 0 };
}

function saveLayout() {
  try {
    localStorage.setItem(STORE_KEY, JSON.stringify(layout));
  } catch {
    // private window
  }
}

const tabsList = () => data?.tabs ?? [];
const findTab = (id) => tabsList().find((t) => t.id === id) ?? null;
const cliOf = (key) => data?.clis.find((c) => c.key === key) ?? null;
const colorOf = (item) => (item.cli === 'custom' ? GROUP_COLORS.custom : GROUP_COLORS[cliOf(item.cli)?.group] ?? '#94a3b8');
const labelOf = (item) => item.name || (item.cli === 'custom' ? item.command.split(/\s+/)[0] : (cliOf(item.cli)?.label ?? item.cli));
const paneCount = () => (layout.split ? 2 : 1);
const activeId = () => layout.panes[layout.focus];
const themeOf = (tab) => tab?.theme || getMeta().settings?.terminalTheme || 'auto';

function statusInfo(status) {
  switch (status?.state) {
    case 'running':
      return status.activity === 'working' ? { label: 'busy', color: '#4ade80' } : { label: 'running', color: '#93c5fd' };
    case 'stopping':
      return { label: 'stopping...', color: '#fb923c' };
    case 'exited':
      return status.exitCode === 0 ? { label: 'exited', color: '#9ca3af' } : { label: `exited (${status.exitCode})`, color: '#f87171' };
    default:
      return { label: 'not running', color: '#9ca3af' };
  }
}

// ---------- the menu's lifecycle (app.js) ----------

export const konsoleMenu = {
  init({ meta }) {
    getMeta = meta;
  },
  setState(view) {
    data = view;
    render();
  },
  show() {
    visible = true;
    if (!data) api('GET', '/api/konsole').then(konsoleMenu.setState, (err) => toast(err.message, 'error'));
    render();
    requestAnimationFrame(() => {
      for (const m of mounted) m?.term.fit();
      mounted[layout.focus]?.term.focus();
    });
  },
  hide() {
    visible = false;
    $('view-konsole').classList.remove('side-open');
  },
  // the global terminal theme changed in Settings: tabs without a theme of their own follow it
  setTheme() {
    render();
  },
  focusSearch() {
    $('view-konsole').classList.add('side-open');
    $('ko-search').focus();
    $('ko-search').select();
  },
};

// ---------- rendering ----------

function fixLayout() {
  const ids = new Set(tabsList().map((t) => t.id));
  layout.panes = layout.panes.map((id) => (id && ids.has(id) ? id : null));
  if (layout.panes[0] && layout.panes[0] === layout.panes[1]) layout.panes[1] = null;
  if (!layout.split) layout.focus = 0;
  // an empty pane gets the first tab that no pane shows
  for (let i = 0; i < paneCount(); i++) {
    if (!layout.panes[i]) layout.panes[i] = tabsList().find((t) => !layout.panes.includes(t.id))?.id ?? null;
  }
  saveLayout();
}

function render() {
  if (!data) return;
  fixLayout();
  const live = tabsList().filter((t) => isLive(t.status)).length;
  $('konsole-live-count').textContent = live ? String(live) : '';
  renderSide();
  renderTabs();
  renderPanes();
}

function matches(...texts) {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  const hay = texts.join(' ').toLowerCase();
  return terms.every((t) => hay.includes(t));
}

function renderSide() {
  const profiles = data.profiles.filter((p) => matches(p.name, p.display, p.cwd));
  const parts = [];
  parts.push(`<div class="ko-group"><h3>Favorites <span class="muted">${data.profiles.length || ''}</span><button type="button" class="btn tiny" data-new-profile title="Save a new favorite profile">+</button></h3>`);
  if (!data.profiles.length) parts.push('<p class="ko-none">No favorites yet. Save a tab or a CLI as a profile to open it in one click.</p>');
  else if (!profiles.length) parts.push('<p class="ko-none">No favorite matches.</p>');
  for (const p of profiles) {
    const armed = profileArmed?.id === p.id;
    parts.push(`
      <div class="ko-item ko-profile" data-profile="${p.id}" style="--c:${colorOf(p)}" title="${esc(`${p.display}\nin ${p.cwd}`)}">
        <span class="type-dot"></span>
        <span class="ko-item-text"><b class="ellipsis">${esc(p.name)}</b><code class="ellipsis">${esc(p.display)} <span class="muted">· ${esc(p.cwd)}</span></code></span>
        <button type="button" class="btn tiny" data-edit-profile title="Edit profile">&#9998;</button>
        <button type="button" class="btn tiny danger ${armed ? 'confirm' : ''}" data-delete-profile title="Delete profile">${armed ? '?' : '&#10005;'}</button>
      </div>`);
  }
  parts.push('</div>');

  for (const [group, title] of Object.entries(GROUPS)) {
    const clis = data.clis.filter((c) => c.group === group && matches(c.label, c.command, c.path, data.kinds[c.kind] ?? ''));
    if (!clis.length) continue;
    parts.push(`<div class="ko-group"><h3>${title} <span class="muted">${clis.length}</span></h3>`);
    let kind = null;
    for (const c of clis) {
      if (group === 'tool' && c.kind !== kind) {
        kind = c.kind;
        parts.push(`<h4>${esc(data.kinds[kind] ?? kind)}</h4>`);
      }
      const host = group === 'shell' && c.key === data.hostShell;
      parts.push(`
        <div class="ko-item" data-cli="${esc(c.key)}" style="--c:${GROUP_COLORS[group]}" title="${esc(`${c.path}\nClick: new tab in your home folder. ⋯: choose folder and arguments.`)}">
          <span class="type-dot"></span>
          <span class="ko-item-text"><b class="ellipsis">${esc(c.label)}${host ? ' <small class="pill">default</small>' : ''}</b><code class="ellipsis">${esc([c.command, c.args].filter(Boolean).join(' '))}</code></span>
          <button type="button" class="btn tiny" data-more title="Open with folder, arguments...">&#8943;</button>
        </div>`);
    }
    parts.push('</div>');
  }
  if (matches('custom command')) {
    parts.push(`<div class="ko-group"><h3>Other</h3>
      <div class="ko-item" data-custom style="--c:${GROUP_COLORS.custom}" title="Run any command line"><span class="type-dot"></span><span class="ko-item-text"><b>Custom command...</b><code>any command line</code></span></div></div>`);
  }
  if (data.checking && !data.clis.length) parts.push('<p class="ko-none">Looking for CLIs on this machine...</p>');
  $('ko-list').innerHTML = parts.join('');
  $('ko-count').textContent = data.clis.length ? String(data.clis.length) : '';
  $('ko-refresh').disabled = data.checking;
}

function renderTabs() {
  const shown = new Set(layout.panes.slice(0, paneCount()));
  $('ko-tabs').innerHTML = tabsList()
    .map((t, i) => {
      const live = isLive(t.status);
      const armed = closeArmed?.id === t.id;
      const info = statusInfo(t.status);
      return `
      <div class="ssh-tab ko-tab ${t.id === activeId() ? 'active' : ''} ${shown.has(t.id) ? 'shown' : ''} ${live ? 'live' : ''}" data-tab="${t.id}" draggable="true" style="--c:${colorOf(t)}" title="${esc(`${labelOf(t)} - ${info.label}\n${t.display}\nin ${t.cwd}${i < 9 ? `\nAlt+${i + 1}` : ''}`)}">
        <span class="type-dot" data-mood="${moodOf(t.status ?? {})}"></span><span class="ellipsis">${esc(labelOf(t))}</span>
        <button type="button" class="tab-close ${armed ? 'armed' : ''}" data-close-tab title="${live ? 'Close tab (ends the program)' : 'Close tab'}">${armed ? '?' : '&#10005;'}</button>
      </div>`;
    })
    .join('');
  $('ko-tabs').querySelector('.ko-tab.active')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  $('ko-split').classList.toggle('on', layout.split);
  $('ko-split').setAttribute('aria-pressed', String(layout.split));
}

function renderPanes() {
  const has = tabsList().length > 0;
  $('ko-empty').hidden = has;
  $('ko-panes').hidden = !has;
  $('ko-panes').classList.toggle('split', layout.split);
  if (!has) renderEmpty();
  for (let i = 0; i < 2; i++) {
    const el = $(`ko-pane-${i}`);
    const on = i < paneCount();
    el.hidden = !on;
    el.classList.toggle('focused', layout.split && i === layout.focus);
    const tab = on ? findTab(layout.panes[i]) : null;
    if (!tab) {
      unmount(i);
      el.querySelector('.ko-pane-empty').hidden = !on || !has;
      el.querySelector('.drawer-head').hidden = true;
      el.querySelector('.ko-ended').hidden = true;
      continue;
    }
    el.querySelector('.ko-pane-empty').hidden = true;
    el.querySelector('.drawer-head').hidden = false;
    fillPaneHead(el, tab);
    // xterm measures its cells when it opens, so mount only while the menu is on screen
    if (visible && mounted[i]?.id !== tab.id) {
      unmount(i);
      const theme = themeOf(tab);
      mounted[i] = { id: tab.id, theme, term: mountTerminal(el.querySelector('.drawer-body'), tab.id, { theme, endpoint: '/ws/konsole', what: 'tab' }) };
      requestAnimationFrame(() => {
        mounted[i]?.term.fit();
        if (i === layout.focus) mounted[i]?.term.focus();
      });
    } else if (mounted[i] && mounted[i].theme !== themeOf(tab)) {
      mounted[i].theme = themeOf(tab);
      mounted[i].term.setTheme(mounted[i].theme);
    }
  }
}

function fillPaneHead(el, tab) {
  const live = isLive(tab.status);
  const info = statusInfo(tab.status);
  const busy = pending.has(tab.id) || tab.status?.state === 'stopping';
  el.querySelector('.type-dot').style.setProperty('--c', colorOf(tab));
  el.querySelector('.ko-title').textContent = labelOf(tab);
  const status = el.querySelector('.status-text');
  status.textContent = info.label;
  status.style.color = info.color;
  status.dataset.mood = moodOf(tab.status ?? {});
  const cmd = el.querySelector('.ko-cmd');
  cmd.textContent = `${tab.display}  ·  ${tab.cwd}`;
  cmd.title = `${tab.display}\nin ${tab.cwd}`;
  const theme = el.querySelector('.ko-theme');
  const themeOptions = `<option value="">Theme: default</option>${Object.entries(THEMES)
    .map(([key, t]) => `<option value="${key}">${esc(t.label)}</option>`)
    .join('')}`;
  if (theme.dataset.filled !== '1') {
    theme.innerHTML = themeOptions;
    theme.dataset.filled = '1';
  }
  theme.value = tab.theme || '';
  const toggle = el.querySelector('[data-act=toggle]');
  toggle.textContent = live ? 'Stop' : 'Start';
  toggle.disabled = busy;
  el.querySelector('[data-act=restart]').disabled = busy;
  const ended = el.querySelector('.ko-ended');
  ended.hidden = live;
  if (!live) {
    ended.querySelector('span').textContent =
      tab.status?.state === 'exited' ? `The program ended${tab.status.exitCode ? ` with code ${tab.status.exitCode}` : ''}.` : 'Not running (Neximus restarted, or it was stopped).';
  }
}

function renderEmpty() {
  const host = cliOf(data.hostShell);
  const picks = [host, ...['claude', 'codex', 'gemini', 'python3', 'node', 'htop', 'btop'].map(cliOf)].filter(Boolean).slice(0, 6);
  $('ko-empty-picks').innerHTML = [
    ...data.profiles.slice(0, 6).map((p) => `<button type="button" class="btn small" data-profile="${p.id}" style="--c:${colorOf(p)}"><span class="type-dot"></span>${esc(p.name)}</button>`),
    ...picks.map((c) => `<button type="button" class="btn small" data-cli="${esc(c.key)}" style="--c:${GROUP_COLORS[c.group]}"><span class="type-dot"></span>${esc(c.label)}</button>`),
  ].join('');
}

function unmount(i) {
  mounted[i]?.term.dispose();
  mounted[i] = null;
  $(`ko-pane-${i}`).classList.remove('max');
}

// ---------- actions ----------

function focusPane(i) {
  if (i >= paneCount()) return;
  layout.focus = i;
  saveLayout();
  render();
  mounted[i]?.term.focus();
}

function showTab(id) {
  const at = layout.panes.slice(0, paneCount()).indexOf(id);
  if (at !== -1) layout.focus = at;
  else layout.panes[layout.focus] = id;
  saveLayout();
  render();
  mounted[layout.focus]?.term.focus();
}

async function reload() {
  data = await api('GET', '/api/konsole');
}

async function openTab(launch, { pane = layout.focus } = {}) {
  try {
    const tab = await api('POST', '/api/konsole/tabs', launch);
    await reload();
    if (pane < paneCount()) layout.focus = pane;
    showTab(tab.id);
    $('view-konsole').classList.remove('side-open');
    return tab;
  } catch (err) {
    toast(err.message, 'error');
    return null;
  }
}

const quickOpen = (cli) => openTab({ cli, cwd: '~' });

function openProfile(id) {
  const p = data.profiles.find((x) => x.id === id);
  if (p) openTab({ cli: p.cli, command: p.command, args: p.args, cwd: p.cwd, keepShell: p.keepShell, theme: p.theme, name: p.name });
}

async function tabAction(id, action) {
  pending.add(id);
  render();
  try {
    await api('POST', `/api/konsole/tabs/${encodeURIComponent(id)}/${action}`);
  } catch (err) {
    toast(err.message, 'error');
  } finally {
    pending.delete(id);
    render();
    const i = layout.panes.indexOf(id);
    if (i !== -1) mounted[i]?.term.focus();
  }
}

const restartTab = (id) => tabAction(id, 'start');
const toggleTab = (id) => tabAction(id, isLive(findTab(id)?.status) ? 'stop' : 'start');

async function closeTab(id, { force = false } = {}) {
  const tab = findTab(id);
  if (!tab) return;
  if (isLive(tab.status) && !force && closeArmed?.id !== id) {
    clearTimeout(closeArmed?.timer);
    closeArmed = { id, timer: setTimeout(() => ((closeArmed = null), renderTabs()), 2500) };
    renderTabs();
    toast(`"${labelOf(tab)}" is still running: close again to end it.`);
    return;
  }
  clearTimeout(closeArmed?.timer);
  closeArmed = null;
  const index = tabsList().indexOf(tab);
  try {
    await api('DELETE', `/api/konsole/tabs/${encodeURIComponent(id)}`);
    await reload();
    // the pane that showed it moves on to the neighbouring tab
    const pane = layout.panes.indexOf(id);
    if (pane !== -1) {
      const free = tabsList().filter((t) => !layout.panes.includes(t.id));
      layout.panes[pane] = (free.find((t, i) => i >= index - 1) ?? free.at(-1))?.id ?? null;
    }
    render();
    mounted[layout.focus]?.term.focus();
  } catch (err) {
    toast(err.message, 'error');
  }
}

function cycle(step) {
  const list = tabsList();
  if (!list.length) return;
  const i = list.findIndex((t) => t.id === activeId());
  showTab(list[(i + step + list.length) % list.length].id);
}

function toggleSplit() {
  layout.split = !layout.split;
  if (layout.split) {
    layout.focus = 1;
    if (!layout.panes[1] || layout.panes[1] === layout.panes[0]) layout.panes[1] = tabsList().find((t) => t.id !== layout.panes[0])?.id ?? null;
  } else {
    layout.panes[0] = activeId() ?? layout.panes[0];
    layout.panes[1] = null;
    layout.focus = 0;
    unmount(1);
  }
  saveLayout();
  render();
  requestAnimationFrame(() => {
    for (const m of mounted) m?.term.fit();
    if (layout.split && !layout.panes[1]) openDialog({ mode: 'new', pane: 1 });
    else mounted[layout.focus]?.term.focus();
  });
}

async function copyOutput(id) {
  const m = mounted.find((x) => x?.id === id);
  if (!m) return;
  const text = m.term.text(100000);
  if (await copyText(text)) toast(`Copied ${text.split('\n').length} lines.`, 'ok');
  else toast('The browser did not allow copying.', 'error');
}

async function saveAsProfile(id) {
  const tab = findTab(id);
  if (!tab) return;
  try {
    await api('POST', '/api/konsole/profiles', { ...tab, name: labelOf(tab) });
    toast(`Saved "${labelOf(tab)}" to Favorites.`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function setTabTheme(id, theme) {
  try {
    await api('PUT', `/api/konsole/tabs/${encodeURIComponent(id)}`, { theme });
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function renameTab(id, name) {
  try {
    await api('PUT', `/api/konsole/tabs/${encodeURIComponent(id)}`, { name });
  } catch (err) {
    toast(err.message, 'error');
  }
}

function startRename(id) {
  const el = $('ko-tabs').querySelector(`[data-tab="${id}"] .ellipsis`);
  const tab = findTab(id);
  if (!el || !tab) return;
  const input = document.createElement('input');
  input.className = 'ko-rename';
  input.value = labelOf(tab);
  input.maxLength = 60;
  el.replaceWith(input);
  input.focus();
  input.select();
  let done = false;
  const finish = (save) => {
    if (done) return;
    done = true;
    if (save && input.value.trim() !== labelOf(tab)) renameTab(id, input.value.trim());
    else renderTabs();
  };
  input.addEventListener('keydown', (e) => {
    e.stopPropagation();
    if (e.key === 'Enter') finish(true);
    if (e.key === 'Escape') finish(false);
  });
  input.addEventListener('blur', () => finish(true));
}

function popout(id) {
  window.open(`/terminal.html?kind=konsole&id=${encodeURIComponent(id)}`, `neximus-konsole-${id}`, 'popup,width=1100,height=700');
}

function tabMenu(id, x, y) {
  const tab = findTab(id);
  if (!tab) return;
  const live = isLive(tab.status);
  contextMenu(x, y, [
    { label: 'Restart', run: () => restartTab(id) },
    { label: live ? 'Stop' : 'Start', run: () => toggleTab(id) },
    '-',
    { label: 'Rename', run: () => startRename(id) },
    { label: 'Edit (folder, arguments, theme)...', run: () => openDialog({ mode: 'edit', id }) },
    { label: 'Duplicate', run: () => openTab({ ...tab, name: tab.name }) },
    { label: 'Save as favorite', run: () => saveAsProfile(id) },
    '-',
    { label: 'Copy output', disabled: !mounted.some((m) => m?.id === id), run: () => copyOutput(id) },
    { label: 'Pop out', run: () => popout(id) },
    ...(layout.split ? [{ label: `Show in the ${layout.panes[0] === id ? 'right' : 'left'} pane`, run: () => moveToPane(id, layout.panes[0] === id ? 1 : 0) }] : []),
    '-',
    { label: 'Close tab', hint: 'Ctrl+Shift+W', danger: true, run: () => closeTab(id, { force: true }) },
  ]);
}

function moveToPane(id, pane) {
  const other = layout.panes.indexOf(id);
  if (other !== -1) layout.panes[other] = layout.panes[pane];
  layout.panes[pane] = id;
  layout.focus = pane;
  saveLayout();
  render();
}

// ---------- the dialog: a new tab, a tab's settings, or a favorite profile ----------

const form = () => $('ko-form');
const fld = (name) => form().elements[name];

function fillCliSelect(value) {
  const groups = Object.entries(GROUPS).map(([group, title]) => {
    const options = data.clis
      .filter((c) => c.group === group)
      .map((c) => `<option value="${esc(c.key)}">${esc(c.label)} - ${esc(c.command)}</option>`)
      .join('');
    return options ? `<optgroup label="${title}">${options}</optgroup>` : '';
  });
  // a profile may name a CLI that is no longer installed: keep it choosable
  const missing = value && value !== 'custom' && !cliOf(value) ? `<option value="${esc(value)}">${esc(value)} (not found)</option>` : '';
  fld('cli').innerHTML = `${missing}${groups.join('')}<optgroup label="Other"><option value="custom">Custom command...</option></optgroup>`;
  fld('cli').value = value || data.hostShell || data.clis[0]?.key || 'custom';
}

function openDialog({ mode, id = null, pane = layout.focus, preset = {} }) {
  if (!data) return;
  const source = mode === 'edit' ? findTab(id) : mode === 'profile' && id ? data.profiles.find((p) => p.id === id) : preset;
  dialogState = { mode, id, pane };
  const title = { new: 'New Konsole tab', edit: 'Tab settings', profile: id ? 'Edit favorite' : 'New favorite' }[mode];
  $('ko-dialog-title').textContent = title;
  fillCliSelect(source?.cli);
  fld('command').value = source?.command ?? '';
  fld('args').value = source?.args ?? '';
  fld('cwd').value = source?.cwd ?? '~';
  fld('name').value = source?.name ?? '';
  fld('keepShell').checked = Boolean(source?.keepShell);
  fld('theme').innerHTML = `<option value="">Default (Settings)</option>${Object.entries(THEMES)
    .map(([key, t]) => `<option value="${key}">${esc(t.label)}</option>`)
    .join('')}`;
  fld('theme').value = source?.theme ?? '';
  fld('saveProfile').checked = false;
  $('ko-folders').innerHTML = ['~', data.home, ...data.folders].map((f) => `<option value="${esc(f)}"></option>`).join('');
  $('ko-save-profile-row').hidden = mode !== 'new';
  $('ko-restart').hidden = mode !== 'edit';
  $('ko-submit').textContent = mode === 'new' ? 'Open' : 'Save';
  $('ko-form-error').textContent = '';
  syncDialog();
  $('ko-dialog').showModal();
  (mode === 'new' && !preset.cli ? fld('cli') : fld('args')).focus();
}

function syncDialog() {
  const cli = fld('cli').value;
  const custom = cli === 'custom';
  $('ko-command-row').hidden = !custom;
  fld('command').required = custom;
  const c = cliOf(cli);
  $('ko-cli-path').textContent = custom ? 'Runs in your default shell; pipes and && work.' : c ? c.path : '';
  fld('args').placeholder = c?.args ? `default: ${c.args}` : custom ? 'more arguments (optional)' : 'e.g. --help';
  $('ko-keep-row').hidden = c?.group === 'shell' && !fld('args').value;
}

function launchFromForm() {
  return {
    cli: fld('cli').value,
    command: fld('command').value,
    args: fld('args').value,
    cwd: fld('cwd').value.trim() || '~',
    name: fld('name').value,
    keepShell: fld('keepShell').checked,
    theme: fld('theme').value,
  };
}

async function submitDialog({ restart = false } = {}) {
  const { mode, id, pane } = dialogState ?? {};
  const launch = launchFromForm();
  const error = $('ko-form-error');
  error.textContent = '';
  try {
    if (mode === 'new') {
      if (fld('saveProfile').checked) await api('POST', '/api/konsole/profiles', launch);
      const tab = await api('POST', '/api/konsole/tabs', launch);
      $('ko-dialog').close();
      await reload();
      if (pane < paneCount()) layout.focus = pane;
      showTab(tab.id);
      $('view-konsole').classList.remove('side-open');
      return;
    }
    if (mode === 'edit') {
      await api('PUT', `/api/konsole/tabs/${encodeURIComponent(id)}`, launch);
      $('ko-dialog').close();
      if (restart) await restartTab(id);
      return;
    }
    await api(id ? 'PUT' : 'POST', `/api/konsole/profiles${id ? `/${encodeURIComponent(id)}` : ''}`, launch);
    $('ko-dialog').close();
  } catch (err) {
    error.textContent = err.message;
  }
}

// ---------- events ----------

const PANE_HTML = `
  <div class="drawer-head" hidden>
    <span class="type-dot"></span>
    <strong class="ko-title"></strong>
    <span class="status-text"></span>
    <code class="muted ellipsis ko-cmd"></code>
    <span class="spacer"></span>
    <select class="ko-theme" title="Terminal theme of this tab"></select>
    <button type="button" class="btn small" data-act="restart" title="Restart the program (Ctrl+Shift+R)">&#8635;<span class="ko-label"> Restart</span></button>
    <button type="button" class="btn small" data-act="toggle"></button>
    <button type="button" class="btn small ko-icon" data-act="max" title="Maximize / restore">&#9634;</button>
    <button type="button" class="btn small ko-icon" data-act="more" title="More: rename, edit, copy output, favorite, pop out...">&#8943;</button>
  </div>
  <div class="drawer-body"></div>
  <div class="ko-ended" hidden><span></span><button type="button" class="btn small primary" data-act="restart">Restart</button><button type="button" class="btn small" data-act="close">Close tab</button></div>
  <div class="ko-pane-empty" hidden><p>Empty pane</p><p class="muted">Click a tab above to show it here, or</p><button type="button" class="btn small primary" data-act="new">+ New tab</button></div>`;

function wire() {
  for (let i = 0; i < 2; i++) $(`ko-pane-${i}`).innerHTML = PANE_HTML;
  $('ko-search').addEventListener('input', (e) => {
    query = e.target.value.trim();
    renderSide();
  });
  $('ko-search').addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      e.target.value = '';
      query = '';
      renderSide();
      e.target.blur();
    } else if (e.key === 'Enter') {
      const first = $('ko-list').querySelector('[data-cli], [data-profile]');
      if (first?.dataset.profile) openProfile(first.dataset.profile);
      else if (first) quickOpen(first.dataset.cli);
    }
  });
  $('ko-refresh').addEventListener('click', async () => {
    $('ko-refresh').disabled = true;
    try {
      konsoleMenu.setState(await api('GET', '/api/konsole?refresh=1'));
    } catch (err) {
      toast(err.message, 'error');
    }
  });

  $('ko-list').addEventListener('click', (e) => {
    const item = e.target.closest('.ko-item');
    if (e.target.closest('[data-new-profile]')) return openDialog({ mode: 'profile' });
    if (!item) return;
    if (item.dataset.profile) {
      const id = item.dataset.profile;
      if (e.target.closest('[data-edit-profile]')) return openDialog({ mode: 'profile', id });
      if (e.target.closest('[data-delete-profile]')) {
        if (profileArmed?.id !== id) {
          clearTimeout(profileArmed?.timer);
          profileArmed = { id, timer: setTimeout(() => ((profileArmed = null), renderSide()), 2500) };
          return renderSide();
        }
        clearTimeout(profileArmed.timer);
        profileArmed = null;
        return api('DELETE', `/api/konsole/profiles/${encodeURIComponent(id)}`).catch((err) => toast(err.message, 'error'));
      }
      return openProfile(id);
    }
    if (item.dataset.custom !== undefined) return openDialog({ mode: 'new', preset: { cli: 'custom' } });
    if (e.target.closest('[data-more]')) return openDialog({ mode: 'new', preset: { cli: item.dataset.cli } });
    quickOpen(item.dataset.cli);
  });

  $('ko-empty-picks').addEventListener('click', (e) => {
    const b = e.target.closest('button');
    if (b?.dataset.profile) openProfile(b.dataset.profile);
    else if (b?.dataset.cli) quickOpen(b.dataset.cli);
  });
  $('ko-empty-new').addEventListener('click', () => openDialog({ mode: 'new' }));

  // tabs: click shows, middle click / × closes, double click renames, right click opens the menu, drag reorders
  const tabs = $('ko-tabs');
  tabs.addEventListener('click', (e) => {
    const tab = e.target.closest('[data-tab]');
    if (!tab) return;
    if (e.target.closest('[data-close-tab]')) closeTab(tab.dataset.tab);
    else showTab(tab.dataset.tab);
  });
  tabs.addEventListener('auxclick', (e) => {
    const tab = e.target.closest('[data-tab]');
    if (tab && e.button === 1) closeTab(tab.dataset.tab);
  });
  tabs.addEventListener('dblclick', (e) => {
    const tab = e.target.closest('[data-tab]');
    if (tab && !e.target.closest('[data-close-tab]')) startRename(tab.dataset.tab);
  });
  tabs.addEventListener('contextmenu', (e) => {
    const tab = e.target.closest('[data-tab]');
    if (!tab) return;
    e.preventDefault();
    tabMenu(tab.dataset.tab, e.clientX, e.clientY);
  });
  // the strip has no scrollbar: the mouse wheel scrolls it sideways
  tabs.addEventListener('wheel', (e) => {
    if (Math.abs(e.deltaY) > Math.abs(e.deltaX) && tabs.scrollWidth > tabs.clientWidth) {
      tabs.scrollLeft += e.deltaY;
      e.preventDefault();
    }
  }, { passive: false });
  let dragged = null;
  tabs.addEventListener('dragstart', (e) => {
    dragged = e.target.closest('[data-tab]')?.dataset.tab ?? null;
    e.dataTransfer.effectAllowed = 'move';
  });
  tabs.addEventListener('dragover', (e) => {
    if (dragged) e.preventDefault();
  });
  tabs.addEventListener('drop', async (e) => {
    e.preventDefault();
    const over = e.target.closest('[data-tab]')?.dataset.tab;
    if (!dragged || !over || over === dragged) return;
    const ids = tabsList().map((t) => t.id).filter((id) => id !== dragged);
    ids.splice(ids.indexOf(over) + (e.offsetX > e.target.closest('[data-tab]').offsetWidth / 2 ? 1 : 0), 0, dragged);
    dragged = null;
    data.tabs = ids.map(findTab);
    renderTabs();
    await api('PUT', '/api/konsole/order', { ids }).catch((err) => toast(err.message, 'error'));
  });

  $('ko-new').addEventListener('click', () => openDialog({ mode: 'new' }));
  $('ko-split').addEventListener('click', toggleSplit);
  $('ko-side-toggle').addEventListener('click', () => $('view-konsole').classList.toggle('side-open'));
  $('ko-side-close').addEventListener('click', () => $('view-konsole').classList.remove('side-open'));
  $('ko-keys').addEventListener('click', (e) => {
    const r = e.currentTarget.getBoundingClientRect();
    contextMenu(r.left, r.bottom + 4, SHORTCUTS.map(([keys, label]) => ({ label, hint: keys, disabled: true })));
  });

  for (let i = 0; i < 2; i++) {
    const el = $(`ko-pane-${i}`);
    el.addEventListener('mousedown', () => layout.split && layout.focus !== i && focusPane(i), true);
    el.addEventListener('focusin', () => {
      if (layout.split && layout.focus !== i) {
        layout.focus = i;
        saveLayout();
        renderTabs();
        for (let j = 0; j < 2; j++) $(`ko-pane-${j}`).classList.toggle('focused', j === i);
      }
    });
    el.addEventListener('click', (e) => {
      const id = layout.panes[i];
      const act = e.target.closest('[data-act]')?.dataset.act;
      if (!act) return;
      if (act === 'new') return openDialog({ mode: 'new', pane: i });
      if (!id) return;
      if (act === 'toggle') toggleTab(id);
      else if (act === 'restart') restartTab(id);
      else if (act === 'close') closeTab(id, { force: true });
      else if (act === 'popout') popout(id);
      else if (act === 'max') {
        el.classList.toggle('max');
        requestAnimationFrame(() => mounted[i]?.term.fit());
      } else if (act === 'more') {
        const r = e.target.closest('[data-act]').getBoundingClientRect();
        tabMenu(id, r.right - 220, r.bottom + 4);
      }
    });
    el.querySelector('.ko-theme').addEventListener('change', (e) => layout.panes[i] && setTabTheme(layout.panes[i], e.target.value));
  }

  const dialog = $('ko-dialog');
  form().addEventListener('input', syncDialog);
  form().addEventListener('change', syncDialog);
  form().addEventListener('submit', (e) => {
    e.preventDefault();
    submitDialog();
  });
  $('ko-restart').addEventListener('click', () => submitDialog({ restart: true }));
  dialog.querySelector('[data-close]').addEventListener('click', () => dialog.close());
  $('ko-browse').addEventListener('click', async () => {
    const button = $('ko-browse');
    button.disabled = true;
    try {
      const { path } = await api('POST', '/api/browse-folder', { initial: fld('cwd').value === '~' ? data.home : fld('cwd').value });
      if (path) fld('cwd').value = path;
    } catch (err) {
      $('ko-form-error').textContent = err.message;
    } finally {
      button.disabled = false;
    }
  });

  document.addEventListener('keydown', onShortcut, true);
}

// Ctrl+Shift+T / W are the usual terminal keys; a browser keeps some of them for itself, so Alt+Shift+T / W work too.
const SHORTCUTS = [
  ['Ctrl+Shift+T  /  Alt+Shift+T', 'New tab'],
  ['Ctrl+Shift+W  /  Alt+Shift+W', 'Close tab'],
  ['Ctrl+Shift+→  /  Ctrl+Tab', 'Next tab'],
  ['Ctrl+Shift+←  /  Ctrl+Shift+Tab', 'Previous tab'],
  ['Alt+1 … Alt+9', 'Go to tab 1-9'],
  ['Ctrl+Shift+D', 'Split / unsplit'],
  ['Ctrl+Shift+O', 'Other pane'],
  ['Ctrl+Shift+R', 'Restart the program'],
  ['Ctrl+Shift+C / V', 'Copy / paste in the terminal'],
];

function onShortcut(e) {
  if (!visible || document.querySelector('dialog[open]')) return;
  if (e.target.closest?.('input, textarea, select')) return;
  const ctrlShift = (e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey;
  const altShift = e.altKey && e.shiftKey && !e.ctrlKey && !e.metaKey;
  let run = null;
  if ((ctrlShift || altShift) && e.code === 'KeyT') run = () => openDialog({ mode: 'new' });
  else if ((ctrlShift || altShift) && e.code === 'KeyW') run = () => activeId() && closeTab(activeId());
  else if (ctrlShift && e.code === 'ArrowRight') run = () => cycle(1);
  else if (ctrlShift && e.code === 'ArrowLeft') run = () => cycle(-1);
  else if (e.ctrlKey && !e.altKey && e.key === 'Tab') run = () => cycle(e.shiftKey ? -1 : 1);
  else if (ctrlShift && e.code === 'KeyD') run = toggleSplit;
  else if (ctrlShift && e.code === 'KeyO') run = () => layout.split && focusPane(1 - layout.focus);
  else if (ctrlShift && e.code === 'KeyR') run = () => activeId() && restartTab(activeId());
  else if (ctrlShift && e.code === 'KeyC' && mounted[layout.focus]?.term.selection())
    run = () => copyText(mounted[layout.focus].term.selection()).then((ok) => toast(ok ? 'Copied' : 'The browser did not allow copying.', ok ? 'ok' : 'error'));
  else if (e.altKey && !e.ctrlKey && !e.shiftKey && !e.metaKey && /^Digit[1-9]$/.test(e.code)) {
    const tab = tabsList()[Number(e.code.slice(5)) - 1];
    if (tab) run = () => showTab(tab.id);
  }
  if (!run) return;
  e.preventDefault();
  e.stopPropagation();
  run();
}

wire();
