import { api, subscribeEvents } from './api.js';
import { ACCENTS, BODIES, COMPANIONS, ROBOT_ACCESSORIES, RobotPreview, resolveLook, usesTypeAccent } from './robot.js';
import { dockerMenu, podmanMenu } from './docker.js';
import { focusFlowSearch, hidePublish, initPublish, setPublishServers, setPublishState, showPublish } from './publish.js';
import { hideFiles, initFiles, openFilesFor, setFileServers, setTransfers, showFiles } from './files.js';
import { cronMenu, initLinux, servicesMenu, setLinuxServers, setLinuxState } from './linux.js';
import { firewallMenu } from './firewall.js';
import { proxyMenu } from './proxy.js';
import { sitesMenu } from './sites.js';
import { monitorMenu } from './monitor.js';
import { mountVms } from './vms.js';
import { mountK8s } from './k8s.js';
import { mountGuard } from './guard.js';
import { accessPage } from './access.js';
import { vpsPage } from './vps.js';
import { sshHelpPage } from './sshhelp.js';
import { toolsPage } from './tools.js';
import { depsPage } from './deps.js';
import { tasksIndicator, tasksPage } from './tasks.js';
import { focusKeySearch, hideKeys, initKeys, setKeyServers, showKeys } from './keys.js';
import { sqlMenu } from './sql.js';
import { focusServerSearch, hideSsh, initSsh, setServers, setSshTheme, showSsh } from './ssh.js';
import { konsoleMenu } from './konsole.js';
import { accountBackHtml, accountChoiceOf, accountMenuItems, accountOptionsHtml, accountReturnTarget, accountsMenu, accountsOf, defaultAccountOf } from './accounts.js';
import { initWsExtra } from './ws-extra.js';
import { openBackup } from './backup.js';
import { onOpenGit, openGit } from './git.js';
import { gitMenu } from './gitk/menu.js';
import { GitView } from './gitk/view.js';
import { askLocalSudo, localStatus, onLocalStatus, setLocalStatus } from './sudo.js';
import './projects.js';
import './mobile.js';
import { checkCompatibility, onNativeOpen, onNativeResume, onNativeShare } from './native.js';
import { initShareSheet, openShareSheet } from './share-sheet.js';
import { openPublishAgent } from './publish-agent.js';
import { TERMINAL_FONTS, TERMINAL_FONT_SIZES, fontFamilyOf, fontInstalled, mountTerminal, setTerminalFont } from './terminal.js';
import { agentFiles } from './agent-files.js';
import { THEMES, swatches, themeFor } from './themes.js';
import { MODE_LABELS, cycleThemeMode, onThemeChange, resolvedTheme, setThemeMode, themeMode } from './appearance.js';
import { escapeHtml, fillTerminalHead, isLive, moodOf, shellLabel, statusInfo, toast } from './ui.js';
import { AgentTopology, icon as typeIcon } from './topology.js';
import { focusTodoInput, initTodos, openCounts, renderTodos, setTodos, showTodosFor, todosOf } from './todos.js';
import { NotesPanel, allNotes, notesOf, saveOutputToNote, setNotes } from './notes.js';
import { cliView, initClis, renderClis, setClis } from './clis.js';
import { upgradeFields } from './editor/code-editor.js';
import { agentUsagePill, agentUsageRows, fmtTokens, onUsage, refreshUsage, startUsage, usagePanelHtml, usageStamp } from './usage.js';
import { renderApiClient } from './apiclient.js';
import { renderCode } from './code.js';
import { renderDebug } from './debug.js';
import { renderDevtoys } from './devtoys.js';
import { renderNosql } from './nosql.js';
import { renderQuality } from './quality.js';
import { showVaultRequest, vaultMenu, vaultRequests } from './vault.js';

const $ = (id) => document.getElementById(id);

let meta = await api('GET', '/api/meta');
setLocalStatus(meta.local ?? {});
setTerminalFont(meta.settings);
// Linux: no drive letters, a Trash instead of a Recycle Bin, and agents can run as another user (root)
const linux = meta.platform !== 'windows';
const machine = meta.machine ?? 'this PC';
let agents = [];
let selectedId = null;
let drawer = null; // { id, term }
const win = { id: null, tab: 'cli' }; // the agent window: whose, and which tab
// the agent window's extra tabs of the web version (terminals, history, review, parallel agent, plugins, palette)
initWsExtra({ openAgentId: () => win.id ?? null, openWindow: (id, tab) => openWindow(id, tab) });
let awGit = null; // the GitView in its Git tab
let dockType = null; // the network shows only this agent type (null: all)
let dockKey = '';
let infoKey = '';
const ctx = { id: null, html: '' }; // the agent whose right-click menu is open
let deleteArmed = null; // { id, timer }
let firstRender = true;
const knownIds = new Set();
const pending = new Set();
// the Android app: an agent a tapped notification asked for before the first list came, and that first list
let openWhenListed = null;
let agentsListed;
const agentsReady = new Promise((resolve) => (agentsListed = resolve));

const topo = new AgentTopology($('topo'), {
  types: meta.types,
  // the hub is this computer: its host name, and what it runs
  hubName: meta.hostname || 'Neximus',
  hubSub: `Neximus · ${machine}`,
  onSelect: select,
  onOpen: (id) => openWindow(id, 'cli'),
  onZoom: (k) => ($('topo-zoom').textContent = `${Math.round(k * 100)}%`),
});
// the network follows the list, the selection and the search
const office = topo;
gitMenu.init($('view-git'), { types: () => meta.types });
initTodos($('aw-todo'), { onSent: () => setWindowTab('cli') });
// the Notes menu (every note) and the Notes tab of the agent window (that agent's notes)
const notesMenu = new NotesPanel($('view-notes'), { scope: 'all', agents: () => agents });
const agentNotes = new NotesPanel($('aw-notes'), { scope: 'agent', agents: () => agents });
initSsh({ meta: () => meta, openFiles: openFilesFor });
konsoleMenu.init({ meta: () => meta });
accountsMenu.init({ meta: () => meta, agents: () => agents });
initFiles({ meta: () => meta, setView });
dockerMenu.init({ meta: () => meta });
podmanMenu.init({ meta: () => meta });
await initPublish();
sqlMenu.init({ meta: () => meta, setView: (v) => setView(v) });
initLinux({ setView: (v) => setView(v), meta: () => meta });
initKeys({ meta: () => meta });
vaultMenu.init({ setView: (v) => setView(v) });
// the file manager beside the CLI: the window's terminal, when it shows that agent's live CLI
agentFiles.init({
  meta: () => meta,
  term: () => (drawer && drawer.id === win.id && isLive(findAgent(win.id)?.status ?? {}) ? drawer.term : null),
  openFilesMenu: (dir) => {
    openFilesFor('local', dir);
  },
});
monitorMenu.init();
// the pages of the native app's VMs, Kubernetes and Guard menus (each renders into its <main>)
const infraPages = { vms: mountVms($('view-vms')), k8s: mountK8s($('view-k8s')), guard: mountGuard($('view-guard')) };
const accessMenu = accessPage($('view-access'));
const vpsMenu = vpsPage($('view-vps'));
const sshHelpMenu = sshHelpPage($('view-sshhelp'));
const toolsMenu = toolsPage($('view-tools'));
const depsMenu = depsPage($('view-deps'), { theme: () => meta.settings?.terminalTheme ?? 'auto' });
// Background tasks: its page, and the indicator of the top bar (fed by /ws/events "tasks")
const tasksMenu = tasksPage($('view-tasks'), { openTarget: (t) => openTarget(t) });
const tasksInd = tasksIndicator($('tasks-ind'), $('tasks-pop'), { openPage: () => setView('tasks') });
initClis({ meta: () => meta });
// code and configuration fields get the shared editor (made when their dialog first opens)
upgradeFields(document, [
  ['#svc-dialog textarea[name=text]', 'ini'],
  ['#svc-dialog textarea[name=environment]', 'properties'],
  ['#run-dialog textarea[name=env]', 'properties'],
  ['#run-dialog textarea[name=volumes]', 'text'],
  ['#flow-import-text', 'json'],
]);

// ---------- usage of the agent CLIs: a panel above the list, a pill on each card, rows in the Info tab ----------
const usageBox = $('usage-box');
try {
  usageBox.open = localStorage.getItem('neximus.usageOpen') !== '0';
} catch {
  // storage blocked: open
}
usageBox.addEventListener('toggle', () => {
  try {
    localStorage.setItem('neximus.usageOpen', usageBox.open ? '1' : '0');
  } catch {
    // not remembered
  }
});
onUsage((data) => {
  $('usage-panel').innerHTML = usagePanelHtml(meta.types);
  const today = Object.values(data.tools).reduce((sum, t) => sum + (t.today?.total ?? 0), 0);
  $('usage-sum').textContent = today ? `${fmtTokens(today)} today` : '';
  renderList();
  renderWindow();
});

subscribeEvents(
  {
    agents: (list) => {
      const added = list.some((a) => !agents.some((b) => b.id === a.id));
      agents = list;
      accountsMenu.agentsChanged();
      if (added) refreshUsage();
      render();
      agentsListed();
      if (openWhenListed && findAgent(openWhenListed)) {
        const id = openWhenListed;
        openWhenListed = null;
        openWindow(id, 'cli');
      }
      notesMenu.update();
      gitMenu.agentsChanged();
      awGit?.setRepoName(findAgent(win.id)?.name ?? '');
    },
    notes: (list) => {
      setNotes(list);
      renderList();
      renderWindow();
    },
    todos: (list) => {
      setTodos(list);
      topo.setTodoCounts(openCounts());
      renderList();
      renderWindow();
    },
    servers: (list) => {
      // every page gets the list, even when one of them fails on it
      for (const set of [setServers, setFileServers, dockerMenu.setServers, podmanMenu.setServers, setPublishServers, setLinuxServers, (l) => sqlMenu.setServers(l), setKeyServers]) {
        try {
          set(list);
        } catch (e) {
          console.error(e);
        }
      }
    },
    transfers: setTransfers,
    tasks: (v) => tasksInd.setEvents(v),
    docker: dockerMenu.setState,
    podman: podmanMenu.setState,
    publish: setPublishState,
    linux: setLinuxState,
    sql: (state) => sqlMenu.setState(state),
    local: setLocalStatus,
    monitor: monitorMenu.setState,
    clis: setClis,
    konsole: konsoleMenu.setState,
    // an agent's nx-vault request: answered from any page
    vaultRequests,
    accounts: (view) => {
      accountsMenu.setState(view);
      const limited = Object.values(view?.clis ?? {}).flatMap((c) => c.accounts).filter((a) => a.limited).length;
      $('accounts-limited-count').textContent = limited ? String(limited) : '';
      renderList();
      if (ctx.id) renderMenu();
    },
  },
  (connected) => $('conn').classList.toggle('ok', connected),
);

const findAgent = (id) => agents.find((a) => a.id === id);

// ---------- menus: Agents (virtual office), SSH (saved servers), Files (SFTP / FTP), Docker, Podman, Publish, SQL, Services, Cron Jobs and Firewall ----------

let view = 'agents';

function setView(next) {
  const previous = view;
  view = ['notes', 'git', 'konsole', 'accounts', 'ssh', 'keys', 'files', 'docker', 'podman', 'publish', 'sql', 'services', 'cron', 'firewall', 'monitor', 'proxy', 'sites', 'access', 'vps', 'sshhelp', 'tools', 'deps', 'vms', 'k8s', 'guard', 'apiclient', 'code', 'debug', 'quality', 'nosql', 'devtoys', 'vault', 'tasks'].includes(next) ? next : 'agents';
  localStorage.setItem('neximus.view', view);
  document.body.dataset.view = view;
  if (view === 'agents' && previous !== 'agents') refreshUsage();
  for (const tab of document.querySelectorAll('.view-tab[data-view]')) tab.classList.toggle('active', tab.dataset.view === view);
  const crumb = $('crumb-view');
  if (crumb) crumb.textContent = document.querySelector(`.view-tab[data-view='${view}']`)?.dataset.title ?? '';
  if (view === 'ssh') showSsh();
  else hideSsh();
  if (view === 'konsole') konsoleMenu.show();
  else konsoleMenu.hide();
  if (view === 'accounts') accountsMenu.show();
  else accountsMenu.hide();
  if (view === 'keys') showKeys();
  else hideKeys();
  if (view === 'vault') vaultMenu.show();
  else vaultMenu.hide();
  if (view === 'files') showFiles();
  else hideFiles();
  if (view === 'docker') dockerMenu.show();
  else dockerMenu.hide();
  if (view === 'podman') podmanMenu.show();
  else podmanMenu.hide();
  if (view === 'publish') showPublish();
  else hidePublish();
  if (view === 'sql') sqlMenu.show();
  else sqlMenu.hide();
  // the pages of the native app's own menus: each render builds its page once, then refreshes it (they stop their
  // own polling when hidden)
  if (view === 'apiclient') renderApiClient($('view-apiclient'));
  if (view === 'code') renderCode($('view-code'));
  if (view === 'debug') renderDebug($('view-debug'));
  if (view === 'quality') renderQuality($('view-quality'));
  if (view === 'nosql') renderNosql($('view-nosql'));
  if (view === 'devtoys') renderDevtoys($('view-devtoys'));
  if (view === 'services') servicesMenu.show();
  else servicesMenu.hide();
  if (view === 'cron') cronMenu.show();
  else cronMenu.hide();
  if (view === 'firewall') firewallMenu.show();
  else firewallMenu.hide();
  if (view === 'monitor') monitorMenu.show();
  else monitorMenu.hide();
  for (const [key, page] of Object.entries(infraPages)) (view === key ? page.show() : page.hide());
  if (view === 'proxy') proxyMenu.show();
  else proxyMenu.hide();
  if (view === 'sites') sitesMenu.show();
  else sitesMenu.hide();
  for (const [key, menu] of [['access', accessMenu], ['vps', vpsMenu], ['sshhelp', sshHelpMenu], ['tools', toolsMenu], ['deps', depsMenu], ['tasks', tasksMenu]]) {
    if (view === key) menu.show();
    else menu.hide();
  }
  if (view === 'git') gitMenu.show();
  else gitMenu.hide();
  if (view === 'notes') notesMenu.shown();
  else notesMenu.flush();
  if (view === 'agents') requestAnimationFrame(() => drawer?.term.fit());
}

$('views').addEventListener('click', (e) => {
  const tab = e.target.closest('[data-view]');
  if (tab) setView(tab.dataset.view);
});
setView(localStorage.getItem('neximus.view'));
startUsage(() => view === 'agents');

// ---------- the Android app (native.js): tapped notifications, shared content, the versions ----------

function openTarget(target = '') {
  const at = String(target).indexOf(':');
  const kind = at < 0 ? target : target.slice(0, at);
  const id = at < 0 ? '' : target.slice(at + 1);
  if (kind === 'agent') {
    setView('agents');
    if (findAgent(id)) openWindow(id, 'cli');
    else openWhenListed = id;
  } else if (kind === 'vault-request') {
    showVaultRequest(id);
  } else if (kind === 'view') {
    setView(id);
  }
}
checkCompatibility(meta);
initShareSheet({ agents: () => agents, notes: allNotes });
onNativeOpen((e) => openTarget(e?.target));
// the agents and notes to pick from come with the first lists of /ws/events
onNativeShare(async (share) => {
  await Promise.race([agentsReady, new Promise((r) => setTimeout(r, 4000))]);
  openShareSheet(share);
});
onNativeResume(async () => {
  try {
    meta = await api('GET', '/api/meta');
    checkCompatibility(meta);
  } catch {
    // offline: the Live dot says so
  }
});

// ---------- rendering ----------

function render() {
  if (selectedId && !findAgent(selectedId)) selectedId = null;
  office.select(selectedId);
  office.setAgents(agents);
  renderStats();
  renderList();
  renderDock();
  if (drawer) {
    const agent = findAgent(drawer.id);
    if (agent) fillTerminalHead(agent, meta, pending.has(agent.id));
    else closeDrawer();
  }
  renderWindow();
  if (ctx.id) renderMenu();
  firstRender = false;
  for (const a of agents) knownIds.add(a.id);
}

// Quick filters, shown as chips above the list and as the clickable counters in the top bar.
const STATUS_FILTERS = {
  all: { label: 'All', test: () => true },
  running: { label: 'Running', test: (a) => isLive(a.status) },
  working: { label: 'Working', test: (a) => moodOf(a.status) === 'working' },
  waiting: { label: 'Your turn', test: (a) => moodOf(a.status) === 'waiting' },
  stopped: { label: 'Stopped', test: (a) => !isLive(a.status) },
};
let statusFilter = STATUS_FILTERS[localStorage.getItem('neximus.filter')] ? localStorage.getItem('neximus.filter') : 'all';

function setStatusFilter(key) {
  statusFilter = statusFilter === key && key !== 'all' ? 'all' : key; // clicking the active chip turns it off
  localStorage.setItem('neximus.filter', statusFilter);
  renderStats();
  renderList();
}

function renderStats() {
  const count = (key) => agents.filter(STATUS_FILTERS[key].test).length;
  renderAgentsHandle(count('waiting'));
  const stat = (key, label) =>
    `<button class="stat ${statusFilter === key ? 'active' : ''}" data-filter="${key}" title="Show ${label} agents">${label} <b>${count(key)}</b></button>`;
  $('stats').innerHTML = stat('all', 'agents') + stat('running', 'running') + stat('working', 'working') + stat('waiting', 'your turn');
  $('status-filters').innerHTML = Object.entries(STATUS_FILTERS)
    .map(([key, f]) => `<button class="chip ${statusFilter === key ? 'active' : ''}" data-filter="${key}" data-mood="${key}">${f.label} <b>${count(key)}</b></button>`)
    .join('');
}

// ---------- the agent list: pinned (always there) or unpinned (hidden; slides in from the right edge) ----------

const agentsPin = (() => {
  try {
    return localStorage.getItem('neximus.agentsPinned') !== '0';
  } catch {
    return true;
  }
})();
let agentsPinned = agentsPin;
let peekTimer = null;

function applyAgentsPin() {
  document.body.classList.toggle('agents-unpinned', !agentsPinned);
  const pin = $('agents-pin');
  pin.setAttribute('aria-pressed', String(agentsPinned));
  pin.classList.toggle('on', agentsPinned);
  pin.title = agentsPinned ? 'Unpin: hide the list; it slides in from the right edge when you need it' : 'Pin: keep the list always shown';
  $('agents-handle').hidden = agentsPinned;
  if (agentsPinned) $('agents-sidebar').classList.remove('peek');
  // the network gets (or gives back) the room of the list
  requestAnimationFrame(() => topo.fit());
}

function peekAgents(open) {
  clearTimeout(peekTimer);
  if (agentsPinned) return;
  $('agents-sidebar').classList.toggle('peek', open);
  $('agents-handle').classList.toggle('hidden-by-peek', open);
}

// the handle shows how many agents there are, and a dot when one waits for you
function renderAgentsHandle(waiting) {
  $('agents-handle-count').textContent = agents.length ? String(agents.length) : '';
  const dot = $('agents-handle-dot');
  dot.classList.toggle('on', waiting > 0);
  dot.title = waiting ? `${waiting} agent${waiting === 1 ? '' : 's'} waiting for you` : '';
}

$('agents-pin').addEventListener('click', () => {
  agentsPinned = !agentsPinned;
  try {
    localStorage.setItem('neximus.agentsPinned', agentsPinned ? '1' : '0');
  } catch {
    // not remembered
  }
  applyAgentsPin();
  if (!agentsPinned) toast('The agent list hides now: point at (or click) "Agents" on the right edge to see it. 📌 pins it again.', 'ok');
});
$('agents-handle').addEventListener('click', () => peekAgents(true));
$('agents-handle').addEventListener('mouseenter', () => {
  clearTimeout(peekTimer);
  peekTimer = setTimeout(() => peekAgents(true), 120);
});
$('agents-handle').addEventListener('mouseleave', () => clearTimeout(peekTimer));
$('agents-sidebar').addEventListener('mouseenter', () => clearTimeout(peekTimer));
$('agents-sidebar').addEventListener('mouseleave', () => {
  if (agentsPinned) return;
  clearTimeout(peekTimer);
  // stays while you type in its search or a menu of it is open
  peekTimer = setTimeout(() => {
    if (!$('agents-sidebar').contains(document.activeElement) && !document.querySelector('#ctx-menu:not([hidden]), .sql-menu')) peekAgents(false);
  }, 450);
});
document.addEventListener('mousedown', (e) => {
  if (agentsPinned || !$('agents-sidebar').classList.contains('peek')) return;
  if (e.target.closest('#agents-sidebar, #agents-handle, #ctx-menu, dialog')) return;
  peekAgents(false);
});
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && !agentsPinned && $('agents-sidebar').classList.contains('peek') && !document.querySelector('dialog[open]')) peekAgents(false);
});
applyAgentsPin();

for (const el of [$('stats'), $('status-filters')]) {
  el.addEventListener('click', (e) => {
    const button = e.target.closest('[data-filter]');
    if (button) setStatusFilter(button.dataset.filter);
  });
}

// ---------- search ----------

let query = '';
const searchTerms = () => query.toLowerCase().split(/\s+/).filter(Boolean);

function matches(a) {
  if (!STATUS_FILTERS[statusFilter].test(a)) return false;
  const terms = searchTerms();
  if (!terms.length) return true;
  const haystack = [a.name, a.folder, a.type, meta.types[a.type]?.label, statusInfo(a.status).label, a.resolvedCommand]
    .join(' ')
    .toLowerCase();
  return terms.every((t) => haystack.includes(t));
}

function highlight(text) {
  const terms = searchTerms();
  if (!terms.length) return escapeHtml(text);
  const re = new RegExp(`(${terms.map((t) => t.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|')})`, 'gi');
  return String(text)
    .split(re)
    .map((part, i) => (i % 2 ? `<mark>${escapeHtml(part)}</mark>` : escapeHtml(part)))
    .join('');
}

function renderList() {
  const list = $('agent-list');
  const visible = agents.filter(matches);
  const filtering = Boolean(query) || statusFilter !== 'all';
  $('agent-count').textContent = filtering ? `${visible.length}/${agents.length}` : agents.length ? String(agents.length) : '';
  office.setFilter(filtering ? new Set(visible.map((a) => a.id)) : null);
  if (!agents.length) {
    list.innerHTML = '<div class="empty">No agents yet.<br />Click <b>+ Add agent</b> and pick a project folder.</div>';
    return;
  }
  if (!visible.length) {
    const what = statusFilter === 'all' ? 'agents' : `"${STATUS_FILTERS[statusFilter].label}" agents`;
    list.innerHTML = `<div class="empty">No ${escapeHtml(what)}${query ? ` match "<b>${escapeHtml(query)}</b>"` : ' right now'}.<br /><button class="btn small" data-filter-reset>Show all</button></div>`;
    return;
  }
  list.innerHTML = visible.map(cardHtml).join('');
}

const search = $('agent-search');
search.addEventListener('input', () => {
  query = search.value.trim();
  renderList();
});
search.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    search.value = '';
    query = '';
    renderList();
    search.blur();
  } else if (e.key === 'Enter') {
    const first = agents.find(matches);
    if (first) select(first.id);
  }
});
document.addEventListener('keydown', (e) => {
  const typing = e.target.closest?.('input, textarea, select, [contenteditable], .xterm') || document.querySelector('dialog[open]');
  if (e.key === '/' && !typing && view !== 'files') {
    e.preventDefault();
    if (view === 'ssh') return focusServerSearch();
    if (view === 'konsole') return konsoleMenu.focusSearch();
    if (view === 'docker') return dockerMenu.focusSearch();
    if (view === 'podman') return podmanMenu.focusSearch();
    if (view === 'publish') return focusFlowSearch();
    if (view === 'sql') return sqlMenu.focusSearch();
    if (view === 'services') return servicesMenu.focusSearch();
    if (view === 'cron') return cronMenu.focusSearch();
    if (view === 'firewall') return firewallMenu.focusSearch();
    if (view === 'monitor') return monitorMenu.focusSearch();
    if (infraPages[view]) return infraPages[view].focusSearch?.();
    if (view === 'sshhelp') return sshHelpMenu.focusSearch?.();
    if (view === 'tasks') return tasksMenu.focusSearch();
    if (view === 'proxy') return proxyMenu.focusSearch();
    if (view === 'sites') return sitesMenu.focusSearch();
    if (view === 'keys') return focusKeySearch();
    peekAgents(true);
    search.focus();
    search.select();
  }
});

// The account an agent's CLI runs with, when that CLI has more than one: a click offers the others.
function accountPill(a) {
  const acc = a.accountView;
  if (!acc || accountsOf(acc.cli).length < 2) return '';
  const title = `${acc.name}${acc.followsDefault ? ' (it follows the default account of its CLI)' : ' (tied to this account)'}${acc.limited ? ' (at its usage limit)' : ''}: click to switch account`;
  return `<button type="button" class="pill acct ${acc.limited ? 'limited' : ''}" data-action="account" title="${escapeHtml(title)}"><svg aria-hidden="true"><use href="#i-accounts" /></svg>${escapeHtml(acc.name)}</button>`;
}

async function switchAccount(agentId, accountId) {
  const agent = findAgent(agentId);
  const cli = agent?.accountView?.cli;
  // @default: follow the default account of its CLI; @home: back to its own account now
  const target = accountId === '@default' ? defaultAccountOf(cli) : accountId === '@home' ? accountReturnTarget(agent) : accountsOf(cli).find((x) => x.id === accountId);
  try {
    await api('POST', `/api/agents/${encodeURIComponent(agentId)}/account`, { account: accountId });
    toast(`${agent?.name ?? 'Agent'} ${isLive(agent?.status ?? {}) ? 'goes on' : 'will start'} with ${target?.name ?? 'that account'}`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

function cardHtml(a) {
  const type = meta.types[a.type];
  const info = statusInfo(a.status);
  const live = isLive(a.status);
  const mood = moodOf(a.status);
  const busy = pending.has(a.id) || a.status.state === 'stopping';
  const classes = ['agent-card', a.id === selectedId && 'selected', !firstRender && !knownIds.has(a.id) && 'enter'].filter(Boolean).join(' ');
  const command = `${shellLabel(a, meta)} > ${(live ? a.status.command : a.resolvedCommand) || noCliCommand(a)}`;
  const armed = deleteArmed?.id === a.id;
  const openTodos = todosOf(a.id).filter((t) => t.status !== 'done').length;
  return `
    <div class="${classes}" data-id="${a.id}" data-mood="${mood}" style="--c:${type?.color ?? '#94a3b8'}">
      <div class="row">
        <span class="type-dot"></span>
        <span class="name ellipsis" title="${escapeHtml(a.name)}">${highlight(a.name)}</span>
        <label class="switch" title="${live ? 'Stop' : 'Start'} this agent">
          <input type="checkbox" data-action="toggle" ${live ? 'checked' : ''} ${busy ? 'disabled' : ''} />
          <span class="track"></span><span class="switch-label">${live ? 'ON' : 'OFF'}</span>
        </label>
      </div>
      <div class="folder ellipsis" title="${escapeHtml(a.folder)}">${highlight(a.folder)}</div>
      <div class="row">
        <span class="pill">${escapeHtml(typeLabel(a))}</span>
        ${a.runAs ? `<span class="pill as-user" title="Its shell runs as ${escapeHtml(a.runAs)}, through sudo">as ${escapeHtml(a.runAs)}</span>` : ''}
        ${accountPill(a)}
        ${accountBackHtml(a)}
        ${agentUsagePill(a)}
        <span class="status-text" data-mood="${mood}" style="color:${info.color}">${escapeHtml(info.label)}</span>
      </div>
      <code class="cmd ellipsis" title="${escapeHtml(command)}">${escapeHtml(command)}</code>
      <div class="card-actions">
        <button class="btn small" data-action="open" title="Files, editor and ${live ? 'the running CLI' : 'its terminal when it runs'}">Workspace</button>
        <button class="btn small todo-btn" data-action="todo" title="Todos of this agent${openTodos ? ` (${openTodos} open)` : ''}" aria-label="Todos"><svg aria-hidden="true"><use href="#i-todo" /></svg>${openTodos ? `<b>${openTodos}</b>` : ''}</button>
        <button class="btn small icon vscode" data-action="vscode" aria-label="Open in VS Code" title="${meta.vscode ? 'Open this folder in VS Code' : `VS Code not found on ${machine}`}" ${meta.vscode ? '' : 'disabled'}><svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path fill="none" stroke="currentColor" stroke-width="1.8" d="M5.5 4L1.5 8l4 4M10.5 4l4 4-4 4"/></svg></button>
        <button class="btn small explorer" data-action="explorer" title="Open this folder in ${linux ? 'the file manager' : 'File Explorer'}" aria-label="Open folder in ${linux ? 'the file manager' : 'File Explorer'}"><svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path fill="currentColor" d="M1 3h5l2 2h7v8H1z"/></svg></button>
        <button class="btn small icon terminal" data-action="terminal" aria-label="Open a terminal here" title="${termTitle()}" ${termOk() ? '' : 'disabled'}><svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path fill="none" stroke="currentColor" stroke-width="1.6" d="M2 3.2h12v9.6H2zM4.6 6.2l2 1.8-2 1.8M8.4 10h3"/></svg></button>
        <button class="btn small git" data-action="git" title="${meta.git ? 'Git: what changed, commit, push, pull' : `git was not found on ${machine}`}" aria-label="Git" ${meta.git ? '' : 'disabled'}><svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path fill="none" stroke="currentColor" stroke-width="1.6" d="M4.5 5.5v5M4.5 8c0-2 7-1 7-3.5"/><circle cx="4.5" cy="3.5" r="1.8" fill="currentColor"/><circle cx="4.5" cy="12.5" r="1.8" fill="currentColor"/><circle cx="11.5" cy="3.5" r="1.8" fill="currentColor"/></svg></button>
        <button class="btn small icon" data-action="edit" title="Edit this agent" aria-label="Edit"><svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path fill="currentColor" d="M11.5 1.5l3 3-8.5 8.5-4 1 1-4z"/></svg></button>
        <button class="btn small icon danger ${armed ? 'confirm' : ''}" data-action="delete" title="${armed ? 'Sure? Click again to delete' : 'Delete this agent'}" aria-label="${armed ? 'Confirm delete' : 'Delete'}"><svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path fill="currentColor" d="M6 1h4l1 2h3v2H2V3h3zM3 6h10l-1 9H4z"/></svg></button>
      </div>
    </div>`;
}

// ---------- actions ----------

function select(id) {
  selectedId = id;
  if (win.id && win.id !== id && findAgent(id)) {
    win.id = id;
    if (win.tab === 'cli') showCli();
    topo.setFocus(id);
  }
  render();
  document.querySelector(`.agent-card[data-id="${CSS.escape(id)}"]`)?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
}

// choice: { as, remember } for an agent without a CLI (type 'none'); asked for here when not given.
async function setRunning(id, run, choice = null) {
  const agent = findAgent(id);
  if (run && agent?.type === 'none' && !choice) {
    choice = await chooseCli(agent);
    if (!choice) return render(); // the switch goes back to OFF
  }
  pending.add(id);
  render();
  try {
    await api('POST', `/api/agents/${encodeURIComponent(id)}/${run ? 'start' : 'stop'}`, run && choice ? choice : undefined);
    const as = choice ? ` with ${meta.types[choice.as]?.label ?? choice.as}` : '';
    toast(`${agent?.name ?? 'Agent'} ${run ? `is starting${as}` : 'is stopping'}`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  } finally {
    pending.delete(id);
    render();
  }
}

// ---------- agents without a CLI: which one to start them with ----------

const START_TYPES = ['claude', 'codex', 'gemini', 'agy', 'opencode', 'terminal'];

// The CLIs to choose from, marked when Settings > Agent CLIs did not find them (Terminal is always there).
function cliChoicesHtml(agent) {
  const found = cliView().clis ?? {};
  return START_TYPES.map((key) => {
    const t = meta.types[key];
    const missing = key !== 'terminal' && found[key] && !found[key].path;
    return `<button type="button" class="cli-choice" data-start-as="${key}" style="--c:${t?.color ?? '#94a3b8'}" title="${escapeHtml(missing ? `${t.label} was not found on ${machine}: install it in Settings > Agent CLIs` : `Start ${agent.name} with ${t?.label ?? key}`)}">
      <span class="cli-choice-name"><span class="type-dot"></span><b>${escapeHtml(t?.label ?? key)}</b></span>${missing ? '<small>not installed</small>' : found[key]?.version ? `<small>${escapeHtml(found[key].version)}</small>` : ''}
    </button>`;
  }).join('');
}

// Asks which CLI to start `agent` with; resolves { as, remember } or null (cancelled).
function chooseCli(agent) {
  return new Promise((resolve) => {
    const dialog = document.createElement('dialog');
    dialog.className = 'dialog cli-pick';
    dialog.innerHTML = `
      <form method="dialog">
        <h3>Start ${escapeHtml(agent.name)} with...</h3>
        <p class="muted">This agent has no CLI of its own. Pick one for this start.</p>
        <div class="cli-choices">${cliChoicesHtml(agent)}</div>
        <label class="check"><input type="checkbox" data-remember /> Remember for this agent (it becomes its type)</label>
        <div class="dialog-actions"><button type="button" class="btn" data-cancel>Cancel</button></div>
      </form>`;
    document.body.append(dialog);
    let result = null;
    dialog.addEventListener('click', (e) => {
      const pick = e.target.closest('[data-start-as]');
      if (pick) {
        result = { as: pick.dataset.startAs, remember: dialog.querySelector('[data-remember]').checked };
        dialog.close();
      } else if (e.target.closest('[data-cancel]') || e.target === dialog) dialog.close();
    });
    dialog.addEventListener('close', () => {
      dialog.remove();
      resolve(result);
    });
    dialog.showModal();
    dialog.querySelector('[data-start-as]')?.focus();
  });
}

// What a card or the Info tab calls the agent's CLI: for an agent without one, what it runs as now.
function typeLabel(a) {
  if (a.type === 'none' && isLive(a.status) && a.startedAs) return `${meta.types[a.startedAs]?.label ?? a.startedAs} (chosen at start)`;
  return meta.types[a.type]?.label ?? a.type;
}
const noCliCommand = (a) => (a.type === 'none' ? '(no CLI: choose one when starting)' : '(shell only)');

function openCli(id) {
  openWindow(id, 'cli');
}

// ---------- the agent window: CLI, Todo and Info of one agent, floating over the network ----------

function openWindow(id, tab = win.tab) {
  const agent = findAgent(id);
  if (!agent) return;
  const fresh = win.id !== id || $('agent-window').hidden;
  win.id = id;
  selectedId = id;
  $('agent-window').hidden = false;
  $('agents-stage').classList.add('has-window');
  topo.setFocus(id);
  if (fresh) topo.focusOn(id);
  setWindowTab(tab);
  render();
  document.querySelector(`.agent-card[data-id="${CSS.escape(id)}"]`)?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
}

// The Git tab of the agent window: the Git menu's view of the agent's folder (awGit, see the top).
function showWindowGit() {
  const agent = findAgent(win.id);
  if (win.tab !== 'git' || !agent || $('agent-window').hidden) {
    awGit?.hide();
    return;
  }
  const repoId = `a-${agent.id}`;
  if (awGit?.repoId !== repoId) {
    awGit?.destroy();
    awGit = new GitView($('aw-git'), { repoId, name: agent.name, embedded: true });
  }
  awGit.show();
}
onOpenGit((agent) => openWindow(agent.id, 'git'));

function closeWindow() {
  awGit?.hide();
  agentFiles.hide();
  closeDrawer();
  win.id = null;
  $('agent-window').hidden = true;
  $('agent-window').classList.remove('max');
  $('agents-stage').classList.remove('has-window');
  topo.setFocus(null);
  topo.fit();
}

function setWindowTab(tab) {
  if (win.tab === 'notes' && tab !== 'notes') agentNotes.flush();
  win.tab = ['cli', 'todo', 'notes', 'info', 'git'].includes(tab) ? tab : 'cli';
  for (const b of $('aw-tabs').querySelectorAll('[data-tab]')) b.classList.toggle('active', b.dataset.tab === win.tab);
  for (const p of $('agent-window').querySelectorAll('[data-pane]')) p.hidden = p.dataset.pane !== win.tab;
  if (win.tab === 'cli') showCli();
  else {
    agentFiles.hide();
    closeDrawer();
  }
  renderWindow();
  showWindowGit();
  if (win.tab === 'todo') requestAnimationFrame(focusTodoInput);
  if (win.tab === 'notes') agentNotes.shown();
}

// The terminal of the window's agent, or why there is none.
function showCli() {
  const agent = findAgent(win.id);
  if (!agent || win.tab !== 'cli') return;
  agentFiles.show(agent);
  syncWorkspace(agent, { focus: true });
}

// ---------- the Workspace tab: files and editor, with the agent's terminal below them ----------
// The terminal is 'full' (below the editor, or the whole area when no file is open), 'min' (only its title bar: the
// editor takes the room; it keeps running) or 'none' (never started: the editor takes everything, a bar offers Start).
const termMin = new Set(); // running agents whose terminal was minimized
const lastOutput = new Set(); // stopped agents whose last output was opened again

function workspaceMode(agent) {
  if (isLive(agent.status)) return termMin.has(agent.id) ? 'min' : 'full';
  if (!agent.status.hasOutput) return 'none';
  return lastOutput.has(agent.id) ? 'full' : 'min';
}

function startBarHtml(agent) {
  const busy = pending.has(agent.id);
  const none = agent.type === 'none';
  return `<span class="type-dot" style="--c:${meta.types[agent.type]?.color ?? '#94a3b8'}"></span>
    <b>${escapeHtml(agent.name)}</b>
    <span class="muted">${none ? 'no CLI running: the files, Git, Todo and Notes work without one' : 'not running'}</span>
    <span class="spacer"></span>
    <button type="button" class="btn small primary" data-start ${busy ? 'disabled' : ''}>${none ? 'Start with…' : `Start ${escapeHtml(meta.types[agent.type]?.label ?? 'CLI')}`}</button>`;
}

// Lays out the Workspace for `agent`; focus: put the cursor in its terminal (when it is shown).
function syncWorkspace(agent, { focus = false } = {}) {
  const mode = workspaceMode(agent);
  agentFiles.setTerminalMode(mode);
  const bar = $('aw-cli-empty');
  if (mode === 'none') {
    closeDrawer();
    bar.hidden = false;
    bar.classList.add('aw-startbar');
    const key = [agent.id, agent.name, agent.type, pending.has(agent.id)].join('|');
    if (bar.dataset.for !== key) {
      bar.dataset.for = key;
      bar.innerHTML = startBarHtml(agent);
    }
    return;
  }
  bar.hidden = true;
  if (drawer?.id !== agent.id) {
    closeDrawer();
    $('drawer').hidden = false;
    drawer = { id: agent.id, term: mountTerminal($('drawer-term'), agent.id, { theme: meta.settings.terminalTheme }) };
  }
  fillTerminalHead(agent, meta, pending.has(agent.id));
  const min = mode === 'min';
  $('drawer').classList.toggle('minimized', min);
  const minBtn = $('drawer-min');
  minBtn.innerHTML = min ? '&#9634;' : '&#9601;';
  minBtn.title = min ? 'Restore the terminal' : 'Minimize the terminal (it keeps running)';
  minBtn.setAttribute('aria-label', minBtn.title);
  if (!min) {
    requestAnimationFrame(() => {
      drawer?.term.fit();
      if (focus) drawer?.term.focus();
    });
  }
}

function toggleTerminal(agent, show = workspaceMode(agent) !== 'full') {
  const set = isLive(agent.status) ? termMin : lastOutput;
  if (set === termMin) {
    if (show) termMin.delete(agent.id);
    else termMin.add(agent.id);
  } else if (show) lastOutput.add(agent.id);
  else lastOutput.delete(agent.id);
  syncWorkspace(agent, { focus: show });
}

function renderWindow() {
  if (!win.id) return;
  const agent = findAgent(win.id);
  if (!agent) return closeWindow();
  agentFiles.update(agent);
  const type = meta.types[agent.type];
  const info = statusInfo(agent.status);
  const w = $('agent-window');
  w.style.setProperty('--c', type?.color ?? '#94a3b8');
  w.dataset.mood = moodOf(agent.status);
  $('aw-icon').innerHTML = topo.nodes.get(agent.id)?.el.querySelector('.tnode-ico')?.innerHTML ?? '';
  $('aw-name').textContent = agent.name;
  const st = $('aw-status');
  st.textContent = `${type?.label ?? agent.type} · ${info.label}`;
  st.style.color = info.color;
  st.dataset.mood = moodOf(agent.status);
  const open = todosOf(agent.id).filter((t) => t.status !== 'done').length;
  $('aw-todo-count').textContent = open ? String(open) : '';
  const noteCount = notesOf(agent.id).length;
  $('aw-notes-count').textContent = noteCount ? String(noteCount) : '';
  agentNotes.setAgent(agent);
  // a terminal appears once there is one to show (the agent was started); never refocused on plain updates
  if (win.tab === 'cli') syncWorkspace(agent);
  showTodosFor(agent);
  if (win.tab === 'todo') renderTodos();
  if (win.tab === 'info') renderInfo(agent);
}

function accountRow(agent) {
  const acc = agent.accountView;
  if (!acc) return '';
  const list = accountsOf(acc.cli);
  const options = list.map((x) => `<option value="${escapeHtml(x.id)}" ${x.id === acc.id ? 'selected' : ''}>${escapeHtml(x.name)}${x.status?.email ? ` (${escapeHtml(x.status.email)})` : ''}${x.limited ? ' · limit' : ''}</option>`).join('');
  return `<div class="kv"><span>Account</span>${list.length > 1 ? `<select class="aw-account" data-info-account aria-label="Account">${options}</select>` : `<b>${escapeHtml(acc.name)}</b>`}</div>
    <div class="kv"><span>At the usage limit</span><b>${agent.autoSwitch === false ? 'stops' : 'switches to the next account'}</b></div>`;
}

function renderInfo(agent) {
  const type = meta.types[agent.type];
  const live = isLive(agent.status);
  const busy = pending.has(agent.id) || agent.status.state === 'stopping';
  const command = live ? agent.status.command : agent.resolvedCommand;
  const key = JSON.stringify([agent, busy, notesOf(agent.id).length, usageStamp(agent.id), agent.accountView && accountsOf(agent.accountView.cli).map((x) => [x.id, x.name, x.limited, x.status?.email])]);
  if (key === infoKey && $('aw-info').childElementCount) return;
  infoKey = key;
  const row = (label, value, mono = true) => `<div class="kv"><span>${label}</span>${mono ? `<code>${escapeHtml(value)}</code>` : `<b>${escapeHtml(value)}</b>`}</div>`;
  const todoAll = todosOf(agent.id);
  $('aw-info').innerHTML = `
    <div class="aw-controls">
      <button class="btn ${live ? 'danger' : 'primary'}" data-info="toggle" ${busy ? 'disabled' : ''}>${live ? 'Stop' : 'Start'}</button>
      <button class="btn" data-info="cli">Workspace</button>
      <button class="btn" data-info="vscode" ${meta.vscode ? '' : 'disabled'}>VS Code</button>
      <button class="btn" data-info="explorer">Folder</button>
      <button class="btn" data-info="terminal" title="${termTitle()}" ${termOk() ? '' : 'disabled'}>Terminal</button>
      <button class="btn" data-info="git" ${meta.git ? '' : 'disabled'}>Git</button>
      <span class="spacer"></span>
      <button class="btn" data-info="edit">Edit</button>
    </div>
    <div class="kvs">
      ${row('Type', typeLabel(agent), false)}
      ${row('Status', statusInfo(agent.status).label, false)}
      ${row('Folder', agent.folder)}
      ${row('Command', `${shellLabel(agent, meta)} > ${command || noCliCommand(agent)}`)}
      ${agent.runAs ? row('Runs as', agent.runAs) : ''}
      ${accountRow(agent)}
      ${row('Starts with Neximus', agent.autoStart ? 'yes' : 'no', false)}
      ${row('Resumes its chat', agent.resume ? 'yes' : 'no', false)}
      ${row('Todos', `${todoAll.filter((t) => t.status !== 'done').length} open · ${todoAll.filter((t) => t.status === 'done').length} done`, false)}
      ${row('Notes', String(notesOf(agent.id).length), false)}
      ${agentUsageRows(agent, row)}
    </div>`;
}

$('aw-info').addEventListener('change', (e) => {
  if (!e.target.matches('[data-info-account]')) return;
  const agent = findAgent(win.id);
  if (agent) switchAccount(agent.id, e.target.value);
});

$('aw-info').addEventListener('click', (e) => {
  const act = e.target.closest('[data-info]')?.dataset.info;
  const agent = findAgent(win.id);
  if (!act || !agent) return;
  if (act === 'toggle') setRunning(agent.id, !isLive(agent.status));
  else if (act === 'cli') setWindowTab('cli');
  else if (act === 'vscode') openVsCode(agent.id);
  else if (act === 'explorer') openExplorer(agent.id);
  else if (act === 'terminal') openTerminal(agent.id);
  else if (act === 'git') openGit(agent);
  else if (act === 'edit') openAgentDialog(agent);
});
$('aw-cli-empty').addEventListener('click', (e) => {
  if (!win.id) return;
  const pick = e.target.closest('[data-start-as]');
  termMin.delete(win.id);
  if (pick) setRunning(win.id, true, { as: pick.dataset.startAs, remember: Boolean($('aw-cli-empty').querySelector('[data-remember]')?.checked) });
  else if (e.target.closest('[data-start]')) setRunning(win.id, true);
});
$('aw-tabs').addEventListener('click', (e) => {
  const tab = e.target.closest('[data-tab]')?.dataset.tab;
  if (tab) setWindowTab(tab);
});
$('aw-close').addEventListener('click', closeWindow);
$('aw-max').addEventListener('click', () => {
  $('agent-window').classList.toggle('max');
  requestAnimationFrame(() => drawer?.term.fit());
});
$('aw-save-note').addEventListener('click', () => {
  const agent = findAgent(win.id);
  if (!agent || !drawer) return toast('Open the CLI first.');
  const text = drawer.term.selection() || drawer.term.text();
  if (!text.trim()) return toast('The CLI shows nothing to save yet.');
  saveOutputToNote(agent, text);
});
$('aw-copy').addEventListener('click', async () => {
  const text = drawer?.term.selection() ?? '';
  if (!text) return toast('Select some text in the CLI first.');
  try {
    await navigator.clipboard.writeText(text);
    toast('Copied', 'ok');
  } catch {
    toast('The browser did not allow copying; use Ctrl+Shift+C.', 'error');
  }
});
$('aw-paste').addEventListener('click', async () => {
  if (!drawer) return;
  try {
    const text = await navigator.clipboard.readText();
    if (text) drawer.term.paste(text);
    drawer.term.focus();
  } catch {
    toast('The browser did not allow reading the clipboard; use Ctrl+Shift+V in the CLI.', 'error');
  }
});

// The window can be moved by its title bar, within the stage.
{
  const head = $('aw-head');
  let drag = null;
  head.addEventListener('pointerdown', (e) => {
    if (e.button !== 0 || e.target.closest('button') || $('agent-window').classList.contains('max')) return;
    const w = $('agent-window');
    const r = w.getBoundingClientRect();
    const s = $('agents-stage').getBoundingClientRect();
    drag = { dx: e.clientX - r.left, dy: e.clientY - r.top, s, w: r.width, h: r.height };
    head.setPointerCapture(e.pointerId);
  });
  head.addEventListener('pointermove', (e) => {
    if (!drag) return;
    const w = $('agent-window');
    const left = Math.max(0, Math.min(drag.s.width - drag.w, e.clientX - drag.s.left - drag.dx));
    const top = Math.max(0, Math.min(drag.s.height - drag.h, e.clientY - drag.s.top - drag.dy));
    w.style.left = `${left}px`;
    w.style.top = `${top}px`;
    w.style.right = 'auto';
  });
  head.addEventListener('pointerup', () => (drag = null));
}

// ---------- the tools and the dock of the network ----------

$('topo-tools').addEventListener('click', (e) => {
  const tool = e.target.closest('[data-tool]')?.dataset.tool;
  if (tool === 'fit') topo.fit();
  else if (tool === 'in') topo.zoom(1.25);
  else if (tool === 'out') topo.zoom(0.8);
  else if (tool && ['cli', 'todo', 'notes', 'info'].includes(tool)) {
    const id = selectedId ?? agents[0]?.id;
    if (id) openWindow(id, tool);
    else toast('Add an agent first.');
  }
});

function renderDock() {
  const counts = new Map();
  for (const a of agents) counts.set(a.type, (counts.get(a.type) ?? 0) + 1);
  if (dockType && !counts.has(dockType)) {
    dockType = null;
    topo.setTypeFilter(null);
  }
  const key = JSON.stringify([...counts, dockType]);
  if (key === dockKey) return;
  dockKey = key;
  $('topo-dock').innerHTML =
    `<button data-type="" class="${dockType ? '' : 'active'}" data-title="All agents" title="All agents"><span class="dock-ico all"></span><b>${agents.length}</b></button>` +
    [...counts]
      .map(([type, n]) => {
        const t = meta.types[type];
        const ico = topo.nodes.get(agents.find((a) => a.type === type)?.id)?.el.querySelector('.tnode-ico')?.innerHTML ?? '';
        return `<button data-type="${escapeHtml(type)}" class="${dockType === type ? 'active' : ''}" style="--c:${t?.color ?? '#94a3b8'}" data-title="${escapeHtml(t?.label ?? type)}" title="${escapeHtml(t?.label ?? type)}"><span class="dock-ico">${ico}</span><b>${n}</b></button>`;
      })
      .join('');
}
$('topo-dock').addEventListener('click', (e) => {
  const btn = e.target.closest('[data-type]');
  if (!btn) return;
  dockType = btn.dataset.type || null;
  topo.setTypeFilter(dockType);
  renderDock();
});

function closeDrawer() {
  drawer?.term.dispose();
  drawer = null;
  $('drawer').hidden = true;
  $('drawer').classList.remove('max');
}

async function openVsCode(id) {
  try {
    const r = await api('POST', `/api/agents/${encodeURIComponent(id)}/open-vscode`);
    // the web version: VS Code is a code-server page of the server
    if (r?.url) window.open(r.url, '_blank', 'noopener');
    toast(`Opening ${findAgent(id)?.name ?? 'folder'} in VS Code`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function openExplorer(id) {
  try {
    await api('POST', `/api/agents/${encodeURIComponent(id)}/open-explorer`);
    toast(`Opening ${findAgent(id)?.name ?? 'folder'} in ${linux ? 'the file manager' : 'File Explorer'}`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

// "Open terminal": the desktop's terminal program (Settings > Terminal) in the folder picked in the agent's file
// tree, or in the agent folder. It opens on the machine Neximus runs on.
const termOk = () => Boolean(meta.desktopTerminals?.installed?.length);
function termName() {
  const t = meta.desktopTerminals;
  return t?.installed?.find((x) => x.key === meta.settings.desktopTerminal)?.label ?? t?.auto?.label ?? '';
}
const termTitle = () => (termOk() ? `Open a terminal (${termName()}) in this folder, or in the folder picked in its file tree` : `No terminal program was found on ${machine}`);

async function openTerminal(id) {
  const dir = agentFiles.selectedDir(id);
  try {
    const r = await api('POST', `/api/agents/${encodeURIComponent(id)}/open-terminal`, { dir });
    toast(`Opening ${r.terminal} in ${dir || findAgent(id)?.name || 'the folder'}`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function deleteAgent(id) {
  if (deleteArmed?.id !== id) {
    clearTimeout(deleteArmed?.timer);
    deleteArmed = { id, timer: setTimeout(() => ((deleteArmed = null), render()), 3000) };
    render();
    return;
  }
  clearTimeout(deleteArmed.timer);
  deleteArmed = null;
  try {
    await api('DELETE', `/api/agents/${encodeURIComponent(id)}`);
    toast('Agent removed', 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

// ---------- right-click menu of an agent (the network and the list): the same actions as the card's buttons ----------

const ICONS = {
  start: '<path d="M7 5v14l11-7Z"/>',
  stop: '<rect x="6" y="6" width="12" height="12" rx="2"/>',
  cli: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3M13 15h4"/>',
  todo: '<path d="m4 6 1.5 1.5L8 5M4 12l1.5 1.5L8 11M4 18l1.5 1.5L8 17M11 6.5h9M11 12.5h9M11 18.5h9"/>',
  notes: '<path d="M6 3h9l4 4v14H6z"/><path d="M14 3v5h5M9 12h7M9 16h5"/>',
  info: '<circle cx="12" cy="12" r="9"/><path d="M12 11v6M12 7.5v.01"/>',
  vscode: '<path d="M9 7 4 12l5 5M15 7l5 5-5 5"/>',
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/>',
  git: '<circle cx="6" cy="5" r="2"/><circle cx="6" cy="19" r="2"/><circle cx="18" cy="6" r="2"/><path d="M6 7v10M6 13c0-4 12-2 12-5"/>',
  edit: '<path d="M14.5 4.5l5 5L9 20H4v-5Z"/>',
  delete: '<path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13"/>',
  account: '<circle cx="9" cy="8" r="3.2"/><path d="M3.5 19c.6-3.3 2.8-5.2 5.5-5.2s4.9 1.9 5.5 5.2M15.5 5.2a3 3 0 0 1 0 5.6M17.5 14.2c1.6.7 2.7 2.4 3 4.8"/>',
};

// The other accounts of the agent's CLI, as menu items.
// the accounts of its CLI to follow or tie it to, and "Back to <account> now" (accounts.js)
function accountItems(a) {
  return accountMenuItems(a);
}

function menuItems(a) {
  if (ctx.accountsOnly) return accountItems(a);
  const live = isLive(a.status);
  const busy = pending.has(a.id) || a.status.state === 'stopping';
  const open = todosOf(a.id).filter((t) => t.status !== 'done').length;
  const armed = deleteArmed?.id === a.id;
  return [
    { act: 'toggle', icon: live ? 'stop' : 'start', label: live ? 'Stop' : 'Start', disabled: busy, cls: live ? '' : 'go' },
    { act: 'open', icon: 'cli', label: 'Workspace', hint: 'double-click' },
    { act: 'todo', icon: 'todo', label: 'Todo', badge: open || '' },
    { act: 'notes', icon: 'notes', label: 'Notes', badge: notesOf(a.id).length || '' },
    { act: 'info', icon: 'info', label: 'Details' },
    ...(accountItems(a).length ? ['-', ...accountItems(a)] : []),
    '-',
    { act: 'vscode', icon: 'vscode', label: 'Open in VS Code', disabled: !meta.vscode, title: meta.vscode ? '' : `VS Code not found on ${machine}` },
    { act: 'explorer', icon: 'folder', label: linux ? 'Open folder' : 'Open in File Explorer' },
    { act: 'terminal', icon: 'cli', label: 'Open terminal', disabled: !termOk(), title: termTitle() },
    { act: 'git', icon: 'git', label: 'Git', disabled: !meta.git, title: meta.git ? 'What changed, commit, push, pull' : `git was not found on ${machine}` },
    { act: 'publish', icon: 'publish', label: 'Publish with the agent…', title: 'The agent makes a deploy flow for this project, tries it and fixes it' },
    '-',
    { act: 'edit', icon: 'edit', label: 'Edit agent' },
    { act: 'delete', icon: 'delete', label: armed ? 'Click again to delete' : 'Delete agent', cls: `danger${armed ? ' confirm' : ''}` },
  ];
}

function renderMenu() {
  const a = findAgent(ctx.id);
  if (!a) return closeMenu();
  const type = meta.types[a.type];
  const info = statusInfo(a.status);
  const html =
    `<div class="ctx-head" style="--c:${type?.color ?? '#94a3b8'}"><span class="type-dot"></span><b class="ellipsis">${escapeHtml(a.name)}</b><span class="status-text" data-mood="${moodOf(a.status)}" style="color:${info.color}">${escapeHtml(info.label)}</span></div>` +
    menuItems(a)
      .map((it) =>
        it === '-'
          ? '<div class="ctx-sep" role="separator"></div>'
          : `<button role="menuitem" class="ctx-item ${it.cls ?? ''}" data-act="${it.act}" ${it.account ? `data-account="${escapeHtml(it.account)}"` : ''} ${it.disabled ? 'disabled' : ''} ${it.title ? `title="${escapeHtml(it.title)}"` : ''}><svg viewBox="0 0 24 24" aria-hidden="true">${ICONS[it.icon]}</svg><span>${escapeHtml(it.label)}</span>${it.badge ? `<b>${it.badge}</b>` : ''}${it.hint ? `<small>${it.hint}</small>` : ''}</button>`,
      )
      .join('');
  if (html === ctx.html) return;
  // redrawn only when something in it changed; the focused item keeps the focus
  const focused = document.activeElement?.closest?.('#ctx-menu .ctx-item')?.dataset.act;
  ctx.html = html;
  $('ctx-menu').innerHTML = html;
  if (focused) $('ctx-menu').querySelector(`.ctx-item[data-act="${focused}"]:not(:disabled)`)?.focus({ preventScroll: true });
}

// accountsOnly: only the accounts to switch to (the card's account pill)
function openMenu(id, x, y, { accountsOnly = false } = {}) {
  ctx.id = id;
  ctx.html = '';
  ctx.accountsOnly = accountsOnly;
  const menu = $('ctx-menu');
  renderMenu();
  menu.hidden = false;
  // keep it on screen
  const r = menu.getBoundingClientRect();
  menu.style.left = `${Math.max(6, Math.min(x, innerWidth - r.width - 6))}px`;
  menu.style.top = `${Math.max(6, Math.min(y, innerHeight - r.height - 6))}px`;
  menu.querySelector('.ctx-item:not(:disabled)')?.focus({ preventScroll: true });
}

function closeMenu() {
  if ($('ctx-menu').hidden) return;
  $('ctx-menu').hidden = true;
  ctx.id = null;
}

function onAgentContext(e, selector) {
  const el = e.target.closest(selector);
  if (!el) return;
  e.preventDefault();
  select(el.dataset.id);
  openMenu(el.dataset.id, e.clientX, e.clientY);
}
$('topo').addEventListener('contextmenu', (e) => onAgentContext(e, '.tnode[data-id]'));
$('agent-list').addEventListener('contextmenu', (e) => {
  // the browser's own menu stays on the text fields and the command line, for copying
  if (e.target.closest('input, code, .folder')) return;
  onAgentContext(e, '.agent-card');
});

$('ctx-menu').addEventListener('click', (e) => {
  const item = e.target.closest('.ctx-item:not(:disabled)');
  const act = item?.dataset.act;
  const a = findAgent(ctx.id);
  if (!act || !a) return;
  if (act === 'account') {
    closeMenu();
    return switchAccount(a.id, item.dataset.account);
  }
  if (act === 'delete') {
    // two clicks, like the card's button; the menu stays open in between
    deleteAgent(a.id);
    if (deleteArmed?.id === a.id) return renderMenu();
    return closeMenu();
  }
  closeMenu();
  if (act === 'toggle') setRunning(a.id, !isLive(a.status));
  else if (act === 'open') openWindow(a.id, 'cli');
  else if (act === 'todo') openWindow(a.id, 'todo');
  else if (act === 'notes') openWindow(a.id, 'notes');
  else if (act === 'info') openWindow(a.id, 'info');
  else if (act === 'vscode') openVsCode(a.id);
  else if (act === 'explorer') openExplorer(a.id);
  else if (act === 'terminal') openTerminal(a.id);
  else if (act === 'git') openGit(a);
  else if (act === 'publish') {
    setView('publish');
    openPublishAgent(a.id);
  } else if (act === 'edit') openAgentDialog(a);
});
$('ctx-menu').addEventListener('keydown', (e) => {
  const items = [...$('ctx-menu').querySelectorAll('.ctx-item:not(:disabled)')];
  const i = items.indexOf(document.activeElement);
  if (e.key === 'Escape') {
    e.preventDefault();
    closeMenu();
  } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
    e.preventDefault();
    const next = items[(i + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length];
    next?.focus();
  } else if (e.key === 'Tab') closeMenu();
});
$('ctx-menu').addEventListener('contextmenu', (e) => e.preventDefault());
document.addEventListener('pointerdown', (e) => {
  if (!e.target.closest?.('#ctx-menu')) closeMenu();
});
document.addEventListener('keydown', (e) => e.key === 'Escape' && closeMenu());
window.addEventListener('blur', closeMenu);
window.addEventListener('resize', closeMenu);
$('topo').addEventListener('wheel', closeMenu, { passive: true });

$('agent-list').addEventListener('click', (e) => {
  if (e.target.closest('[data-filter-reset]')) {
    search.value = '';
    query = '';
    setStatusFilter('all');
    return;
  }
  const card = e.target.closest('.agent-card');
  if (!card || e.target.closest('.switch')) return;
  const id = card.dataset.id;
  const action = e.target.closest('[data-action]')?.dataset.action;
  if (action === 'open') openCli(id);
  else if (action === 'todo') openWindow(id, 'todo');
  else if (action === 'vscode') openVsCode(id);
  else if (action === 'explorer') openExplorer(id);
  else if (action === 'terminal') openTerminal(id);
  else if (action === 'git') openGit(findAgent(id));
  else if (action === 'edit') openAgentDialog(findAgent(id));
  else if (action === 'delete') deleteAgent(id);
  else if (action === 'account-back') switchAccount(id, '@home');
  else if (action === 'account') {
    // measured before select() draws the card again
    const r = e.target.closest('[data-action]').getBoundingClientRect();
    select(id);
    openMenu(id, r.left, r.bottom + 4, { accountsOnly: true });
  } else select(id);
});

$('agent-list').addEventListener('change', (e) => {
  if (e.target.dataset.action !== 'toggle') return;
  setRunning(e.target.closest('.agent-card').dataset.id, e.target.checked);
});

$('drawer-toggle').addEventListener('click', () => {
  const agent = drawer && findAgent(drawer.id);
  if (agent) setRunning(agent.id, !isLive(agent.status));
});
$('drawer-close').addEventListener('click', closeWindow);
$('drawer-min').addEventListener('click', (e) => {
  e.stopPropagation();
  const agent = drawer && findAgent(drawer.id);
  if (agent) toggleTerminal(agent);
});
// a minimized terminal comes back with a click on its title bar
$('drawer').querySelector('.drawer-head').addEventListener('click', (e) => {
  const agent = drawer && findAgent(drawer.id);
  if (agent && $('drawer').classList.contains('minimized') && !e.target.closest('button')) toggleTerminal(agent, true);
});
$('drawer-max').addEventListener('click', () => {
  $('agent-window').classList.toggle('max');
  requestAnimationFrame(() => drawer?.term.fit());
});
$('drawer-popout').addEventListener('click', () => {
  if (!drawer) return;
  window.open(`/terminal.html?id=${encodeURIComponent(drawer.id)}`, `neximus-${drawer.id}`, 'popup,width=1100,height=700');
  closeWindow();
});

// ---------- add / edit agent ----------

let editingId = null;
const form = $('agent-form');
const field = (name) => form.elements.namedItem(name);

function openAgentDialog(agent = null) {
  editingId = agent?.id ?? null;
  form.reset();
  $('agent-dialog-title').textContent = agent ? 'Edit agent' : 'Add agent';
  $('type-select').innerHTML = Object.entries(meta.types)
    .map(([key, t]) => `<option value="${key}">${escapeHtml(t.label)}</option>`)
    .join('');
  const defaultLabel = meta.shells[meta.settings.defaultShell]?.label ?? meta.settings.defaultShell;
  $('shell-select').innerHTML =
    `<option value="default">Default (${escapeHtml(defaultLabel)})</option>` +
    Object.entries(meta.shells)
      .map(([key, s]) => `<option value="${key}" ${meta.availableShells[key] ? '' : 'disabled'}>${escapeHtml(s.label)}${meta.availableShells[key] ? '' : ' (not found)'}</option>`)
      .join('');
  field('folder').value = agent?.folder ?? '';
  field('name').value = agent?.name ?? '';
  field('type').value = agent?.type ?? 'claude';
  field('command').value = agent?.command ?? '';
  field('args').value = agent?.args ?? '';
  field('shell').value = agent?.shell && meta.shells[agent.shell] ? agent.shell : 'default';
  field('runAs').value = agent?.runAs ?? '';
  $('runas-row').hidden = !linux;
  field('folder').placeholder = linux ? '/home/me/projects/my-app' : 'D:\\Projects\\my-app';
  field('resume').checked = agent?.resume ?? true;
  field('autoStart').checked = agent?.autoStart ?? false;
  field('autoSwitch').checked = agent?.autoSwitch ?? true;
  editingAccount = accountChoiceOf(agent);
  $('account-select').innerHTML = '';
  $('account-select').dataset.html = '';
  $('agent-form-error').textContent = '';
  lookId = agent?.id ?? crypto.randomUUID();
  fillLook(resolveLook({ id: lookId, type: field('type').value, look: agent?.look }, meta.types), usesTypeAccent(agent?.look));
  if (!agent) randomizeLook();
  $('agent-dialog').showModal();
  ensurePreview();
  syncAgentForm();
}

// ---------- appearance editor ----------

let lookId = null;
let previewMood = 'working';
let preview = null;

$('look-accessory').innerHTML = Object.entries(ROBOT_ACCESSORIES).map(([k, label]) => `<option value="${k}">${label}</option>`).join('');
$('look-companion').innerHTML = Object.entries(COMPANIONS).map(([k, label]) => `<option value="${k}">${label}</option>`).join('');
const chip = (color, title) => `<button type="button" class="chip-color" data-color="${color}" title="${title}" style="--chip:${color}"></button>`;
$('accent-chips').innerHTML = ACCENTS.map((c) => chip(c, c)).join('');
$('body-chips').innerHTML = Object.entries(BODIES).map(([c, label]) => chip(c, label)).join('');

const pick = (list) => list[Math.floor(Math.random() * list.length)];

function fillLook(look, teamAccent) {
  for (const key of ['accent', 'body', 'accessory', 'companion']) field(key).value = look[key];
  field('teamAccent').checked = teamAccent;
}

function readLook() {
  return {
    ...(field('teamAccent').checked ? {} : { accent: field('accent').value }),
    body: field('body').value,
    accessory: field('accessory').value,
    companion: field('companion').value,
  };
}

function randomizeLook() {
  fillLook(
    {
      accent: pick(ACCENTS),
      body: pick(['#f3f6fb', '#f3f6fb', '#f3f6fb', ...Object.keys(BODIES)]),
      accessory: pick(Object.keys(ROBOT_ACCESSORIES)),
      companion: pick(['none', 'none', 'drone', 'duck']),
    },
    field('teamAccent').checked,
  );
}

function ensurePreview() {
  preview ??= new RobotPreview($('look-stage'));
}

function updatePreview() {
  if (!preview) return;
  const type = field('type').value;
  const color = meta.types[type]?.color ?? '#94a3b8';
  if (field('teamAccent').checked) field('accent').value = color;
  for (const [box, name] of [['accent-chips', 'accent'], ['body-chips', 'body']]) {
    const value = field(name).value.toLowerCase();
    for (const b of $(box).children) b.classList.toggle('active', b.dataset.color === value);
  }
  const look = resolveLook({ id: lookId, type, look: readLook() }, meta.types);
  preview.set(look, lookId, previewMood, typeIcon(type), color);
}

// colour chips: a click sets the colour (choosing an accent stops following the type colour)
for (const [box, name] of [['accent-chips', 'accent'], ['body-chips', 'body']]) {
  $(box).addEventListener('click', (e) => {
    const b = e.target.closest('[data-color]');
    if (!b) return;
    field(name).value = b.dataset.color;
    if (name === 'accent') field('teamAccent').checked = false;
    updatePreview();
  });
}
field('accent').addEventListener('input', () => (field('teamAccent').checked = false));

$('look-moods').addEventListener('click', (e) => {
  const button = e.target.closest('[data-mood]');
  if (!button) return;
  previewMood = button.dataset.mood;
  for (const b of $('look-moods').children) b.classList.toggle('active', b === button);
  updatePreview();
});

$('btn-randomize').addEventListener('click', () => {
  randomizeLook();
  updatePreview();
});

$('btn-look-reset').addEventListener('click', () => {
  fillLook(resolveLook({ id: lookId, type: field('type').value }, meta.types), true);
  updatePreview();
});

// The accounts of the chosen CLI; hidden for a CLI with one only, and for an agent that runs as another user.
let editingAccount = '';
function syncAccountField() {
  const cli = field('type').value;
  const list = accountsOf(cli);
  const select = $('account-select');
  const current = select.value || editingAccount;
  const show = list.length > 1 && !field('runAs').value.trim();
  $('account-row').hidden = !show;
  if (!show) return;
  // "Follow the default account" (@default) first, then the accounts to tie it to
  const html = accountOptionsHtml(cli);
  if (select.dataset.html !== html) {
    select.innerHTML = html;
    select.dataset.html = html;
  }
  select.value = [...select.options].some((o) => o.value === current) ? current : '@default';
}

function syncAgentForm() {
  syncAccountField();
  const type = meta.types[field('type').value];
  const custom = field('type').value === 'custom';
  $('command-label').textContent = custom ? 'Command' : 'Command override (optional)';
  field('command').placeholder = custom ? 'e.g. aider --model sonnet' : type.command;
  field('command').required = custom;
  $('resume-row').hidden = !type.resume;
  const none = field('type').value === 'none';
  field('autoStart').disabled = none;
  if (none) field('autoStart').checked = false;
  $('resume-flag').textContent = type.resume ? `(${type.resume}${type.resumeHint ? `, ${type.resumeHint}` : ''})` : '';
  const resume = type.resume && field('resume').checked ? type.resume : '';
  const cmd = [field('command').value.trim() || type.command, resume, field('args').value.trim()].filter(Boolean).join(' ');
  const shellKey = field('shell').value === 'default' ? meta.settings.defaultShell : field('shell').value;
  $('command-preview').textContent = `${meta.shells[shellKey]?.label ?? shellKey} > ${cmd || (none ? '(no CLI: choose one when starting)' : '(shell only)')}`;
  updatePreview();
}

form.addEventListener('input', syncAgentForm);
form.addEventListener('change', syncAgentForm);

$('btn-add').addEventListener('click', () => openAgentDialog());

$('btn-browse').addEventListener('click', async () => {
  const button = $('btn-browse');
  button.disabled = true;
  button.textContent = 'Choose in dialog...';
  try {
    const { path } = await api('POST', '/api/browse-folder', { initial: field('folder').value });
    if (path) field('folder').value = path;
    syncAgentForm();
  } catch (err) {
    $('agent-form-error').textContent = err.message;
  } finally {
    button.disabled = false;
    button.textContent = 'Browse...';
  }
});

form.addEventListener('submit', async (e) => {
  e.preventDefault();
  const body = {
    name: field('name').value,
    folder: field('folder').value,
    type: field('type').value,
    command: field('command').value,
    args: field('args').value,
    shell: field('shell').value,
    runAs: field('runAs').value.trim(),
    resume: field('resume').checked,
    autoStart: field('autoStart').checked,
    ...($('account-row').hidden ? {} : { account: $('account-select').value }),
    autoSwitch: field('autoSwitch').checked,
    look: readLook(),
  };
  $('agent-submit').disabled = true;
  try {
    const saved = editingId
      ? await api('PUT', `/api/agents/${encodeURIComponent(editingId)}`, body)
      : await api('POST', '/api/agents', body);
    $('agent-dialog').close();
    toast(editingId ? `Saved ${saved.name}` : `${saved.name} joined the office`, 'ok');
    selectedId = saved.id;
  } catch (err) {
    $('agent-form-error').textContent = err.message;
  } finally {
    $('agent-submit').disabled = false;
  }
});

// ---------- settings ----------

$('btn-settings').addEventListener('click', async () => {
  meta = await api('GET', '/api/meta');
  office.setTypes(meta.types);
  $('shell-options').innerHTML = Object.entries(meta.shells)
    .map(([key, s]) => {
      const found = meta.availableShells[key];
      return `
        <label class="shell-option ${found ? '' : 'unavailable'}">
          <input type="radio" name="defaultShell" value="${key}" ${meta.settings.defaultShell === key ? 'checked' : ''} ${found ? '' : 'disabled'} />
          <span><b>${escapeHtml(s.label)}</b><small>${found ? escapeHtml(found.path) : `not found on ${machine}`}</small></span>
        </label>`;
    })
    .join('');

  $('theme-select').innerHTML = Object.entries(THEMES)
    .map(([key, t]) => `<option value="${key}" ${meta.settings.terminalTheme === key ? 'selected' : ''}>${escapeHtml(t.label)}</option>`)
    .join('');
  const promptHints = {
    neximus: linux
      ? 'Coloured powerline segments in bash: agent, folder, git branch, exit code. Nothing to install. (zsh and fish keep their own prompt.)'
      : 'Coloured powerline segments: agent, folder, git branch, duration, exit code. Nothing to install.',
    ohmyposh: meta.ohMyPosh ? meta.ohMyPosh : linux ? 'Not installed. See https://ohmyposh.dev/docs/installation/linux' : 'Not installed. Install with:  winget install JanDeDobbeleer.OhMyPosh',
    profile: linux ? 'Whatever prompt your own shell profile (~/.bashrc, ...) sets up.' : 'Whatever prompt your PowerShell profile sets up (default: "PS C:\\path>").',
  };
  $('prompt-options').innerHTML = Object.entries(meta.promptStyles)
    .map(([key, label]) => {
      const unavailable = key === 'ohmyposh' && !meta.ohMyPosh;
      return `
        <label class="shell-option ${unavailable ? 'unavailable' : ''}">
          <input type="radio" name="promptStyle" value="${key}" ${meta.settings.promptStyle === key ? 'checked' : ''} ${unavailable ? 'disabled' : ''} />
          <span><b>${escapeHtml(label)}</b><small>${escapeHtml(promptHints[key])}</small></span>
        </label>`;
    })
    .join('');
  // the terminal font: the known ones (marked when this device lacks them), or a name typed in
  const fontKey = meta.settings.terminalFont || 'jetbrains';
  const custom = !TERMINAL_FONTS[fontKey];
  $('term-font-select').innerHTML =
    Object.entries(TERMINAL_FONTS)
      .map(([key, f]) => `<option value="${key}" ${!custom && key === fontKey ? 'selected' : ''}>${escapeHtml(f.label)}${key === 'jetbrains' || fontInstalled(f.family) ? '' : ' (not on this device)'}</option>`)
      .join('') + `<option value="custom" ${custom ? 'selected' : ''}>Other (type a name)…</option>`;
  $('term-font-custom').value = custom ? fontKey : '';
  const size = meta.settings.terminalFontSize || 14;
  $('term-size-select').innerHTML = TERMINAL_FONT_SIZES.map((n) => `<option value="${n}" ${n === size ? 'selected' : ''}>${n} px</option>`).join('');
  const terms = meta.desktopTerminals ?? { installed: [], auto: null };
  $('desktop-terminal-select').innerHTML =
    `<option value="">Automatic${terms.auto ? ` (${escapeHtml(terms.auto.label)})` : ' (none found)'}</option>` +
    terms.installed.map((t) => `<option value="${t.key}" ${t.key === meta.settings.desktopTerminal ? 'selected' : ''}>${escapeHtml(t.label)}</option>`).join('');
  $('settings-form').elements.namedItem('ohMyPoshConfig').value = meta.settings.ohMyPoshConfig ?? '';
  syncTerminalSettings();
  renderSudoBox();
  renderClis();
  api('GET', '/api/clis?refresh=1').then(setClis, () => {});
  $('about-version').textContent = meta.version ? `v${meta.version}` : '';
  renderVersion();
  $('settings-form-error').textContent = '';
  $('settings-dialog').showModal();
});

// ---------- Settings > Version: this server's build (/api/meta build) and, in the Android app, the app's ----------
function versionRows() {
  const rows = (meta.build ?? []).map((r) => [r.label, r.value]);
  if (!rows.length && meta.version) rows.push(['Version', meta.version]);
  const app = window.NEXIMUS_APP;
  if (app?.platform === 'android') rows.push(['Android app', `${app.version ?? '?'} (${app.versionCode ?? '?'})`]);
  if (meta.android?.version) rows.push(['APK on server', `${meta.android.version} (${meta.android.versionCode})`]);
  return rows;
}
function renderVersion() {
  $('version-list').innerHTML = versionRows().map(([k, v]) => `<dt>${escapeHtml(k)}</dt><dd>${escapeHtml(String(v))}</dd>`).join('');
}
$('btn-version-copy').addEventListener('click', async () => {
  const text = 'Neximus Agent Coder\n' + versionRows().map(([k, v]) => `${k}: ${v}`).join('\n') + '\n';
  try {
    await navigator.clipboard.writeText(text);
    toast('Version details copied');
  } catch {
    toast('Could not copy: the browser refused the clipboard');
  }
});

$('btn-backup').addEventListener('click', () => openBackup());

// ---------- Appearance: Light / Dark / System, per device (appearance.js) ----------
const THEME_ICONS = { light: 'i-sun', dark: 'i-moon', system: 'i-system' };
function renderThemeControls() {
  const mode = themeMode();
  const label = mode === 'system' ? `System (${resolvedTheme()})` : MODE_LABELS[mode];
  const btn = $('btn-theme');
  btn.querySelector('use').setAttribute('href', `#${THEME_ICONS[mode]}`);
  btn.querySelector('span').textContent = `Theme: ${label}`;
  btn.dataset.title = `Theme: ${label}`;
  btn.title = `Theme: ${label}. Click to switch Light, Dark, System`;
  for (const b of $('ui-theme-seg').querySelectorAll('button')) b.setAttribute('aria-checked', String(b.dataset.mode === mode));
  if (document.querySelector('#settings-dialog[open]')) syncTerminalSettings();
}
$('btn-theme').addEventListener('click', () => {
  cycleThemeMode();
  toast(`Theme: ${themeMode() === 'system' ? `System (${resolvedTheme()} now)` : MODE_LABELS[themeMode()]}`, 'ok');
});
$('ui-theme-seg').addEventListener('click', (e) => {
  const b = e.target.closest('button[data-mode]');
  if (b) setThemeMode(b.dataset.mode);
});
onThemeChange(renderThemeControls);
renderThemeControls();

// Linux: the sudo password the Neximus server holds in memory for the menus that need root
function renderSudoBox() {
  const st = localStatus();
  $('sudo-box').hidden = !linux || st.root || !st.hasSudo;
  $('sudo-box-text').textContent = st.sudoTyped
    ? `The sudo password of ${st.user} is in the Neximus server's memory, for the menus that need root. It is never saved.`
    : `Menus that need root on this machine (Services, Cron Jobs, Firewall, Files as root, Docker) ask for the sudo password of ${st.user} when they need it.`;
  $('btn-sudo').textContent = st.sudoTyped ? 'Forget it' : 'Type it now';
}
onLocalStatus(renderSudoBox);
$('btn-sudo').addEventListener('click', async () => {
  try {
    if (localStatus().sudoTyped) setLocalStatus(await api('POST', '/api/local/sudo/forget'));
    else await askLocalSudo(`Type the sudo password of ${localStatus().user}.`);
  } catch (err) {
    $('settings-form-error').textContent = err.message;
  }
});

function syncTerminalSettings() {
  const form = $('settings-form');
  const themeKey = form.elements.namedItem('terminalTheme').value;
  const t = themeFor(themeKey);
  const segments = [['#d97757', '#16181f', '\u25C6 agent'], ['#3b82f6', '#f8fafc', linux ? '~/projects/app' : '~\\Projects\\app'], ['#facc15', '#16181f', 'main']];
  const powerlineHtml = segments
    .map(([bg, fg, text], i) => `<span style="background:${bg};color:${fg}">${text}</span><b style="color:${bg};background:${segments[i + 1]?.[0] ?? 'transparent'}"></b>`)
    .join('');
  const preview = $('theme-preview');
  preview.style.background = t.background;
  preview.style.color = t.foreground;
  preview.innerHTML =
    `<div class="sw">${swatches(themeKey).map((c) => `<i style="background:${c}"></i>`).join('')}</div>` +
    `<div class="pl">${powerlineHtml}</div>` +
    `<div><span style="color:${t.green}">\u276F</span> claude <span style="color:${t.cyan}">--continue</span></div>`;
  $('omp-config-row').hidden = form.elements.namedItem('promptStyle')?.value !== 'ohmyposh';
  // the preview in the chosen font and size
  const fontChoice = termFontChoice(form);
  const family = fontFamilyOf(fontChoice);
  preview.style.fontFamily = family;
  preview.style.fontSize = `${form.elements.namedItem('terminalFontSize')?.value || 14}px`;
  $('term-font-custom-row').hidden = form.elements.namedItem('terminalFont')?.value !== 'custom';
  $('term-font-note').textContent =
    fontChoice && fontChoice !== 'jetbrains' && !fontInstalled(family)
      ? 'This device does not have that font: its terminals use the built-in JetBrains Mono. The font applies on every device that has it.'
      : 'Applies to every terminal right away. A device without the font uses the built-in JetBrains Mono.';
}

function termFontChoice(form) {
  const picked = form.elements.namedItem('terminalFont')?.value;
  return picked === 'custom' ? form.elements.namedItem('terminalFontCustom')?.value.trim() || 'jetbrains' : picked;
}

$('settings-form').addEventListener('change', syncTerminalSettings);
$('term-font-custom').addEventListener('input', syncTerminalSettings);

$('settings-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const value = (name) => e.target.elements.namedItem(name)?.value;
  try {
    meta.settings = await api('PUT', '/api/settings', {
      defaultShell: value('defaultShell'),
      terminalTheme: value('terminalTheme'),
      promptStyle: value('promptStyle'),
      ohMyPoshConfig: value('ohMyPoshConfig'),
      terminalFont: termFontChoice(e.target),
      terminalFontSize: Number(value('terminalFontSize')),
      desktopTerminal: value('desktopTerminal'),
    });
    setTerminalFont(meta.settings);
    $('settings-dialog').close();
    drawer?.term.setTheme(meta.settings.terminalTheme);
    setSshTheme(meta.settings.terminalTheme);
    konsoleMenu.setTheme();
    dockerMenu.setTheme(meta.settings.terminalTheme);
    podmanMenu.setTheme(meta.settings.terminalTheme);
    toast('Settings saved. Prompt changes apply to agents started from now on.', 'ok');
    render();
  } catch (err) {
    $('settings-form-error').textContent = err.message;
  }
});

let shutdownArmed = null;
$('btn-shutdown').addEventListener('click', async () => {
  const button = $('btn-shutdown');
  if (!shutdownArmed) {
    button.textContent = 'Click again to stop everything';
    button.classList.add('confirm');
    shutdownArmed = setTimeout(() => {
      shutdownArmed = null;
      button.textContent = 'Shut down server';
      button.classList.remove('confirm');
    }, 3000);
    return;
  }
  clearTimeout(shutdownArmed);
  shutdownArmed = null;
  try {
    await api('POST', '/api/shutdown');
    $('settings-dialog').close();
    toast(`Server stopped. All agents and SSH sessions were stopped. ${linux ? 'Start it again with "systemctl --user start neximus" (or "npm start").' : 'Run start.cmd or "npm start" to start it again.'}`, 'ok');
  } catch (err) {
    $('settings-form-error').textContent = err.message;
  }
});

for (const button of document.querySelectorAll('[data-close]')) {
  button.addEventListener('click', () => button.closest('dialog').close());
}
