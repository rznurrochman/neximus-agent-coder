import { api } from './api.js';
import { ask, confirmHostKey } from './files.js';
import { escapeHtml, toast } from './ui.js';
import { upgradeTextarea } from './editor/code-editor.js';
import { agentName, flowAgentMenu, initPublishAgent, openPreview, openPublishAgent, setAgentWork } from './publish-agent.js';

// The Publish menu: flows of nodes in an n8n-style canvas (Flows Studio). Triggers start a flow, deploy and
// action nodes run one after another along the wires, ✓ / ✗ outputs pick the next node.

const $ = (id) => document.getElementById(id);
const NODE_W = 210;
const NODE_H = 66;
const GRID = 10;
const GROUPS = { trigger: 'Triggers', deploy: 'Deploy', action: 'Actions', logic: 'Logic' };
const PORT_COLORS = { success: '#4ade80', error: '#f87171', true: '#4ade80', false: '#facc15' };
const PORT_LABELS = { success: '✓', error: '✗', true: 'true', false: 'false' };
const STATE_LABELS = { running: 'running', success: 'succeeded', failed: 'failed', cancelled: 'cancelled', skipped: 'skipped', idle: 'not run' };
const CRON_PRESETS = [
  ['*/5 * * * *', 'Every 5 minutes'],
  ['*/15 * * * *', 'Every 15 minutes'],
  ['0 * * * *', 'Every hour'],
  ['0 2 * * *', 'Every day at 02:00'],
  ['0 2 * * 1-5', 'Weekdays at 02:00'],
  ['0 3 * * 0', 'Sundays at 03:00'],
];

function recall(key) {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function remember(key, value) {
  try {
    if (value == null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // storage unavailable
  }
}

let types = {};
let servers = [];
let state = { flows: [], running: [] };
let visible = false;
let query = '';
let flowId = recall('neximus.flow');
let flow = null; // the open flow (edited here, saved to the server shortly after each change)
let saveTimer = null;
let saving = null;
let dirty = false;
let selected = new Set(); // node ids
let selectedEdge = null;
let cam = { x: 0, y: 0, k: 1 };
let inspectorTab = 'settings';
let runView = null; // { id, run (with logs), live }
let runs = [];
let runsOpen = recall('neximus.flowRuns') === '1';
let pollTimer = null;
let lastField = null; // the text field variables are inserted into
let undoStack = [];
let redoStack = [];
const finishedSeen = new Set();

const typeOf = (node) => types[node?.type] ?? { label: node?.type, outputs: ['success'], fields: [], color: '#94a3b8', icon: '?' };
const nodeById = (id) => flow?.nodes.find((n) => n.id === id);
const sshServers = () => servers.filter((s) => (s.protocol ?? 'ssh') === 'ssh');
const summaryOf = (id) => state.flows.find((f) => f.id === id);
const liveRunOf = (id) => state.running.find((r) => r.flowId === id);

export async function initPublish() {
  try {
    types = (await api('GET', '/api/publish/meta')).nodeTypes;
  } catch (err) {
    toast(`Publish: ${err.message}`, 'error');
  }
  buildPalette();
  addWebControls();
  initPublishAgent({ openFlow: (id, opts) => openFlowFrom(id, opts), visible: () => visible });
  // the state at once (the live updates come with /ws/events; see pollState for a server that sends none)
  if (!lastEvent) refreshState();
}

// What the web version adds to the page (index.html is shared): Test (dry run) and the agent chip in the flow's
// bar, "With an agent" beside Import, and "Ask it…" in the import dialog.
function addWebControls() {
  const run = $('flow-run');
  if (run && !$('flow-test')) {
    run.insertAdjacentHTML(
      'beforebegin',
      `<button class="btn small flow-agent-chip" id="flow-agent" hidden title="The agent that wrote this flow"><span id="flow-agent-name"></span> ▾</button>
       <button class="btn small" id="flow-test" title="Test (dry run): every node checks what it needs (server, folders, programs, rsync --dry-run); nothing is changed">Test</button>`,
    );
    $('flow-test').addEventListener('click', testFlow);
    $('flow-agent').addEventListener('click', (e) => {
      if (!flow?.agentId) return;
      const r = e.currentTarget.getBoundingClientRect();
      flowAgentMenu(r.left, r.bottom + 4, flow, setAutoFix);
    });
  }
  const imp = $('btn-import-flow');
  if (imp && !$('btn-agent-flow')) {
    imp.insertAdjacentHTML('beforebegin', '<button class="btn publish-only" id="btn-agent-flow" title="Publish with the agent: an agent writes a flow for its project, you check it with a dry run">With an agent</button>');
    $('btn-agent-flow').addEventListener('click', () => openPublishAgent());
  }
  const row = document.querySelector('#flow-import-dialog .fi-agent .input-row');
  if (row && !$('flow-import-ask')) {
    $('flow-import-load').insertAdjacentHTML('afterend', '<button type="button" class="btn small primary" id="flow-import-ask" title="Answer a few questions; the agent writes the flow and you see a preview with a dry run">Ask it…</button>');
    $('flow-import-ask').addEventListener('click', () => {
      const id = $('flow-import-agent').value;
      $('flow-import-dialog').close();
      openPublishAgent(id || null);
    });
  }
}

let lastEvent = 0; // when /ws/events last sent the publish state
let statePoll = null;

async function refreshState() {
  try {
    setPublishState(await api('GET', '/api/publish/state'), true);
  } catch {
    // shown on the next try
  }
}

// A server whose /ws/events does not send "publish": the state is asked for every 2 s while the menu is shown.
function pollState() {
  clearInterval(statePoll);
  statePoll = setInterval(() => {
    if (!visible) return clearInterval(statePoll);
    if (Date.now() - lastEvent > 5000 && !document.hidden) refreshState();
  }, 2000);
}

async function testFlow() {
  if (!flow) return;
  askNotifications();
  try {
    await flushSave();
    const run = await api('POST', `/api/publish/flows/${encodeURIComponent(flow.id)}/test`);
    runView = { id: run.id, run: { ...run, nodes: Object.fromEntries(flow.nodes.map((n) => [n.id, { state: 'idle', log: '' }])) }, live: true, dry: true };
    if (selected.size === 1) inspectorTab = 'output';
    pollRun();
    render();
    if (runsOpen) loadRuns();
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function setAutoFix(on) {
  if (!flow) return;
  try {
    await flushSave();
    const saved = await api('PUT', `/api/publish/flows/${encodeURIComponent(flow.id)}`, { autoFix: on });
    flow.autoFix = saved.autoFix;
    toast(on ? 'The agent fixes failed runs of this flow (at most 3 times in a row)' : 'Failed runs are no longer sent to the agent', 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

// A flow saved elsewhere (the agent's preview): shown, read again when it is the open one.
async function openFlowFrom(id, { reload = false } = {}) {
  if (reload && flow?.id === id) {
    clearTimeout(saveTimer);
    dirty = false;
    flow = null;
  }
  await refreshState();
  await openFlow(id);
}

// ----- notifications of Notify nodes: the browser's, when it allows them, and a toast -----

const pageSince = Date.now();
const noticesSeen = new Set();

function askNotifications() {
  if (!('Notification' in window) || Notification.permission !== 'default') return;
  // only when a flow notifies (the browser asks once)
  if (flow?.nodes.some((n) => n.type === 'notify.desktop')) Notification.requestPermission().catch(() => {});
}

function showNotices(list = []) {
  for (const n of list) {
    if (noticesSeen.has(n.id)) continue;
    noticesSeen.add(n.id);
    if (n.at < pageSince) continue;
    toast(`${n.title}${n.message ? `: ${n.message}` : ''}`, 'ok');
    try {
      if ('Notification' in window && Notification.permission === 'granted') new Notification(n.title || 'Neximus', { body: n.message, tag: n.id });
    } catch {
      // (a browser that only allows notifications from a service worker)
    }
  }
}

export function setPublishServers(list) {
  servers = list;
  if (visible && flow) renderInspector();
}

export function setPublishState(next, polled = false) {
  if (!polled) lastEvent = Date.now();
  state = { flows: next?.flows ?? [], running: next?.running ?? [], agents: next?.agents ?? {}, notices: next?.notices ?? [] };
  setAgentWork(state.agents);
  showNotices(state.notices);
  renderBadge();
  renderFlowList();
  if (flowId && !summaryOf(flowId) && flow) closeFlow();
  if (!flow) return renderEmpty();
  const live = liveRunOf(flow.id);
  // follow a run of the open flow as soon as it starts (Run button, schedule or file change)
  if (live && runView?.id !== live.id) {
    runView = { id: live.id, run: { ...live, nodes: Object.fromEntries(Object.entries(live.nodes).map(([k, v]) => [k, { ...v, log: '' }])) }, live: true };
    pollRun();
  } else if (live && runView?.id === live.id) {
    for (const [id, n] of Object.entries(live.nodes)) runView.run.nodes[id] = { ...runView.run.nodes[id], ...n };
    runView.run.state = live.state;
  } else if (runView?.live && !live && !runView.dry) {
    runView.live = false;
    pollRun(); // the final state and logs
    loadRuns();
  }
  const summary = summaryOf(flow.id);
  const finished = summary?.lastRun;
  if (finished && !finishedSeen.has(finished.id) && finished.endedAt) {
    finishedSeen.add(finished.id);
    if (runView?.id === finished.id && Date.now() - finished.endedAt < 15000) {
      toast(`${flow.name}: ${finished.state === 'success' ? 'published' : finished.state}${finished.error ? ` - ${finished.error}` : ''}`, finished.state === 'success' ? 'ok' : 'error');
    }
  }
  renderToolbar();
  renderNodes();
  if (inspectorTab === 'output') renderInspector();
}

export function showPublish() {
  visible = true;
  pollState();
  if (!flow && flowId) openFlow(flowId);
  render();
}

export function hidePublish() {
  visible = false;
  flushSave();
}

export function focusFlowSearch() {
  $('flow-search').focus();
  $('flow-search').select();
}

// ---------- flows ----------

async function openFlow(id) {
  await flushSave();
  try {
    const data = await api('GET', `/api/publish/flows/${encodeURIComponent(id)}`);
    flow = data;
    flowId = id;
    remember('neximus.flow', id);
    selected = new Set();
    selectedEdge = null;
    undoStack = [];
    redoStack = [];
    runView = null;
    for (const r of [summaryOf(id)?.lastRun].filter(Boolean)) finishedSeen.add(r.id);
    const saved = JSON.parse(recall(`neximus.flowCam.${id}`) || 'null');
    if (saved && Number.isFinite(saved.k)) cam = saved;
    else requestAnimationFrame(fitView);
    const live = liveRunOf(id);
    const last = summaryOf(id)?.lastRun;
    if (live || last) showRun((live ?? last).id, { quiet: true });
    loadRuns();
    render();
  } catch (err) {
    toast(err.message, 'error');
    closeFlow();
  }
}

function closeFlow() {
  flow = null;
  flowId = null;
  remember('neximus.flow', null);
  runView = null;
  render();
}

async function createFlow() {
  const r = await ask({ title: 'New flow', input: { label: 'Name', value: 'Publish my app' }, buttons: [{ label: 'Create', value: 'ok', kind: 'primary' }] });
  if (!r?.value.trim()) return;
  try {
    const created = await api('POST', '/api/publish/flows', { name: r.value.trim() });
    state.flows = [...state.flows.filter((f) => f.id !== created.id), { id: created.id, name: created.name, active: false, nodeCount: 1, triggers: [], running: null, lastRun: null }];
    await openFlow(created.id);
    inspectorTab = 'settings';
    openPalette({ after: created.nodes[0]?.id });
  } catch (err) {
    toast(err.message, 'error');
  }
}

function markDirty() {
  dirty = true;
  renderSaveState();
  clearTimeout(saveTimer);
  saveTimer = setTimeout(flushSave, 700);
}

async function flushSave() {
  clearTimeout(saveTimer);
  saveTimer = null;
  if (saving) await saving;
  if (!dirty || !flow) return;
  dirty = false;
  const body = { name: flow.name, active: flow.active, nodes: flow.nodes, edges: flow.edges };
  const id = flow.id;
  renderSaveState('saving');
  saving = api('PUT', `/api/publish/flows/${encodeURIComponent(id)}`, body)
    .then((saved) => {
      if (flow?.id !== id) return;
      // the server keeps node names unique and drops wires it cannot use
      let changed = false;
      for (const n of saved.nodes) {
        const local = nodeById(n.id);
        if (local && local.name !== n.name) {
          local.name = n.name;
          changed = true;
        }
      }
      if (saved.edges.length !== flow.edges.length) {
        flow.edges = saved.edges;
        changed = true;
      }
      if (changed) {
        renderNodes();
        if (document.activeElement?.dataset?.field !== 'name') renderInspector();
      }
    })
    .catch((err) => {
      dirty = true;
      toast(`Could not save the flow: ${err.message}`, 'error');
    })
    .finally(() => {
      saving = null;
      renderSaveState();
    });
  await saving;
}

// ---------- undo ----------

function snapshot() {
  undoStack.push(JSON.stringify({ nodes: flow.nodes, edges: flow.edges }));
  if (undoStack.length > 60) undoStack.shift();
  redoStack = [];
}

function restore(from, to) {
  if (!flow || !from.length) return;
  to.push(JSON.stringify({ nodes: flow.nodes, edges: flow.edges }));
  const s = JSON.parse(from.pop());
  flow.nodes = s.nodes;
  flow.edges = s.edges;
  selected = new Set([...selected].filter((id) => nodeById(id)));
  selectedEdge = null;
  markDirty();
  renderNodes();
  renderInspector();
}

// ---------- rendering ----------

function render() {
  renderFlowList();
  renderEmpty();
  if (!flow) return;
  renderToolbar();
  applyCamera();
  renderNodes();
  renderInspector();
  renderRuns();
}

function renderBadge() {
  const running = state.running.length;
  $('publish-live-count').textContent = running ? `${running}▶` : '';
  $('publish-live-count').title = running ? `${running} flow${running > 1 ? 's' : ''} running` : '';
}

const ago = (ms) => {
  if (!ms) return '';
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return `${Math.floor(s / 86400)} days ago`;
};

const duration = (a, b) => {
  if (!a) return '';
  const s = Math.max(0, Math.round(((b ?? Date.now()) - a) / 1000));
  return s >= 60 ? `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, '0')}s` : `${s}s`;
};

const RUN_COLORS = { running: '#60a5fa', success: '#4ade80', failed: '#f87171', cancelled: '#9ca3af' };
const runMood = (s) => ({ running: 'working', success: 'idle', failed: 'crashed', cancelled: 'off' })[s] ?? 'off';
const TRIGGER_ICONS = { 'trigger.manual': '▶', 'trigger.schedule': '⏱', 'trigger.watch': '👁' };

function renderFlowList() {
  const list = $('flow-list');
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  const shown = state.flows.filter((f) => terms.every((t) => f.name.toLowerCase().includes(t))).sort((a, b) => a.name.localeCompare(b.name));
  $('flow-count').textContent = state.flows.length ? String(state.flows.length) : '';
  if (!state.flows.length) {
    list.innerHTML = '<div class="empty">No flows yet.<br />Click <b>+ New flow</b> to build your first publish pipeline.</div>';
    return;
  }
  list.innerHTML = shown
    .map((f) => {
      const run = f.running ?? f.lastRun;
      const color = run ? RUN_COLORS[run.state] : '#9ca3af';
      const label = f.running ? `running · ${duration(f.running.startedAt)}` : run ? `${run.state} · ${ago(run.endedAt ?? run.startedAt)}` : 'never run';
      return `
      <div class="agent-card flow-card ${f.id === flowId ? 'selected' : ''}" data-id="${f.id}" data-mood="${f.running ? 'working' : 'off'}" style="--c:${f.active ? '#f97316' : '#64748b'}">
        <div class="row">
          <span class="type-dot"></span>
          <span class="name ellipsis" title="${escapeHtml(f.name)}">${escapeHtml(f.name)}</span>
          <span class="pill ${f.active ? 'on' : ''}">${f.active ? 'active' : 'inactive'}</span>
        </div>
        <div class="row">
          <span class="flow-triggers" title="Triggers">${f.triggers.map((t) => `<i title="${escapeHtml(types[t]?.label ?? t)}">${TRIGGER_ICONS[t] ?? '•'}</i>`).join('') || '<span class="muted">no trigger</span>'}</span>
          <span class="muted">${f.nodeCount} node${f.nodeCount === 1 ? '' : 's'}</span>
          <span class="spacer"></span>
          <span class="status-text" data-mood="${runMood(run?.state)}" style="color:${color}">${escapeHtml(label)}</span>
        </div>
        ${f.watchError ? `<div class="form-error small">${escapeHtml(f.watchError)}</div>` : ''}
      </div>`;
    })
    .join('');
}

function renderEmpty() {
  const none = !flow;
  $('studio').classList.toggle('no-flow', none);
  $('canvas-empty').hidden = !none;
  if (none) {
    $('canvas-nodes').innerHTML = '';
    $('canvas-wires').innerHTML = '';
    $('inspector').hidden = true;
    $('runs-panel').hidden = true;
  }
}

function renderToolbar() {
  const name = $('flow-name');
  if (document.activeElement !== name) name.value = flow.name;
  $('flow-active').checked = flow.active;
  $('flow-active-label').textContent = flow.active ? 'Active' : 'Inactive';
  const live = liveRunOf(flow.id);
  const run = $('flow-run');
  run.innerHTML = live ? '■ Stop' : '▶ Run';
  run.classList.toggle('danger', Boolean(live));
  run.classList.toggle('primary', !live);
  run.title = live ? 'Cancel the running flow' : 'Run the flow from its Manual trigger';
  $('flow-runs-toggle').classList.toggle('active', runsOpen);
  const testing = runView?.dry && runView.live;
  if ($('flow-test')) {
    $('flow-test').disabled = Boolean(live) || testing;
    $('flow-test').textContent = testing ? 'Testing…' : 'Test';
  }
  if ($('flow-agent')) {
    $('flow-agent').hidden = !flow.agentId;
    $('flow-agent-name').textContent = flow.agentId ? `🤖 ${agentName(flow.agentId) ?? 'Agent'}` : '';
  }
  $('flow-undo').disabled = !undoStack.length;
  $('flow-redo').disabled = !redoStack.length;
  renderSaveState();
  renderRunBanner();
}

function renderSaveState(mode) {
  $('flow-save-state').textContent = mode === 'saving' || saving ? 'saving...' : dirty ? 'unsaved' : flow ? 'saved' : '';
}

function renderRunBanner() {
  const banner = $('run-banner');
  const run = runView?.run;
  banner.hidden = !run;
  if (!run) return;
  const color = RUN_COLORS[run.state] ?? '#9ca3af';
  const when = new Date(run.startedAt).toLocaleString();
  banner.style.setProperty('--c', color);
  banner.innerHTML = `
    <span class="status-text" data-mood="${runMood(run.state)}" style="color:${color}">${escapeHtml(run.state === 'running' ? 'running' : run.state)}</span>
    <span>${escapeHtml(run.trigger?.type === 'manual' ? 'Manual run' : run.trigger?.type === 'schedule' ? 'Scheduled run' : run.trigger?.type === 'dry-run' ? 'Dry run (Test): nothing was changed' : 'File change run')} · ${escapeHtml(when)} · ${duration(run.startedAt, run.endedAt)}${run.release ?? run.vars?.release?.name ? ` · release ${escapeHtml(run.release ?? run.vars.release.name)}` : ''}</span>
    ${run.error ? `<span class="terr ellipsis" title="${escapeHtml(run.error)}">${escapeHtml(run.error)}</span>` : run.handled ? '<span class="muted">a failure was handled by a ✗ wire</span>' : ''}
    <span class="spacer"></span>
    <button class="btn tiny" data-banner-close title="Hide the run results on the canvas">Hide</button>`;
}

// ----- canvas -----

function applyCamera() {
  $('canvas-world').style.transform = `translate(${cam.x}px, ${cam.y}px) scale(${cam.k})`;
  $('canvas').style.backgroundSize = `${20 * cam.k}px ${20 * cam.k}px`;
  $('canvas').style.backgroundPosition = `${cam.x}px ${cam.y}px`;
  $('zoom-level').textContent = `${Math.round(cam.k * 100)}%`;
  if (flow) remember(`neximus.flowCam.${flow.id}`, JSON.stringify(cam));
}

const portY = (type, port) => (NODE_H * (type.outputs.indexOf(port) + 1)) / (type.outputs.length + 1);

function nodeState(id) {
  return runView?.run?.nodes?.[id]?.state ?? null;
}

function renderNodes() {
  if (!flow) return;
  $('canvas-nodes').innerHTML = flow.nodes
    .map((n) => {
      const t = typeOf(n);
      const st = nodeState(n.id);
      const trigger = t.group === 'trigger';
      const outs = t.outputs
        .map(
          (p) => `<div class="fport" data-port="${p}" style="top:${portY(t, p)}px;--pc:${PORT_COLORS[p]}" title="${p === 'error' ? 'On failure' : p === 'success' ? (trigger ? 'Start' : 'On success') : `If ${p}`}: drag to a node"><i></i>${t.outputs.length > 1 ? `<span>${PORT_LABELS[p]}</span>` : ''}</div>`,
        )
        .join('');
      return `
      <div class="fnode ${selected.has(n.id) ? 'selected' : ''} ${n.disabled ? 'disabled' : ''} ${trigger ? 'trigger' : ''}" data-id="${n.id}" data-state="${st ?? ''}" style="left:${n.x}px;top:${n.y}px;--c:${t.color}" title="${escapeHtml(t.description ?? '')}">
        ${trigger ? '' : '<div class="fport-in" data-in></div>'}
        <div class="fnode-icon">${escapeHtml(t.icon)}</div>
        <div class="fnode-body"><b class="ellipsis">${escapeHtml(n.name)}</b><span class="ellipsis">${escapeHtml(t.label)}${n.disabled ? ' · disabled' : ''}</span></div>
        ${st && st !== 'idle' ? `<div class="fnode-badge" data-state="${st}" title="${STATE_LABELS[st] ?? st}">${{ running: '', success: '✓', failed: '!', cancelled: '–', skipped: '»' }[st] ?? ''}</div>` : ''}
        ${outs}
      </div>`;
    })
    .join('');
  renderWires();
  $('canvas-hint').hidden = flow.nodes.length > 2;
}

function wirePath(x1, y1, x2, y2) {
  const dx = Math.max(60, Math.abs(x2 - x1) / 2);
  return `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
}

function edgeEnds(e) {
  const a = nodeById(e.from);
  const b = nodeById(e.to);
  if (!a || !b) return null;
  return { x1: a.x + NODE_W, y1: a.y + portY(typeOf(a), e.port), x2: b.x, y2: b.y + NODE_H / 2 };
}

function renderWires(temp = null) {
  if (!flow) return;
  const ran = (e) => {
    const st = runView?.run?.nodes;
    return st && st[e.from] && st[e.to] && st[e.to].state !== 'idle' && st[e.from].state !== 'idle';
  };
  const paths = flow.edges
    .map((e) => {
      const p = edgeEnds(e);
      if (!p) return '';
      const d = wirePath(p.x1, p.y1, p.x2, p.y2);
      const mx = (p.x1 + p.x2) / 2;
      const my = (p.y1 + p.y2) / 2;
      return `<g class="wire ${selectedEdge === e.id ? 'selected' : ''} ${ran(e) ? 'ran' : ''}" data-edge="${e.id}" style="--wc:${PORT_COLORS[e.port] ?? '#94a3b8'}">
        <path class="wire-hit" d="${d}" />
        <path class="wire-line" d="${d}" />
        <g class="wire-del" transform="translate(${mx} ${my})" data-edge-del="${e.id}"><circle r="9" /><text y="4">×</text></g>
      </g>`;
    })
    .join('');
  const tempPath = temp ? `<path class="wire-temp" d="${wirePath(temp.x1, temp.y1, temp.x2, temp.y2)}" style="--wc:${PORT_COLORS[temp.port]}" />` : '';
  $('canvas-wires').innerHTML = paths + tempPath;
}

function screenToWorld(clientX, clientY) {
  const r = $('canvas').getBoundingClientRect();
  return { x: (clientX - r.left - cam.x) / cam.k, y: (clientY - r.top - cam.y) / cam.k };
}

function viewCenter() {
  const r = $('canvas').getBoundingClientRect();
  return screenToWorld(r.left + r.width / 2, r.top + r.height / 2);
}

function fitView() {
  if (!flow) return;
  const r = $('canvas').getBoundingClientRect();
  if (!r.width) return;
  if (!flow.nodes.length) {
    cam = { x: r.width / 2 - NODE_W / 2, y: r.height / 2 - NODE_H / 2, k: 1 };
    return applyCamera();
  }
  const xs = flow.nodes.map((n) => n.x);
  const ys = flow.nodes.map((n) => n.y);
  const minX = Math.min(...xs) - 60;
  const minY = Math.min(...ys) - 60;
  const maxX = Math.max(...xs) + NODE_W + 60;
  const maxY = Math.max(...ys) + NODE_H + 60;
  const k = Math.min(1.15, Math.max(0.3, Math.min(r.width / (maxX - minX), r.height / (maxY - minY))));
  cam = { k, x: (r.width - (maxX - minX) * k) / 2 - minX * k, y: (r.height - (maxY - minY) * k) / 2 - minY * k };
  applyCamera();
}

function zoomAt(clientX, clientY, factor) {
  const r = $('canvas').getBoundingClientRect();
  const k = Math.min(2, Math.max(0.25, cam.k * factor));
  const px = clientX - r.left;
  const py = clientY - r.top;
  cam = { k, x: px - ((px - cam.x) / cam.k) * k, y: py - ((py - cam.y) / cam.k) * k };
  applyCamera();
}

// ----- pointer interactions: select, drag nodes, pan, draw wires -----

let gesture = null;
const canvas = $('canvas');

canvas.addEventListener('pointerdown', (e) => {
  if (!flow || e.button === 2) return;
  canvas.focus({ preventScroll: true });
  const port = e.target.closest('.fport');
  const nodeEl = e.target.closest('.fnode');
  const del = e.target.closest('[data-edge-del]');
  const wire = e.target.closest('[data-edge]');
  if (del) {
    snapshot();
    flow.edges = flow.edges.filter((x) => x.id !== del.dataset.edgeDel);
    selectedEdge = null;
    markDirty();
    renderWires();
    return;
  }
  if (port && nodeEl) {
    const node = nodeById(nodeEl.dataset.id);
    const t = typeOf(node);
    gesture = { kind: 'wire', from: node.id, port: port.dataset.port, x1: node.x + NODE_W, y1: node.y + portY(t, port.dataset.port) };
    canvas.setPointerCapture(e.pointerId);
    return;
  }
  if (nodeEl) {
    const id = nodeEl.dataset.id;
    if (e.shiftKey || e.ctrlKey) {
      if (selected.has(id)) selected.delete(id);
      else selected.add(id);
    } else if (!selected.has(id)) selected = new Set([id]);
    selectedEdge = null;
    const start = screenToWorld(e.clientX, e.clientY);
    gesture = { kind: 'move', start, moved: false, origin: new Map([...selected].map((sid) => [sid, { x: nodeById(sid).x, y: nodeById(sid).y }])) };
    canvas.setPointerCapture(e.pointerId);
    renderNodes();
    renderInspector();
    return;
  }
  if (wire) {
    selectedEdge = wire.dataset.edge;
    selected = new Set();
    renderNodes();
    renderInspector();
    return;
  }
  gesture = { kind: 'pan', sx: e.clientX, sy: e.clientY, cx: cam.x, cy: cam.y, moved: false };
  canvas.setPointerCapture(e.pointerId);
});

canvas.addEventListener('pointermove', (e) => {
  if (!gesture) return;
  if (gesture.kind === 'pan') {
    const dx = e.clientX - gesture.sx;
    const dy = e.clientY - gesture.sy;
    if (Math.abs(dx) + Math.abs(dy) > 3) gesture.moved = true;
    cam.x = gesture.cx + dx;
    cam.y = gesture.cy + dy;
    applyCamera();
  } else if (gesture.kind === 'move') {
    const p = screenToWorld(e.clientX, e.clientY);
    const dx = p.x - gesture.start.x;
    const dy = p.y - gesture.start.y;
    if (!gesture.moved && Math.abs(dx) + Math.abs(dy) < 3) return;
    if (!gesture.moved) snapshot();
    gesture.moved = true;
    for (const [id, o] of gesture.origin) {
      const n = nodeById(id);
      n.x = Math.round((o.x + dx) / GRID) * GRID;
      n.y = Math.round((o.y + dy) / GRID) * GRID;
      const el = $('canvas-nodes').querySelector(`.fnode[data-id="${CSS.escape(id)}"]`);
      if (el) {
        el.style.left = `${n.x}px`;
        el.style.top = `${n.y}px`;
      }
    }
    renderWires();
  } else if (gesture.kind === 'wire') {
    const p = screenToWorld(e.clientX, e.clientY);
    const over = document.elementFromPoint(e.clientX, e.clientY)?.closest('.fnode');
    for (const el of $('canvas-nodes').querySelectorAll('.fnode.drop')) el.classList.remove('drop');
    if (over && over.dataset.id !== gesture.from && !over.classList.contains('trigger')) over.classList.add('drop');
    renderWires({ ...gesture, x2: p.x, y2: p.y });
  }
});

canvas.addEventListener('pointerup', (e) => {
  const g = gesture;
  gesture = null;
  if (!g) return;
  if (g.kind === 'pan' && !g.moved) {
    selected = new Set();
    selectedEdge = null;
    renderNodes();
    renderInspector();
  } else if (g.kind === 'move' && g.moved) {
    markDirty();
  } else if (g.kind === 'wire') {
    const over = document.elementFromPoint(e.clientX, e.clientY)?.closest('.fnode');
    if (over && over.dataset.id !== g.from && !over.classList.contains('trigger')) connect(g.from, g.port, over.dataset.id);
    else if (!over) {
      // dropped on empty canvas: pick a node to add there, already wired
      const p = screenToWorld(e.clientX, e.clientY);
      openPalette({ after: g.from, port: g.port, at: { x: p.x, y: p.y - NODE_H / 2 } });
    }
    renderNodes();
  }
});

canvas.addEventListener('dblclick', (e) => {
  const nodeEl = e.target.closest('.fnode');
  if (nodeEl) {
    inspectorTab = 'settings';
    renderInspector();
    $('inspector').querySelector('input, textarea, select')?.focus();
  } else if (!e.target.closest('[data-edge]') && flow) {
    const p = screenToWorld(e.clientX, e.clientY);
    openPalette({ at: { x: p.x - NODE_W / 2, y: p.y - NODE_H / 2 } });
  }
});

canvas.addEventListener(
  'wheel',
  (e) => {
    if (!flow) return;
    e.preventDefault();
    zoomAt(e.clientX, e.clientY, Math.exp(-e.deltaY * 0.0015));
  },
  { passive: false },
);

canvas.addEventListener('keydown', (e) => {
  if (!flow || e.target !== canvas) return;
  const mod = e.ctrlKey || e.metaKey;
  if (e.key === 'Delete' || e.key === 'Backspace') {
    deleteSelection();
  } else if (mod && e.key.toLowerCase() === 'z') {
    if (e.shiftKey) restore(redoStack, undoStack);
    else restore(undoStack, redoStack);
  } else if (mod && e.key.toLowerCase() === 'y') {
    restore(redoStack, undoStack);
  } else if (mod && e.key.toLowerCase() === 'a') {
    selected = new Set(flow.nodes.map((n) => n.id));
    renderNodes();
  } else if (mod && e.key.toLowerCase() === 'd') {
    duplicateSelection();
  } else if (e.key === 'Escape') {
    selected = new Set();
    selectedEdge = null;
    renderNodes();
    renderInspector();
  } else if (e.key === 'Tab' || e.key === 'n') {
    openPalette({ after: selected.size === 1 ? [...selected][0] : null });
  } else if (e.key === '0') {
    fitView();
  } else return;
  e.preventDefault();
});

function connect(from, port, to) {
  if (flow.edges.some((x) => x.from === from && x.port === port && x.to === to)) return;
  snapshot();
  flow.edges.push({ id: crypto.randomUUID(), from, port, to });
  markDirty();
}

function deleteSelection() {
  if (selectedEdge) {
    snapshot();
    flow.edges = flow.edges.filter((x) => x.id !== selectedEdge);
    selectedEdge = null;
  } else if (selected.size) {
    snapshot();
    flow.nodes = flow.nodes.filter((n) => !selected.has(n.id));
    flow.edges = flow.edges.filter((x) => !selected.has(x.from) && !selected.has(x.to));
    selected = new Set();
  } else return;
  markDirty();
  renderNodes();
  renderInspector();
}

function uniqueName(base) {
  const names = new Set(flow.nodes.map((n) => n.name.toLowerCase()));
  let name = base;
  for (let i = 2; names.has(name.toLowerCase()); i++) name = `${base} ${i}`;
  return name;
}

function duplicateSelection() {
  if (!selected.size) return;
  snapshot();
  const copies = [...selected].map(nodeById).map((n) => ({ ...structuredClone(n), id: crypto.randomUUID(), name: uniqueName(n.name), x: n.x + 30, y: n.y + 90 }));
  flow.nodes.push(...copies);
  selected = new Set(copies.map((n) => n.id));
  markDirty();
  renderNodes();
  renderInspector();
}

function addNode(typeKey, { after = null, port = null, at = null } = {}) {
  const t = types[typeKey];
  if (!t) return;
  snapshot();
  const source = after ? nodeById(after) : null;
  let pos = at;
  if (!pos && source) {
    const used = flow.edges.filter((x) => x.from === source.id).length;
    pos = { x: source.x + NODE_W + 80, y: source.y + used * (NODE_H + 40) };
  }
  pos ??= (() => {
    const c = viewCenter();
    return { x: c.x - NODE_W / 2, y: c.y - NODE_H / 2 };
  })();
  const config = {};
  // a new node on a server reuses the server picked in the flow so far
  if (t.fields.some((f) => f.type === 'server')) {
    const used = flow.nodes.map((n) => n.config?.server).find(Boolean) ?? sshServers()[0]?.id;
    if (used) config.server = used;
  }
  const node = { id: crypto.randomUUID(), type: typeKey, name: uniqueName(t.label), x: Math.round(pos.x / GRID) * GRID, y: Math.round(pos.y / GRID) * GRID, disabled: false, config };
  flow.nodes.push(node);
  const sourceType = source && typeOf(source);
  if (source && t.group !== 'trigger') flow.edges.push({ id: crypto.randomUUID(), from: source.id, port: port ?? sourceType.outputs[0], to: node.id });
  selected = new Set([node.id]);
  selectedEdge = null;
  inspectorTab = 'settings';
  markDirty();
  renderNodes();
  renderInspector();
}

// ----- palette -----

let paletteTarget = null;

function buildPalette() {
  $('palette-list').innerHTML = Object.entries(GROUPS)
    .map(([group, title]) => {
      // (the server's own order of the types: a JSON object comes sorted by key)
      const items = Object.entries(types)
        .filter(([, t]) => t.group === group)
        .sort((a, b) => (a[1].order ?? 0) - (b[1].order ?? 0));
      return `<div class="pgroup" data-group="${group}"><h4>${title}</h4>${items
        .map(([key, t]) => `<button class="pitem" data-type="${key}" style="--c:${t.color}"><span class="picon">${escapeHtml(t.icon)}</span><span><b>${escapeHtml(t.label)}</b><small>${escapeHtml(t.description)}</small></span></button>`)
        .join('')}</div>`;
    })
    .join('');
}

function openPalette(target = {}) {
  if (!flow) return;
  paletteTarget = target;
  $('palette-search').value = '';
  filterPalette();
  $('palette').showModal();
  $('palette-search').focus();
}

function filterPalette() {
  const q = $('palette-search').value.trim().toLowerCase();
  for (const item of $('palette-list').querySelectorAll('.pitem')) {
    const t = types[item.dataset.type];
    // a wire can't end in a trigger
    const blocked = paletteTarget?.after && t.group === 'trigger';
    item.hidden = blocked || (q && !`${t.label} ${t.description} ${item.dataset.type}`.toLowerCase().includes(q));
  }
  for (const g of $('palette-list').querySelectorAll('.pgroup')) g.hidden = ![...g.querySelectorAll('.pitem')].some((i) => !i.hidden);
  const first = $('palette-list').querySelector('.pitem:not([hidden])');
  for (const i of $('palette-list').querySelectorAll('.pitem.hl')) i.classList.remove('hl');
  first?.classList.add('hl');
}

$('palette-search').addEventListener('input', filterPalette);
$('palette-search').addEventListener('keydown', (e) => {
  const items = [...$('palette-list').querySelectorAll('.pitem:not([hidden])')];
  const at = items.findIndex((i) => i.classList.contains('hl'));
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
    e.preventDefault();
    const next = items[(at + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length];
    items.forEach((i) => i.classList.toggle('hl', i === next));
    next?.scrollIntoView({ block: 'nearest' });
  } else if (e.key === 'Enter') {
    e.preventDefault();
    const pick = items[at] ?? items[0];
    if (pick) choosePalette(pick.dataset.type);
  }
});
$('palette-list').addEventListener('click', (e) => {
  const item = e.target.closest('.pitem');
  if (item) choosePalette(item.dataset.type);
});
$('palette').addEventListener('click', (e) => {
  if (e.target === $('palette')) $('palette').close(); // click on the backdrop
});

function choosePalette(typeKey) {
  $('palette').close();
  addNode(typeKey, paletteTarget ?? {});
  canvas.focus({ preventScroll: true });
}

// ----- inspector: node settings and output -----

function variablesFor() {
  const list = [
    ['release.path', 'folder of the release this run created'],
    ['release.name', 'its name (time stamp)'],
    ['release.base', 'the target folder'],
    ['release.previous', 'the release that was live before'],
    ['git.commit', 'commit deployed by Git deploy'],
    ['git.message', 'its message'],
    ['trigger.type', 'manual, schedule or watch'],
    ['trigger.files', 'changed files (File change)'],
    ['flow.name', 'this flow'],
    ['run.id', 'this run'],
    ['date.date', 'YYYY-MM-DD'],
  ];
  for (const n of flow.nodes) if (!selected.has(n.id) && typeOf(n).group !== 'trigger') list.push([`nodes[${JSON.stringify(n.name)}].output`, `output of ${n.name}`]);
  return list;
}

function fieldVisible(f, cfg, t) {
  if (!f.showIf) return true;
  return Object.entries(f.showIf).every(([k, want]) => {
    const def = t.fields.find((x) => x.key === k)?.default;
    const v = cfg[k] === undefined || cfg[k] === '' ? def : cfg[k];
    return Array.isArray(want) ? want.includes(v) : v === want;
  });
}

function fieldHtml(f, node, t) {
  const cfg = node.config ?? {};
  const raw = cfg[f.key];
  const value = raw === undefined ? f.default ?? '' : raw;
  const id = `fld-${f.key}`;
  const label = `<span>${escapeHtml(f.label)}${f.required ? ' <b class="req">*</b>' : ''}</span>`;
  const help = f.help ? `<small class="fhelp">${escapeHtml(f.help)}</small>` : '';
  const common = `id="${id}" data-key="${f.key}" spellcheck="false" autocomplete="off"`;
  const hidden = fieldVisible(f, cfg, t) ? '' : 'hidden';
  switch (f.type) {
    case 'checkbox':
      return `<label class="check ${hidden ? 'hide' : ''}" ${hidden}><input type="checkbox" ${common} ${value ? 'checked' : ''} /><span>${escapeHtml(f.label)}</span></label>${f.help && !hidden ? help : ''}`;
    case 'select':
      return `<label class="field" ${hidden}>${label}<select ${common}>${f.options.map(([v, l]) => `<option value="${escapeHtml(v)}" ${String(value) === v ? 'selected' : ''}>${escapeHtml(l)}</option>`).join('')}</select>${help}</label>`;
    case 'number':
      return `<label class="field" ${hidden}>${label}<input type="number" min="0" ${common} value="${escapeHtml(value)}" />${help}</label>`;
    case 'textarea':
    case 'code':
      return `<label class="field" ${hidden}>${label}<textarea ${common} rows="${f.type === 'code' ? 7 : 3}" class="${f.type}" placeholder="${escapeHtml(f.placeholder ?? '')}" data-template>${escapeHtml(value)}</textarea>${help}</label>`;
    case 'server': {
      const list = sshServers();
      const options = list.map((s) => `<option value="${s.id}" ${s.id === value ? 'selected' : ''}>${escapeHtml(s.name)} (${escapeHtml(`${s.username ? `${s.username}@` : ''}${s.host}`)})</option>`).join('');
      const missing = value && !list.some((s) => s.id === value) ? '<option value="" selected>(deleted server)</option>' : '';
      return `<div class="field" ${hidden}>${label}<div class="input-row"><select ${common}>${missing}${list.length ? (value ? '' : '<option value="">Pick a server...</option>') + options : '<option value="">No SSH servers yet</option>'}</select><button type="button" class="btn small" data-test-server ${value ? '' : 'disabled'}>Test connection</button></div><small class="fhelp" data-test-result>${list.length ? escapeHtml(f.help ?? '') : 'Add one in the <b>SSH</b> menu first.'}</small></div>`;
    }
    case 'folder':
      return `<div class="field" ${hidden}>${label}<div class="input-row"><input ${common} value="${escapeHtml(value)}" placeholder="D:\\Projects\\my-app" data-template /><button type="button" class="btn small" data-browse="${f.key}">Browse...</button></div>${help}</div>`;
    case 'remote-folder':
    case 'remote-file':
      return `<div class="field" ${hidden}>${label}<div class="input-row"><input ${common} value="${escapeHtml(value)}" placeholder="${escapeHtml(f.placeholder ?? '/var/www/my-app')}" data-template /><button type="button" class="btn small" data-browse-remote="${f.key}" ${f.type === 'remote-file' ? 'data-file' : ''}>Browse...</button></div>${help}</div>`;
    case 'tree':
      return `<div class="field" ${hidden}>${label}<div class="ftree" data-tree="${f.key}" data-folder="${f.folder}" data-patterns="${f.patterns ?? ''}"></div><div class="ftree-bar"><small class="fhelp ellipsis" data-tree-count></small><button type="button" class="btn small" data-tree-act="all">Tick all</button><button type="button" class="btn small" data-tree-act="refresh" title="Read the folder again">↻</button></div>${help}</div>`;
    case 'cron':
      return `<div class="field" ${hidden}>${label}<div class="input-row"><input ${common} value="${escapeHtml(value)}" /><select data-cron-preset title="Presets"><option value="">Presets...</option>${CRON_PRESETS.map(([v, l]) => `<option value="${v}">${l}</option>`).join('')}</select></div><small class="fhelp" data-cron-next></small>${help}</div>`;
    default:
      return `<label class="field" ${hidden}>${label}<input ${common} value="${escapeHtml(value)}" placeholder="${escapeHtml(f.placeholder ?? '')}" data-template />${help}</label>`;
  }
}

function renderInspector() {
  const panel = $('inspector');
  if (!flow) return;
  panel.hidden = false;
  const node = selected.size === 1 ? nodeById([...selected][0]) : null;
  if (!node) {
    const live = liveRunOf(flow.id);
    panel.innerHTML = `
      <div class="insp-head"><h3>${selected.size > 1 ? `${selected.size} nodes selected` : 'Flow'}</h3></div>
      <div class="insp-body">
        ${
          selected.size > 1
            ? '<p class="muted">Drag to move them together, <b>Del</b> to remove, <b>Ctrl+D</b> to duplicate.</p>'
            : `<p class="muted">Click a node to edit it. Drag from a node's ● output to another node to wire them. A failed node follows its red <b>✗</b> wire, e.g. to a Rollback; without one the run stops.</p>
               <ul class="insp-tips">
                 <li><b>+ Node</b>, <b>Tab</b> or double-click the canvas adds a node; dropping a wire on empty space adds one already wired.</li>
                 <li><b>Active</b> lets Schedule and File change triggers start the flow on their own. <b>Run</b> always works.</li>
                 <li>Settings can use variables like <code>{{release.path}}</code>.</li>
                 <li>Mouse wheel zooms, drag the background to pan, <b>0</b> fits, <b>Ctrl+Z</b> undoes.</li>
               </ul>
               ${live ? `<p><span class="status-text" data-mood="working" style="color:${RUN_COLORS.running}">running</span> since ${duration(live.startedAt)}</p>` : ''}`
        }
      </div>`;
    return;
  }
  const t = typeOf(node);
  const st = runView?.run?.nodes?.[node.id];
  const hasOutput = Boolean(st && st.state !== 'idle');
  if (inspectorTab === 'output' && !hasOutput && !runView) inspectorTab = 'settings';
  const tabs = `<div class="insp-tabs"><button class="${inspectorTab === 'settings' ? 'active' : ''}" data-tab="settings">Settings</button><button class="${inspectorTab === 'output' ? 'active' : ''}" data-tab="output">Output${hasOutput ? ` <i data-state="${st.state}"></i>` : ''}</button></div>`;
  const head = `<div class="insp-head" style="--c:${t.color}"><span class="fnode-icon">${escapeHtml(t.icon)}</span><div><h3 class="ellipsis">${escapeHtml(node.name)}</h3><small class="muted">${escapeHtml(t.label)}</small></div></div>`;
  if (inspectorTab === 'output') {
    const log = st?.log ?? '';
    panel.innerHTML = `${head}${tabs}<div class="insp-body out">
      ${
        hasOutput
          ? `<div class="out-meta"><span class="status-text" data-mood="${runMood(st.state === 'success' ? 'success' : st.state)}" style="color:${RUN_COLORS[st.state] ?? (st.state === 'skipped' ? '#9ca3af' : '#60a5fa')}">${STATE_LABELS[st.state] ?? st.state}</span><span class="muted">${duration(st.startedAt, st.endedAt)}</span>${st.error ? `<span class="terr ellipsis" title="${escapeHtml(st.error)}">${escapeHtml(st.error)}</span>` : ''}</div><pre class="out-log" id="out-log">${escapeHtml(log) || '<span class="muted">(no output)</span>'}</pre>`
          : `<p class="muted">${runView ? 'This node did not run in this run.' : 'Run the flow to see what this node prints.'}</p>`
      }
    </div>`;
    const pre = $('out-log');
    if (pre) pre.scrollTop = pre.scrollHeight;
    return;
  }
  const fields = t.fields.map((f) => fieldHtml(f, node, t)).join('');
  panel.innerHTML = `${head}${tabs}<div class="insp-body" data-node="${node.id}">
    <p class="muted small">${escapeHtml(t.description)}</p>
    <label class="field"><span>Name</span><input data-field="name" value="${escapeHtml(node.name)}" maxlength="60" spellcheck="false" /></label>
    ${fields || '<p class="muted">No settings.</p>'}
    <label class="check"><input type="checkbox" data-field="disabled" ${node.disabled ? 'checked' : ''} /><span>Disabled (skip it, go on along its first output)</span></label>
    ${
      t.group === 'trigger'
        ? node.type === 'trigger.manual'
          ? ''
          : `<p class="hint">${flow.active ? 'The flow is <b>active</b>: this trigger is on.' : 'Turn the flow <b>Active</b> (top bar) to switch this trigger on.'}</p>`
        : `<details class="vars"><summary>Variables</summary><p class="muted small">Click to insert into the last field you typed in.</p>${variablesFor()
            .map(([v, d]) => `<button type="button" class="var" data-var="${escapeHtml(v)}" title="${escapeHtml(d)}">{{${escapeHtml(v)}}}</button>`)
            .join('')}</details>`
    }
    <div class="insp-actions"><button type="button" class="btn small" data-node-act="duplicate">Duplicate</button><button type="button" class="btn small danger" data-node-act="delete">Delete node</button></div>
  </div>`;
  const cron = panel.querySelector('[data-key="cron"]');
  if (cron) updateCronPreview(cron);
  // command fields get the shared editor (shell highlighting, find, multi-cursor)
  for (const code of panel.querySelectorAll('textarea.code')) upgradeTextarea(code, { language: 'shell', lineNumbers: true });
  renderTrees();
}

function updateInspectorVisibility(node) {
  const t = typeOf(node);
  for (const f of t.fields) {
    const el = $('inspector').querySelector(`[data-key="${f.key}"]`);
    const wrap = el?.closest('.field, .check');
    if (wrap) wrap.hidden = !fieldVisible(f, node.config, t);
  }
}

let cronTimer = null;
function updateCronPreview(input) {
  clearTimeout(cronTimer);
  cronTimer = setTimeout(async () => {
    const out = $('inspector').querySelector('[data-cron-next]');
    if (!out) return;
    try {
      const { next } = await api('GET', `/api/publish/cron?expr=${encodeURIComponent(input.value)}`);
      out.textContent = next.length ? `Next: ${next.map((d) => new Date(d).toLocaleString([], { weekday: 'short', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })).join(' · ')}` : 'Never runs.';
      out.classList.remove('terr');
    } catch (err) {
      out.textContent = err.message;
      out.classList.add('terr');
    }
  }, 250);
}

const inspector = $('inspector');

inspector.addEventListener('input', (e) => {
  const body = e.target.closest('[data-node]');
  const node = body && nodeById(body.dataset.node);
  if (!node) return;
  const el = e.target;
  if (el.dataset.field === 'name') {
    node.name = el.value.slice(0, 60);
    inspector.querySelector('.insp-head h3').textContent = node.name;
  } else if (el.dataset.key) {
    node.config ??= {};
    node.config[el.dataset.key] = el.type === 'checkbox' ? el.checked : el.value;
    if (el.dataset.key === 'cron') updateCronPreview(el);
    updateInspectorVisibility(node);
  } else return;
  markDirty();
  renderNodes();
});

inspector.addEventListener('change', (e) => {
  const body = e.target.closest('[data-node]');
  const node = body && nodeById(body.dataset.node);
  if (!node) return;
  const el = e.target;
  if (el.dataset.field === 'disabled') {
    snapshot();
    node.disabled = el.checked;
  } else if (el.matches('[data-cron-preset]')) {
    if (!el.value) return;
    const input = inspector.querySelector('[data-key="cron"]');
    input.value = el.value;
    node.config.cron = el.value;
    el.value = '';
    updateCronPreview(input);
  } else if (el.dataset.key && (el.tagName === 'SELECT' || el.type === 'checkbox')) {
    node.config ??= {};
    node.config[el.dataset.key] = el.type === 'checkbox' ? el.checked : el.value;
    updateInspectorVisibility(node);
    const test = inspector.querySelector('[data-test-server]');
    if (test && el.dataset.key === 'server') test.disabled = !el.value;
  } else return;
  markDirty();
  renderNodes();
});

inspector.addEventListener('focusin', (e) => {
  if (e.target.matches('[data-template]')) lastField = e.target;
  // a field that is an editor: its (hidden) textarea is the field
  const area = e.target.closest('.nx-editor-field')?.nxTextarea;
  if (area?.matches('[data-template]')) lastField = area;
});

inspector.addEventListener('click', async (e) => {
  const tab = e.target.closest('[data-tab]');
  if (tab) {
    inspectorTab = tab.dataset.tab;
    renderInspector();
    if (inspectorTab === 'output') pollRun();
    return;
  }
  const v = e.target.closest('[data-var]');
  if (v) {
    const field = lastField && inspector.contains(lastField) ? lastField : inspector.querySelector('[data-template]');
    if (!field) return;
    const text = `{{${v.dataset.var}}}`;
    if (field.nxEditorReady) {
      field.nxEditorReady.replaceSelection(text);
      field.nxEditorReady.focus();
      return;
    }
    field.focus();
    if (!document.execCommand('insertText', false, text)) field.setRangeText(text, field.selectionStart, field.selectionEnd, 'end');
    field.dispatchEvent(new Event('input', { bubbles: true }));
    return;
  }
  const node = nodeById(e.target.closest('[data-node]')?.dataset.node);
  if (!node) return;
  const browse = e.target.closest('[data-browse]');
  if (browse) {
    const input = inspector.querySelector(`[data-key="${browse.dataset.browse}"]`);
    browse.disabled = true;
    try {
      const { path } = await api('POST', '/api/browse-folder', { initial: input.value });
      if (path) {
        input.value = path;
        input.dispatchEvent(new Event('input', { bubbles: true }));
      }
    } catch (err) {
      toast(err.message, 'error');
    } finally {
      browse.disabled = false;
    }
    return;
  }
  const browseRemoteBtn = e.target.closest('[data-browse-remote]');
  if (browseRemoteBtn) {
    const key = browseRemoteBtn.dataset.browseRemote;
    const current = String(node.config?.[key] ?? '').trim();
    const picked =
      'file' in browseRemoteBtn.dataset
        ? // a relative file starts at the node's folder, when it has one
          await browseRemote(node.config?.server, current.startsWith('/') ? current.replace(/\/[^/]*$/, '') || '/' : String(node.config?.dir ?? '').trim(), { file: true })
        : await browseRemote(node.config?.server, current);
    if (picked) {
      node.config ??= {};
      node.config[key] = picked;
      markDirty();
      renderNodes();
      renderInspector();
    }
    return;
  }
  if (e.target.closest('[data-test-server]')) return testServer(node.config?.server);
  const act = e.target.closest('[data-node-act]')?.dataset.nodeAct;
  if (act === 'delete') deleteSelection();
  else if (act === 'duplicate') duplicateSelection();
});

// ----- tree field: tick the files and folders an Upload folder node sends -----

const treeCache = new Map(); // "<folder>|<rel>" -> [{ name, dir }], { error }, or null while loading
const treeOpen = new Set(); // "<folder>|<rel>" of opened folders
const treeScroll = new Map(); // folder -> scrollTop, kept across inspector re-renders
let treeTimer = null;

const treeKey = (root, rel) => `${root}|${rel}`;
const textLines = (text) => String(text ?? '').split(/\r?\n/).map((l) => l.trim()).filter(Boolean);

// the matcher the server uses for "Leave out" patterns (publish-nodes.js)
function globMatcher(patterns) {
  const list = textLines(patterns).flatMap((l) => l.split(',').map((p) => p.trim()).filter(Boolean));
  if (!list.length) return null;
  const parts = list.map((pattern) => {
    const anchored = pattern.startsWith('/');
    const p = pattern.replace(/^\/+/, '').replace(/\/+$/, '');
    const body = p
      .split(/(\*\*\/?|\*|\?)/)
      .map((t) => (t === '**' || t === '**/' ? '.*' : t === '*' ? '[^/]*' : t === '?' ? '[^/]' : t.replace(/[.+^${}()|[\]\\]/g, '\\$&')))
      .join('');
    return anchored || p.includes('/') ? `^${body}(?:/.*)?$` : `(?:^|/)${body}(?:/.*)?$`;
  });
  return new RegExp(parts.join('|'), 'i');
}

function treeContext(el, node) {
  const cfg = node.config ?? {};
  const t = typeOf(node);
  const valueOf = (key) => (cfg[key] === undefined || cfg[key] === '' ? t.fields.find((f) => f.key === key)?.default ?? '' : cfg[key]);
  return {
    node,
    key: el.dataset.tree,
    root: String(valueOf(el.dataset.folder)).trim(),
    match: el.dataset.patterns ? globMatcher(valueOf(el.dataset.patterns)) : null,
    untick: new Set(textLines(cfg[el.dataset.tree])),
  };
}

// unticked itself or inside an unticked folder
function unticked(rel, set) {
  for (let p = rel; p; p = p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : '') if (set.has(p)) return true;
  return false;
}

async function loadTreeDir(root, rel) {
  const k = treeKey(root, rel);
  if (treeCache.has(k)) return;
  treeCache.set(k, null);
  try {
    const sep = /[\\/]$/.test(root) ? '' : '\\';
    const { entries } = await api('GET', `/api/local/list?path=${encodeURIComponent(rel ? `${root}${sep}${rel.replaceAll('/', '\\')}` : root)}`);
    // links are not uploaded either
    const list = entries.filter((e) => !e.link).map(({ name, dir }) => ({ name, dir }));
    list.sort((a, b) => b.dir - a.dir || a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' }));
    treeCache.set(k, list);
  } catch (err) {
    treeCache.set(k, { error: err.message });
  }
  renderTrees();
}

function treeRows(ctx, rel, depth) {
  const list = treeCache.get(treeKey(ctx.root, rel));
  const pad = `style="--d:${depth}"`;
  if (!list) return `<div class="trow note" ${pad}>Loading...</div>`;
  if (list.error) return `<div class="trow note terr" ${pad}>${escapeHtml(list.error)}</div>`;
  if (!list.length) return `<div class="trow note" ${pad}>(empty)</div>`;
  return list
    .map((e) => {
      const r = rel ? `${rel}/${e.name}` : e.name;
      const byPattern = Boolean(ctx.match?.test(r));
      const off = byPattern || unticked(r, ctx.untick);
      const partial = !off && e.dir && [...ctx.untick].some((s) => s.startsWith(`${r}/`));
      const canOpen = e.dir && !byPattern;
      const open = canOpen && treeOpen.has(treeKey(ctx.root, r));
      return `<div class="trow${off ? ' off' : ''}" ${pad} data-rel="${escapeHtml(r)}"${byPattern ? ' title="Left out by a Leave out pattern"' : ''}>${
        canOpen ? `<button type="button" class="tcaret" data-tree-toggle>${open ? '▾' : '▸'}</button>` : '<span class="tcaret"></span>'
      }<label><input type="checkbox" ${off ? '' : 'checked'} ${byPattern ? 'disabled' : ''} ${partial ? 'data-partial' : ''} /><span class="ficon ${e.dir ? 'dir' : 'file'}"></span><span class="ellipsis">${escapeHtml(e.name)}</span></label>${
        byPattern ? '<small>pattern</small>' : ''
      }</div>${open ? treeRows(ctx, r, depth + 1) : ''}`;
    })
    .join('');
}

function renderTrees() {
  const body = $('inspector').querySelector('.insp-body[data-node]');
  const node = body && nodeById(body.dataset.node);
  if (!node) return;
  for (const el of body.querySelectorAll('[data-tree]')) {
    const ctx = treeContext(el, node);
    el.parentElement.querySelector('[data-tree-count]').textContent = ctx.untick.size ? `${ctx.untick.size} unticked` : 'Everything ticked';
    if (!ctx.root || ctx.root.includes('{{')) {
      el.innerHTML = `<div class="trow note">${ctx.root ? 'The folder uses a variable; its files show once it is a plain path.' : 'Pick the folder first.'}</div>`;
      continue;
    }
    el.dataset.root = ctx.root;
    el.innerHTML = treeRows(ctx, '', 0);
    el.scrollTop = treeScroll.get(ctx.root) ?? 0;
    for (const cb of el.querySelectorAll('[data-partial]')) cb.indeterminate = true;
    loadTreeDir(ctx.root, '');
    for (const k of treeOpen) if (k.startsWith(`${ctx.root}|`)) loadTreeDir(ctx.root, k.slice(ctx.root.length + 1));
  }
}

function setTicked(ctx, rel, on) {
  const set = ctx.untick;
  // ticking or unticking a folder sets everything in it
  for (const s of [...set]) if (s === rel || s.startsWith(`${rel}/`)) set.delete(s);
  if (!on) set.add(rel);
  else {
    // ticked inside an unticked folder: tick the folder again and untick the rest of it instead
    const parts = rel.split('/');
    const at = parts.findIndex((_, i) => set.has(parts.slice(0, i + 1).join('/')));
    if (at >= 0) {
      set.delete(parts.slice(0, at + 1).join('/'));
      for (let i = at; i < parts.length - 1; i++) {
        const dir = parts.slice(0, i + 1).join('/');
        const next = parts.slice(0, i + 2).join('/');
        const list = treeCache.get(treeKey(ctx.root, dir));
        for (const e of Array.isArray(list) ? list : []) {
          const r = `${dir}/${e.name}`;
          if (r !== next && !ctx.match?.test(r)) set.add(r);
        }
      }
    }
  }
  ctx.node.config ??= {};
  ctx.node.config[ctx.key] = [...set].sort().join('\n');
  markDirty();
}

function treeOf(target) {
  const el = target.closest('[data-tree]') ?? target.closest('.field')?.querySelector('[data-tree]');
  const node = nodeById(target.closest('[data-node]')?.dataset.node);
  return el && node ? treeContext(el, node) : null;
}

$('inspector').addEventListener('click', (e) => {
  const toggle = e.target.closest('[data-tree-toggle]');
  const act = e.target.closest('[data-tree-act]')?.dataset.treeAct;
  if (!toggle && !act) return;
  const ctx = treeOf(e.target);
  if (!ctx?.root) return;
  if (toggle) {
    const k = treeKey(ctx.root, toggle.closest('.trow').dataset.rel);
    if (!treeOpen.delete(k)) treeOpen.add(k);
  } else if (act === 'all') {
    ctx.node.config[ctx.key] = '';
    markDirty();
  } else if (act === 'refresh') {
    for (const k of [...treeCache.keys()]) if (k.startsWith(`${ctx.root}|`)) treeCache.delete(k);
  }
  renderTrees();
});

$('inspector').addEventListener('change', (e) => {
  if (!e.target.matches('.trow input[type="checkbox"]')) return;
  const ctx = treeOf(e.target);
  if (!ctx) return;
  setTicked(ctx, e.target.closest('.trow').dataset.rel, e.target.checked);
  renderTrees();
});

// the tree follows its folder and "Leave out" fields
$('inspector').addEventListener('input', (e) => {
  const key = e.target.dataset?.key;
  if (!key || !$('inspector').querySelector(`[data-tree][data-folder="${key}"], [data-tree][data-patterns="${key}"]`)) return;
  clearTimeout(treeTimer);
  treeTimer = setTimeout(renderTrees, 300);
});

$('inspector').addEventListener(
  'scroll',
  (e) => {
    if (e.target.dataset?.root) treeScroll.set(e.target.dataset.root, e.target.scrollTop);
  },
  true,
);

// ----- browsing a folder on the server (over the Files menu's SFTP session) -----

let rbrowse = null; // { server, path, picked, resolve, connectedBefore }

async function connectFiles(server, trustHostKey) {
  const res = await fetch(`/api/files/${encodeURIComponent(server.id)}/connect`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ trustHostKey }) });
  const data = await res.json().catch(() => null);
  if (res.status === 409 && data?.hostKey) return (await confirmHostKey(server, data.hostKey)) ? connectFiles(server, data.hostKey.fingerprint) : null;
  if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
  return data;
}

// Resolves with the picked folder (or file, with `file`), or null.
function browseRemote(serverId, start, { file = false } = {}) {
  const server = sshServers().find((s) => s.id === serverId);
  if (!server) {
    toast('Pick a server first.', 'error');
    return Promise.resolve(null);
  }
  $('rbrowse-title').textContent = `${file ? 'File' : 'Folder'} on ${server.name}`;
  $('rbrowse-path').value = start;
  $('rbrowse-list').innerHTML = '<p class="muted">Connecting...</p>';
  $('rbrowse-note').textContent = '';
  for (const id of ['rbrowse-up', 'rbrowse-mkdir', 'rbrowse-pick']) $(id).disabled = true;
  $('rbrowse-mkdir').hidden = $('rbrowse-pick').hidden = file;
  $('rbrowse').showModal();
  return new Promise((resolve) => {
    rbrowse = { server, path: '', picked: null, resolve, file, connectedBefore: Boolean(server.files?.connected) };
    const mine = rbrowse;
    connectFiles(server)
      .then((status) => {
        if (rbrowse !== mine) return;
        if (!status) return $('rbrowse').close();
        // a target that does not exist yet opens at its nearest existing parent
        return openRemote(start.startsWith('/') && !start.includes('{{') ? start : status.home, true);
      })
      .catch((err) => showRemoteError(err.message));
  });
}

function showRemoteError(message) {
  $('rbrowse-note').textContent = message;
  $('rbrowse-note').className = 'form-error';
}

async function openRemote(want, fallback = false) {
  const mine = rbrowse;
  if (!mine) return;
  let at = want;
  for (;;) {
    try {
      const data = await api('POST', `/api/files/${encodeURIComponent(mine.server.id)}/list`, { path: at });
      if (rbrowse !== mine) return;
      mine.path = data.path;
      $('rbrowse-path').value = data.path;
      $('rbrowse-up').disabled = data.parent == null;
      $('rbrowse-mkdir').disabled = false;
      $('rbrowse-pick').disabled = false;
      $('rbrowse-note').className = 'fhelp';
      $('rbrowse-note').textContent =
        at === want ? (mine.file ? 'Click a file to use it.' : '') : `${want} does not exist yet${mine.file ? '' : ' (deploy nodes create it)'}; Cancel keeps it. Showing ${data.path}.`;
      const list = [...data.entries].sort((a, b) => b.dir - a.dir || a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' }));
      $('rbrowse-list').innerHTML = list.length
        ? list
            .map((e) =>
              e.dir
                ? `<button type="button" class="rb-item" data-name="${escapeHtml(e.name)}"><span class="ficon dir${e.link ? ' link' : ''}"></span><span class="ellipsis">${escapeHtml(e.name)}</span></button>`
                : mine.file
                  ? `<button type="button" class="rb-item pick-file" data-name="${escapeHtml(e.name)}" data-file><span class="ficon file"></span><span class="ellipsis">${escapeHtml(e.name)}</span></button>`
                  : `<div class="rb-item file"><span class="ficon file"></span><span class="ellipsis">${escapeHtml(e.name)}</span></div>`,
            )
            .join('')
        : '<p class="muted">Empty folder.</p>';
      $('rbrowse-list').scrollTop = 0;
      return;
    } catch (err) {
      const up = at.replace(/\/+[^/]*\/*$/, '') || '/';
      if (!fallback || up === at) return showRemoteError(err.message);
      at = up;
    }
  }
}

const remoteJoin = (dir, name) => `${dir.replace(/\/+$/, '')}/${name}`;

$('rbrowse-list').addEventListener('click', (e) => {
  const item = e.target.closest('button.rb-item');
  if (!item || !rbrowse) return;
  if ('file' in item.dataset) {
    rbrowse.picked = remoteJoin(rbrowse.path, item.dataset.name);
    $('rbrowse').close();
  } else openRemote(remoteJoin(rbrowse.path, item.dataset.name));
});
$('rbrowse-up').addEventListener('click', () => {
  if (rbrowse) openRemote(rbrowse.path.replace(/\/+[^/]*\/*$/, '') || '/');
});
$('rbrowse-path').addEventListener('keydown', (e) => {
  if (e.key !== 'Enter') return;
  e.preventDefault();
  if (rbrowse) openRemote($('rbrowse-path').value.trim() || '/');
});
$('rbrowse-mkdir').addEventListener('click', async () => {
  const mine = rbrowse;
  if (!mine) return;
  const r = await ask({ title: 'New folder', input: { label: `In ${mine.path}`, value: 'new-folder' }, buttons: [{ label: 'Create', value: 'ok', kind: 'primary' }] });
  const name = r?.value.trim();
  if (!name || rbrowse !== mine) return;
  if (/[\\/]/.test(name) || name === '.' || name === '..') return showRemoteError('A folder name cannot contain / or \\.');
  const p = remoteJoin(mine.path, name);
  try {
    await api('POST', `/api/files/${encodeURIComponent(mine.server.id)}/mkdir`, { path: p });
    await openRemote(p);
  } catch (err) {
    showRemoteError(err.message);
  }
});
$('rbrowse-pick').addEventListener('click', () => {
  if (!rbrowse) return;
  // the path box may hold a folder that does not exist yet; deploy nodes create it
  const typed = $('rbrowse-path').value.trim();
  rbrowse.picked = typed.startsWith('/') ? typed.replace(/(.)\/+$/, '$1') : rbrowse.path;
  $('rbrowse').close();
});
$('rbrowse-cancel').addEventListener('click', () => $('rbrowse').close());
$('rbrowse').addEventListener('close', () => {
  const done = rbrowse;
  rbrowse = null;
  if (!done) return;
  done.resolve(done.picked);
  // leave a session the Files menu opened; close the one opened just for this
  if (!done.connectedBefore) api('POST', `/api/files/${encodeURIComponent(done.server.id)}/disconnect`).catch(() => {});
});

async function testServer(id, trustHostKey) {
  const out = inspector.querySelector('[data-test-result]');
  const server = servers.find((s) => s.id === id);
  if (!server || !out) return;
  out.textContent = `Connecting to ${server.name}...`;
  out.className = 'fhelp';
  try {
    const res = await fetch(`/api/publish/test-server/${encodeURIComponent(id)}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ trustHostKey }) });
    const data = await res.json().catch(() => null);
    if (res.status === 409 && data?.hostKey) {
      out.textContent = '';
      if (await confirmHostKey(server, data.hostKey)) return testServer(id, data.hostKey.fingerprint);
      return;
    }
    if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
    // one container engine is enough
    const missing = ['tar', 'git', 'docker'].filter((t) => !data.tools.includes(t) && !(t === 'docker' && data.tools.includes('podman')));
    out.innerHTML = `<span class="tok">✓ Connected</span> as <b>${escapeHtml(data.user)}</b> · ${escapeHtml(data.system)}<br />has ${escapeHtml(data.tools.join(', ') || 'none of tar, git, docker, podman')}${missing.length ? ` · <span class="muted">missing ${escapeHtml(missing.join(', '))}</span>` : ''}`;
  } catch (err) {
    out.textContent = err.message;
    out.className = 'fhelp terr';
  }
}

// ---------- runs ----------

async function loadRuns() {
  if (!flow) return;
  const id = flow.id;
  try {
    const list = await api('GET', `/api/publish/flows/${encodeURIComponent(id)}/runs`);
    if (flow?.id !== id) return;
    runs = list;
    renderRuns();
  } catch {
    // shown on the next refresh
  }
}

function renderRuns() {
  const panel = $('runs-panel');
  panel.hidden = !runsOpen || !flow;
  if (panel.hidden) return;
  $('runs-list').innerHTML = runs.length
    ? runs
        .map(
          (r) => `
      <div class="run-row ${runView?.id === r.id ? 'selected' : ''}" data-run="${r.id}" style="--c:${RUN_COLORS[r.state]}">
        <span class="status-text" data-mood="${runMood(r.state)}" style="color:${RUN_COLORS[r.state]}">${escapeHtml(r.state)}</span>
        <span class="mono">${escapeHtml(new Date(r.startedAt).toLocaleString())}</span>
        <span class="muted">${escapeHtml(r.trigger?.type ?? '')}${r.trigger?.files?.length ? ` (${r.trigger.files.length} files)` : ''}</span>
        <span class="muted">${duration(r.startedAt, r.endedAt)}</span>
        <span class="mono muted">${r.release ? escapeHtml(r.release) : ''}</span>
        <span class="terr ellipsis" title="${escapeHtml(r.error ?? '')}">${escapeHtml(r.error ?? (r.handled ? 'handled by a ✗ wire' : ''))}</span>
      </div>`,
        )
        .join('')
    : '<div class="empty">No runs yet. Click <b>▶ Run</b>.</div>';
}

async function showRun(runId, { quiet = false } = {}) {
  if (!flow) return;
  const id = flow.id;
  try {
    const run = await api('GET', `/api/publish/flows/${encodeURIComponent(id)}/runs/${encodeURIComponent(runId)}`);
    if (flow?.id !== id) return;
    runView = { id: run.id, run, live: run.state === 'running', dry: Boolean(run.dryRun) };
    renderToolbar();
    renderNodes();
    renderInspector();
    renderRuns();
    if (runView.live) schedulePoll();
  } catch (err) {
    if (!quiet) toast(err.message, 'error');
  }
}

// While a run is shown and running, its logs are fetched again every moment.
async function pollRun() {
  clearTimeout(pollTimer);
  if (!flow || !runView) return;
  const id = flow.id;
  const runId = runView.id;
  try {
    const run = await api('GET', `/api/publish/flows/${encodeURIComponent(id)}/runs/${encodeURIComponent(runId)}`);
    if (flow?.id !== id || runView?.id !== runId) return;
    runView.run = run;
    // a dry run is not in the publish state's runs: it ends here
    if (runView.dry && run.state !== 'running') {
      runView.live = false;
      renderToolbar();
      if (runsOpen) loadRuns();
    }
    renderNodes();
    renderRunBanner();
    if (inspectorTab === 'output') renderInspector();
  } catch {
    // the run may not be stored yet
  }
  schedulePoll();
}

function schedulePoll() {
  clearTimeout(pollTimer);
  if (runView?.live && visible) pollTimer = setTimeout(pollRun, 800);
}

$('runs-list').addEventListener('click', (e) => {
  const row = e.target.closest('[data-run]');
  if (!row) return;
  showRun(row.dataset.run);
  inspectorTab = selected.size === 1 ? 'output' : inspectorTab;
});
$('runs-clear').addEventListener('click', async () => {
  const r = await ask({ title: 'Clear run history', html: `<p>Delete the stored runs of <b>${escapeHtml(flow.name)}</b>?</p>`, buttons: [{ label: 'Clear', value: 'ok', kind: 'danger' }] });
  if (!r) return;
  try {
    await api('DELETE', `/api/publish/flows/${encodeURIComponent(flow.id)}/runs`);
    runView = null;
    loadRuns();
    render();
  } catch (err) {
    toast(err.message, 'error');
  }
});
$('run-banner').addEventListener('click', (e) => {
  if (!e.target.closest('[data-banner-close]')) return;
  runView = null;
  if (inspectorTab === 'output') inspectorTab = 'settings';
  render();
});

// ---------- toolbar ----------

$('flow-name').addEventListener('input', (e) => {
  if (!flow) return;
  flow.name = e.target.value.slice(0, 60);
  markDirty();
});
$('flow-name').addEventListener('change', () => {
  if (flow && !flow.name.trim()) flow.name = 'Untitled flow';
  flushSave().then(() => renderFlowList());
});
$('flow-active').addEventListener('change', async (e) => {
  if (!flow) return;
  flow.active = e.target.checked;
  markDirty();
  await flushSave();
  const autos = flow.nodes.filter((n) => n.type === 'trigger.schedule' || n.type === 'trigger.watch').length;
  toast(flow.active ? (autos ? `${flow.name} is active: its schedule / file change triggers are on` : `${flow.name} is active, but it has no Schedule or File change trigger`) : `${flow.name} is inactive`, 'ok');
  renderToolbar();
});
$('flow-run').addEventListener('click', async () => {
  if (!flow) return;
  const live = liveRunOf(flow.id);
  try {
    if (live) {
      await api('POST', `/api/publish/runs/${encodeURIComponent(live.id)}/cancel`);
      return;
    }
    askNotifications();
    await flushSave();
    const run = await api('POST', `/api/publish/flows/${encodeURIComponent(flow.id)}/run`, {});
    runView = { id: run.id, run: { ...run, nodes: Object.fromEntries(flow.nodes.map((n) => [n.id, { state: 'idle', log: '' }])) }, live: true };
    if (selected.size === 1) inspectorTab = 'output';
    pollRun();
    render();
  } catch (err) {
    toast(err.message, 'error');
  }
});
$('flow-add-node').addEventListener('click', () => openPalette({ after: selected.size === 1 ? [...selected][0] : null }));
$('flow-runs-toggle').addEventListener('click', () => {
  runsOpen = !runsOpen;
  remember('neximus.flowRuns', runsOpen ? '1' : '0');
  if (runsOpen) loadRuns();
  renderToolbar();
  renderRuns();
});
$('flow-undo').addEventListener('click', () => restore(undoStack, redoStack));
$('flow-redo').addEventListener('click', () => restore(redoStack, undoStack));
$('flow-duplicate').addEventListener('click', async () => {
  if (!flow) return;
  await flushSave();
  try {
    const copy = await api('POST', `/api/publish/flows/${encodeURIComponent(flow.id)}/duplicate`);
    toast(`Created ${copy.name}`, 'ok');
    openFlow(copy.id);
  } catch (err) {
    toast(err.message, 'error');
  }
});
$('flow-delete').addEventListener('click', async () => {
  if (!flow) return;
  const r = await ask({ title: 'Delete flow', html: `<p>Delete <b>${escapeHtml(flow.name)}</b> and its run history? This cannot be undone.</p>`, buttons: [{ label: 'Delete', value: 'ok', kind: 'danger' }] });
  if (!r) return;
  try {
    clearTimeout(saveTimer);
    dirty = false;
    await api('DELETE', `/api/publish/flows/${encodeURIComponent(flow.id)}`);
    toast('Flow deleted', 'ok');
    closeFlow();
  } catch (err) {
    toast(err.message, 'error');
  }
});
$('zoom-in').addEventListener('click', () => {
  const r = canvas.getBoundingClientRect();
  zoomAt(r.left + r.width / 2, r.top + r.height / 2, 1.2);
});
$('zoom-out').addEventListener('click', () => {
  const r = canvas.getBoundingClientRect();
  zoomAt(r.left + r.width / 2, r.top + r.height / 2, 1 / 1.2);
});
$('zoom-fit').addEventListener('click', fitView);
$('btn-new-flow').addEventListener('click', createFlow);
$('canvas-empty').addEventListener('click', (e) => {
  if (e.target.closest('[data-new-flow]')) createFlow();
  if (e.target.closest('[data-import-flow]')) openImport();
});

// ---------- flow files: export, import, and an agent that writes one ----------

$('flow-export').addEventListener('click', async () => {
  if (!flow) return;
  await flushSave();
  const a = document.createElement('a');
  a.href = `/api/publish/flows/${encodeURIComponent(flow.id)}/export`;
  a.download = '';
  a.click();
});

const TASK = 'write a Neximus Publish flow file `neximus-flows.json` in this project folder that publishes (deploys) this project. Look at the project first (build scripts, Dockerfile or compose file, existing deploy notes) to pick the nodes';
const AFTER = 'When you are done, check the file with the dry run the guide describes, fix every problem it reports, and tell me which settings I still have to fill in (server, folders, URLs).';
let importAgents = [];

async function openImport() {
  $('flow-import-error').textContent = '';
  $('flow-import-result').textContent = '';
  $('flow-import-result').className = 'fi-result';
  const select = $('flow-import-agent');
  try {
    importAgents = (await api('GET', '/api/agents')).filter((a) => a.type !== 'terminal');
  } catch {
    importAgents = [];
  }
  const keep = select.value || recall('neximus.importAgent');
  select.innerHTML = importAgents.length
    ? importAgents.map((a) => `<option value="${a.id}" ${a.id === keep ? 'selected' : ''}>${escapeHtml(a.name)} - ${escapeHtml(a.folder)}</option>`).join('')
    : '<option value="">No agents yet (Agents menu)</option>';
  for (const id of ['flow-import-prompt', 'flow-import-guide', 'flow-import-load']) $(id).disabled = !importAgents.length;
  $('flow-import-dialog').showModal();
  $('flow-import-text').focus();
}

const importAgent = () => importAgents.find((a) => a.id === $('flow-import-agent').value) ?? null;
$('flow-import-agent').addEventListener('change', () => remember('neximus.importAgent', $('flow-import-agent').value));

async function copyText(text, what) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`${what} copied: paste it into the agent's CLI.`, 'ok');
  } catch {
    toast('The browser did not allow copying.', 'error');
  }
}

$('flow-import-prompt').addEventListener('click', async () => {
  const agent = importAgent();
  if (!agent) return;
  try {
    const res = await fetch(`/api/publish/agent-guide?agentId=${encodeURIComponent(agent.id)}`);
    if (!res.ok) throw new Error((await res.json().catch(() => null))?.error || `${res.status} ${res.statusText}`);
    copyText(`Please ${TASK}, following the guide below exactly. ${AFTER}\n\n---\n\n${await res.text()}`, 'Prompt with the guide');
  } catch (err) {
    toast(err.message, 'error');
  }
});

$('flow-import-guide').addEventListener('click', async () => {
  const agent = importAgent();
  if (!agent) return;
  try {
    const { path } = await api('POST', `/api/publish/agent-guide/${encodeURIComponent(agent.id)}`);
    copyText(`Read NEXIMUS-PUBLISH.md in this folder, then ${TASK}. ${AFTER}`, `Wrote ${path}. A short prompt`);
  } catch (err) {
    toast(err.message, 'error');
  }
});

$('flow-import-load').addEventListener('click', async () => {
  const agent = importAgent();
  if (!agent) return;
  try {
    const { path, text } = await api('GET', `/api/publish/agent-file/${encodeURIComponent(agent.id)}`);
    $('flow-import-text').value = text;
    toast(`Loaded ${path}`, 'ok');
    checkImport(true);
  } catch (err) {
    $('flow-import-error').textContent = err.message;
  }
});

$('flow-import-pick').addEventListener('click', () => $('flow-import-file').click());
$('flow-import-file').addEventListener('change', async () => {
  const file = $('flow-import-file').files?.[0];
  $('flow-import-file').value = '';
  if (!file) return;
  if (file.size > 8 * 1024 * 1024) return ($('flow-import-error').textContent = `${file.name} is larger than 8 MB.`);
  $('flow-import-text').value = await file.text();
  checkImport(true);
});
$('flow-import-check').addEventListener('click', () => checkImport(true));

// dryRun: only check the file; otherwise import it
async function sendImport(dryRun) {
  const res = await fetch(`/api/publish/import${dryRun ? '?dryRun=1' : ''}`, { method: 'POST', headers: { 'Content-Type': 'text/plain' }, body: $('flow-import-text').value });
  const data = await res.json().catch(() => null);
  if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
  return data;
}

function showImportResult(data) {
  const result = $('flow-import-result');
  const flows = data.flows.map((f) => `<b>${escapeHtml(f.name)}</b> (${f.nodes} node${f.nodes === 1 ? '' : 's'}, ${f.edges} wire${f.edges === 1 ? '' : 's'})`).join(', ');
  result.className = 'fi-result ok';
  result.innerHTML = `Ready to import: ${flows}${data.warnings.length ? `<ul>${data.warnings.map((w) => `<li>${escapeHtml(w)}</li>`).join('')}</ul>` : ''}`;
}

async function checkImport(quiet = false) {
  $('flow-import-error').textContent = '';
  $('flow-import-result').textContent = '';
  if (!$('flow-import-text').value.trim()) return quiet || ($('flow-import-error').textContent = 'Paste a flow file, choose one, or load the one an agent wrote.');
  try {
    showImportResult(await sendImport(true));
  } catch (err) {
    $('flow-import-error').textContent = err.message;
  }
}

$('flow-import-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  $('flow-import-error').textContent = '';
  if (!$('flow-import-text').value.trim()) return ($('flow-import-error').textContent = 'Paste a flow file, choose one, or load the one an agent wrote.');
  try {
    const data = await sendImport(false);
    $('flow-import-dialog').close();
    $('flow-import-text').value = '';
    toast(`Imported ${data.flows.map((f) => f.name).join(', ')}`, 'ok');
    await flushSave();
    await openFlow(data.flows[0].id);
    if (data.warnings.length) {
      ask({
        title: 'Imported: still to check',
        html: `<ul>${data.warnings.map((w) => `<li>${escapeHtml(w)}</li>`).join('')}</ul>`,
        buttons: [{ label: 'OK', value: 'ok', kind: 'primary' }],
      });
    }
  } catch (err) {
    $('flow-import-error').textContent = err.message;
  }
});
$('btn-import-flow').addEventListener('click', openImport);

$('flow-list').addEventListener('click', (e) => {
  const card = e.target.closest('.flow-card');
  if (card && card.dataset.id !== flowId) openFlow(card.dataset.id);
});
const search = $('flow-search');
search.addEventListener('input', () => {
  query = search.value.trim();
  renderFlowList();
});
search.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    search.value = '';
    query = '';
    renderFlowList();
    search.blur();
  } else if (e.key === 'Enter') {
    const first = $('flow-list').querySelector('.flow-card');
    if (first) openFlow(first.dataset.id);
  }
});

// closing the tab within the autosave delay: send the last change anyway
window.addEventListener('pagehide', () => {
  if (!dirty || !flow) return;
  fetch(`/api/publish/flows/${encodeURIComponent(flow.id)}`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ name: flow.name, active: flow.active, nodes: flow.nodes, edges: flow.edges }),
    keepalive: true,
  }).catch(() => {});
});
