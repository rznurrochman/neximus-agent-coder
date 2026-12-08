// "Publish with the agent" (the rocket of the desktop app's Workspace cards): a few questions (server, target folder,
// deploy method, trigger, what comes after the deploy), then the agent writes a Publish flow, typed into its CLI
// (the server watches neximus-flows.json in its folder) or in one background run of an agent CLI. The preview shows
// the flow, its problems and a dry run; Save keeps it inactive and linked to the agent. A dry run or a run of the
// linked flow that fails goes back to the same agent to fix (at most 3 times in a row). The server side is
// src/server/api_publish.rs (/api/publish/agent/...).
import { api } from './api.js';
import { contextMenu, openDialog } from './sql-api.js';
import { escapeHtml as esc, toast } from './ui.js';

const enc = encodeURIComponent;
let hooks = { openFlow: () => {}, visible: () => true };
let work = {}; // agent id -> { state: 'waiting' | 'ready' | 'idle', mode, problem, note, bad, attempts, retest }
let agentNames = {};
let previewOpen = false;
// the agents whose result opens the preview by itself once it is written (asked from this page)
const watching = new Set();

// (the styles of this module: a file of its own, linked once)
if (!document.querySelector('link[data-publish-agent]')) {
  const link = document.createElement('link');
  link.rel = 'stylesheet';
  link.href = '/css/publish-agent.css';
  link.dataset.publishAgent = '';
  document.head.append(link);
}

export function initPublishAgent(h) {
  hooks = { ...hooks, ...h };
  // the strip of what the agents are doing, above the flows
  const list = document.getElementById('flow-list');
  if (list && !document.getElementById('pagent-strip')) {
    const strip = document.createElement('div');
    strip.id = 'pagent-strip';
    strip.className = 'pagent-strip';
    strip.hidden = true;
    list.before(strip);
    strip.addEventListener('click', onStripClick);
  }
}

async function loadAgents() {
  try {
    const list = await api('GET', '/api/agents');
    agentNames = Object.fromEntries(list.map((a) => [a.id, a.name]));
    return list;
  } catch {
    return [];
  }
}

// The agents' work as the publish state says (/ws/events "publish", or /api/publish/state).
export function setAgentWork(map) {
  const before = work;
  work = map ?? {};
  if (Object.keys(work).some((id) => !agentNames[id])) loadAgents().then(renderStrip);
  renderStrip();
  for (const [id, w] of Object.entries(work)) {
    const was = before[id]?.state;
    if (w.state === 'ready' && was !== 'ready') {
      if (watching.has(id) && !previewOpen && hooks.visible()) {
        watching.delete(id);
        openPreview(id, 'ready');
      } else toast(`${agentNames[id] ?? 'The agent'} wrote its flow: Review it in Publish`, 'ok');
    }
    if (w.note && w.note !== before[id]?.note) toast(`${agentNames[id] ?? 'Agent'}: ${w.note}`, w.bad ? 'error' : 'ok');
  }
}

function renderStrip() {
  const strip = document.getElementById('pagent-strip');
  if (!strip) return;
  const rows = Object.entries(work).filter(([, w]) => w.state !== 'idle' || w.note);
  strip.hidden = !rows.length;
  strip.innerHTML = rows
    .map(([id, w]) => {
      const name = esc(agentNames[id] ?? 'Agent');
      let text = '';
      let actions = '';
      if (w.state === 'waiting') {
        text = w.mode === 'background' ? `${esc(w.cli ?? 'An agent CLI')} writes the flow in the background…` : 'writes the flow in its CLI…';
        if (w.problem) text += `<br /><span class="terr">${esc(w.problem)}</span>`;
        actions = `${w.problem ? `<button type="button" class="btn tiny" data-pa-show="${id}">Show the file</button>` : ''}<button type="button" class="btn tiny" data-pa-stop="${id}">Stop</button>`;
      } else if (w.state === 'ready') {
        text = `its flow is ready${w.retest ? ' (fixed: it is tested at once)' : ''}`;
        actions = `<button type="button" class="btn tiny primary" data-pa-review="${id}">Review</button><button type="button" class="btn tiny" data-pa-stop="${id}">Dismiss</button>`;
      } else {
        text = `<span class="${w.bad ? 'terr' : 'muted'}">${esc(w.note)}</span>`;
        actions = `<button type="button" class="btn tiny" data-pa-stop="${id}" title="Hide this note">✕</button>`;
      }
      return `<div class="pagent-row" data-state="${esc(w.state)}"><span class="pagent-icon" aria-hidden="true">🚀</span><div class="pagent-text"><b>${name}</b> ${text}</div><div class="pagent-actions">${actions}</div></div>`;
    })
    .join('');
}

async function onStripClick(e) {
  const b = e.target.closest('button');
  if (!b) return;
  try {
    if (b.dataset.paReview) await openPreview(b.dataset.paReview, 'ready');
    else if (b.dataset.paShow) await openPreview(b.dataset.paShow, 'file');
    else if (b.dataset.paStop) {
      await api('POST', `/api/publish/agent/${enc(b.dataset.paStop)}/stop`);
      watching.delete(b.dataset.paStop);
      delete work[b.dataset.paStop];
      renderStrip();
    }
  } catch (err) {
    toast(err.message, 'error');
  }
}

// ---------- the questions ----------

const options = (list, value) => list.map(([v, l]) => `<option value="${esc(v)}" ${v === value ? 'selected' : ''}>${esc(l)}</option>`).join('');

// Opens the questions for an agent (or a picker of agents first). edit: change the agent's linked flow.
export async function openPublishAgent(agentId = null, { edit = null } = {}) {
  const agents = (await loadAgents()).filter((a) => a.folder);
  if (!agents.length) return toast('Add an agent first: the agent writes the flow for its own folder.', 'error');
  let id = agentId && agents.some((a) => a.id === agentId) ? agentId : agents[0].id;
  let info = null;
  const load = async (d) => {
    info = await api('GET', `/api/publish/agent/${enc(id)}`);
    d.querySelector('[data-pa-form]').innerHTML = formHtml(info, edit ?? Boolean(info.linked));
    sync(d);
  };
  const result = await openDialog({
    title: 'Publish with the agent',
    width: 'mid',
    html: `
      <p class="muted">The agent looks at its project and writes a Publish flow for it. You see the flow, its problems and a dry run before anything is saved; a saved flow stays inactive until you switch it on.</p>
      <label class="field"><span>Agent</span><select name="agent">${agents.map((a) => `<option value="${esc(a.id)}" ${a.id === id ? 'selected' : ''}>${esc(a.name)} · ${esc(a.folder)}</option>`).join('')}</select></label>
      <div data-pa-form><p class="muted">Loading…</p></div>`,
    buttons: [{ label: 'Ask the agent', value: 'ok', kind: 'primary' }],
    setup: (d) => {
      d.querySelector('[name=agent]').addEventListener('change', (e) => {
        id = e.target.value;
        load(d).catch((err) => toast(err.message, 'error'));
      });
      d.addEventListener('change', (e) => {
        if (e.target.name !== 'agent') sync(d);
        if (e.target.name === 'cronPreset' && e.target.value) {
          d.querySelector('[name=cron]').value = e.target.value;
          e.target.value = '';
          cronNext(d);
        }
      });
      d.addEventListener('input', (e) => e.target.name === 'cron' && cronNext(d));
      d.addEventListener('click', (e) => {
        const b = e.target.closest('[data-pa-linked]');
        if (!b) return;
        const what = b.dataset.paLinked;
        d.close();
        if (what === 'open') hooks.openFlow(info.linked.id);
        else if (what === 'test') openPreview(id, 'linked');
        else if (what === 'run') publishNow(info.linked);
      });
      load(d).catch((err) => toast(err.message, 'error'));
    },
    submit: async (_v, d) => {
      if (!info) return false;
      const q = (n) => d.querySelector(`[name=${n}]`);
      const answers = {
        mode: info.onlyBackground ? 'background' : d.querySelector('[name=mode]:checked')?.value ?? 'cli',
        cli: q('cli')?.value ?? '',
        server: q('server').value,
        target: q('target').value.trim(),
        method: q('method').value,
        trigger: q('trigger').value,
        cron: q('cron').value.trim(),
        branch: q('branch').value.trim(),
        restart: q('restart').value,
        restartName: q('restartName').value.trim(),
        healthUrl: q('healthUrl').value.trim(),
        notify: q('notify').checked,
        rollback: q('rollback').checked,
      };
      const res = await api('POST', `/api/publish/agent/${enc(id)}/ask`, { answers, edit: q('what')?.value === 'edit' });
      return { id, res };
    },
  });
  if (!result) return;
  watching.add(result.id);
  toast(result.res.mode === 'background' ? `${result.res.cli} writes the flow in the background` : `Asked ${agentNames[result.id] ?? 'the agent'} in its CLI: the preview opens once ${result.res.file} is written`, 'ok');
}

function formHtml(info, edit) {
  const a = info.answers;
  const linked = info.linked;
  const servers = info.servers.map((s) => [s.id, `${s.name} (${s.username ? `${s.username}@` : ''}${s.host})`]);
  return `
    ${
      linked
        ? `<div class="pagent-linked"><div><b>${esc(linked.name)}</b> <span class="muted">· ${esc(linked.text)}${linked.autoFix ? ' · auto-fix on' : ''}</span></div>
           <div class="input-row wrap"><button type="button" class="btn small" data-pa-linked="run">${linked.running ? '■ Stop' : '▶ Publish now'}</button><button type="button" class="btn small" data-pa-linked="test">Test (dry run)…</button><button type="button" class="btn small" data-pa-linked="open">Open in Publish</button></div>
           <label class="field"><span>What the agent does</span><select name="what"><option value="edit" ${edit ? 'selected' : ''}>Change ${esc(linked.name)}</option><option value="new" ${edit ? '' : 'selected'}>Write a new flow</option></select></label></div>`
        : ''
    }
    ${
      info.onlyBackground
        ? `<p class="muted">${esc(info.agent.name)} is a shell: an agent CLI writes the flow in the background.</p>`
        : `<div class="field"><span>How</span><div class="pagent-radios">
            <label class="check"><input type="radio" name="mode" value="cli" ${a.mode !== 'background' ? 'checked' : ''} /><span>In its CLI${info.agent.live ? '' : ' (started for it)'}: you can talk to it</span></label>
            <label class="check"><input type="radio" name="mode" value="background" ${a.mode === 'background' ? 'checked' : ''} ${info.clis.length ? '' : 'disabled'} /><span>In the background (one run, no terminal)</span></label></div></div>`
    }
    <label class="field" data-show="background"><span>Agent CLI for the background run</span><select name="cli">${info.clis.length ? options(info.clis.map((c) => [c, c]), a.cli || info.clis[0]) : '<option value="">none installed</option>'}</select></label>
    <div class="pagent-grid">
      <label class="field"><span>Server</span><select name="server"><option value="">None yet: the agent leaves a placeholder</option>${options(servers, a.server)}</select></label>
      <label class="field"><span>Target folder on the server</span><input name="target" value="${esc(a.target)}" placeholder="/var/www/my-app (empty: the agent picks one)" spellcheck="false" /></label>
      <label class="field"><span>Deploy method</span><select name="method">${options(info.methods, a.method)}</select></label>
      <label class="field"><span>Trigger</span><select name="trigger">${options(info.triggers, a.trigger)}</select></label>
      <div class="field" data-show="schedule"><span>Cron expression</span><div class="input-row"><input name="cron" value="${esc(a.cron)}" spellcheck="false" /><select name="cronPreset" title="Presets"><option value="">Presets…</option>${options(info.cronPresets, '')}</select></div><small class="fhelp" data-cron-next></small></div>
      <label class="field" data-show="branch"><span>Branch</span><input name="branch" value="${esc(a.branch)}" placeholder="main" spellcheck="false" /></label>
      <label class="field"><span>After the deploy, restart</span><select name="restart">${options(info.restarts, a.restart)}</select></label>
      <label class="field" data-show="restartName"><span>Its name</span><input name="restartName" value="${esc(a.restartName)}" placeholder="my-app" spellcheck="false" /></label>
      <label class="field pagent-wide"><span>Health check URL (optional)</span><input name="healthUrl" value="${esc(a.healthUrl)}" placeholder="https://example.com/health" spellcheck="false" /></label>
    </div>
    <label class="check"><input type="checkbox" name="notify" ${a.notify ? 'checked' : ''} /><span>Notify me when it is published (or failed)</span></label>
    <label class="check"><input type="checkbox" name="rollback" ${a.rollback ? 'checked' : ''} /><span>Roll back when the deploy fails</span></label>`;
}

function sync(d) {
  const q = (n) => d.querySelector(`[name=${n}]`);
  if (!q('trigger')) return;
  const mode = d.querySelector('[name=mode]:checked')?.value ?? 'background';
  const show = {
    background: mode === 'background',
    schedule: q('trigger').value === 'schedule',
    branch: q('trigger').value === 'commit' || q('method').value === 'git',
    restartName: q('restart').value !== 'none',
  };
  for (const el of d.querySelectorAll('[data-show]')) el.hidden = !show[el.dataset.show];
  if (show.schedule) cronNext(d);
}

let cronTimer = null;
function cronNext(d) {
  clearTimeout(cronTimer);
  cronTimer = setTimeout(async () => {
    const out = d.querySelector('[data-cron-next]');
    const expr = d.querySelector('[name=cron]')?.value ?? '';
    if (!out) return;
    try {
      const { next } = await api('GET', `/api/publish/cron?expr=${enc(expr)}`);
      out.textContent = next.length ? `Next: ${next.map((t) => new Date(t).toLocaleString([], { weekday: 'short', hour: '2-digit', minute: '2-digit' })).join(' · ')}` : 'Never runs.';
      out.classList.remove('terr');
    } catch (err) {
      out.textContent = err.message;
      out.classList.add('terr');
    }
  }, 250);
}

async function publishNow(linked) {
  try {
    if (linked.running) {
      const st = await api('GET', '/api/publish/state');
      const live = st.running.find((r) => r.flowId === linked.id);
      if (live) await api('POST', `/api/publish/runs/${enc(live.id)}/cancel`);
      toast('Stopping the publish…', 'ok');
    } else {
      await api('POST', `/api/publish/flows/${enc(linked.id)}/run`, {});
      toast(`Publishing ${linked.name}`, 'ok');
    }
  } catch (err) {
    toast(err.message, 'error');
  }
}

// The menu of a flow linked to an agent (the flow's toolbar).
export function flowAgentMenu(x, y, flow, onAutoFix) {
  const name = agentNames[flow.agentId] ?? 'the agent';
  contextMenu(x, y, [
    { label: `Change it with ${name}…`, run: () => openPublishAgent(flow.agentId, { edit: true }) },
    { label: 'Test it with the agent (dry run)…', run: () => openPreview(flow.agentId, 'linked') },
    '-',
    { label: `${flow.autoFix === false ? 'Turn on' : 'Turn off'}: ${name} fixes failed runs`, run: () => onAutoFix(flow.autoFix === false) },
    { label: 'Write a new flow with the agent…', run: () => openPublishAgent(flow.agentId, { edit: false }) },
  ]);
}

export const agentName = (id) => agentNames[id];
loadAgents();

// ---------- the preview ----------

const DRY_ICONS = { success: ['✓', 'ok'], failed: ['✗', 'bad'], skipped: ['»', 'muted'], running: ['…', 'run'], cancelled: ['–', 'muted'] };

// from: "ready" (what the agent wrote), "file" (its neximus-flows.json, problems and all), "linked" (its saved flow)
export async function openPreview(agentId, from = 'ready') {
  if (previewOpen) return;
  let data;
  try {
    data = await api('POST', `/api/publish/agent/${enc(agentId)}/preview`, { from });
  } catch (err) {
    return toast(err.message, 'error');
  }
  previewOpen = true;
  let dry = null; // { id, result }
  let pollTimer = null;
  let closing = null; // what to do after the dialog closed
  const flow = data.flow;
  const intro = `From ${esc(data.agent.name)} (${esc(data.source)}). Saved only when you click Save: ${data.replaceName ? `it replaces <b>${esc(data.replaceName)}</b>` : `linked to ${esc(data.agent.name)}`}, inactive (switch it on in Publish).${data.attempts ? ` Fixed by the agent: attempt ${data.attempts} of ${data.maxAutoFix}.` : ''}`;
  const problems = data.problems.length
    ? `<div class="pagent-problems"><b>Problems in the file</b><ul>${data.problems.map((p) => `<li>${esc(p)}</li>`).join('')}</ul></div>`
    : `<p class="pagent-ok">No problems in the file${data.count > 1 ? ` (only the first of its ${data.count} flows is used)` : ''}.</p>`;
  const warnings = data.warnings.length ? `<div class="pagent-warn"><b>Still to check</b><ul>${data.warnings.map((w) => `<li>${esc(w)}</li>`).join('')}</ul></div>` : '';
  const pollDry = async (d) => {
    clearTimeout(pollTimer);
    if (!dry || !d.open) return;
    try {
      const r = await api('GET', `/api/publish/dry-run/${enc(dry.id)}`);
      dry.result = r;
      drawDry(d, r);
      if (!r.done) {
        pollTimer = setTimeout(() => pollDry(d), 400);
        return;
      }
      setBusy(d, false);
      if (r.run.state === 'failed' && d.querySelector('[name=auto]')?.checked) {
        try {
          const fix = await api('POST', `/api/publish/agent/${enc(agentId)}/fix`, { flow, why: r.failure, dry: true, replace: data.replace, auto: true });
          toast(`The dry run failed: asking the agent to fix it (${fix.attempt}/${fix.max})`, 'ok');
          closing = 'fixing';
          d.close();
        } catch (err) {
          d.querySelector('[data-error]').textContent = err.message;
        }
      }
    } catch (err) {
      setBusy(d, false);
      d.querySelector('[data-error]').textContent = err.message;
    }
  };
  const startDry = async (d) => {
    if (!flow) return;
    setBusy(d, true);
    try {
      const r = await api('POST', '/api/publish/dry-run', { flow, agentId });
      dry = { id: r.id, result: null };
      pollDry(d);
    } catch (err) {
      setBusy(d, false);
      d.querySelector('[data-error]').textContent = err.message;
    }
  };
  const saved = await openDialog({
    title: flow ? `Preview: ${flow.name}` : "The agent's flow file",
    width: 'wide',
    html: `
      <p class="muted">${intro}</p>
      ${flow ? `<div class="pagent-graph" data-graph>${graphSvg(flow)}</div>` : ''}
      ${problems}${warnings}
      <div class="pagent-dry" data-dry hidden></div>
      <label class="check"><input type="checkbox" name="auto" ${data.autoFix ? 'checked' : ''} /><span>Auto-fix with the agent: a failed dry run or run goes back to ${esc(data.agent.name)} (at most ${data.maxAutoFix} times in a row)</span></label>
      <details class="pagent-json"><summary>The file</summary><pre>${esc(data.text)}</pre></details>`,
    buttons: [
      ...(flow ? [{ label: 'Save', value: 'save', kind: 'primary' }] : []),
      ...(flow ? [{ label: 'Test (dry run)', value: 'test' }] : []),
      { label: 'Ask the agent to fix', value: 'fix' },
    ],
    setup: (d) => {
      if (data.retest && flow) startDry(d);
    },
    submit: async (value, d) => {
      if (value === 'test') {
        startDry(d);
        return false;
      }
      if (value === 'fix') {
        const why = dry?.result?.run?.state === 'failed' ? dry.result.failure : data.problems.length ? `Problems Neximus found in the file:\n${data.problems.join('\n')}` : '';
        if (!why) throw new Error(flow ? 'Nothing to fix yet: run Test (dry run) first.' : 'Nothing to fix.');
        const fix = await api('POST', `/api/publish/agent/${enc(agentId)}/fix`, { flow, why, dry: Boolean(dry), replace: data.replace, auto: false });
        closing = 'fixing';
        toast(`Asked ${data.agent.name} to fix the flow (${fix.attempt}/${fix.max})`, 'ok');
        return 'fix';
      }
      const s = await api('POST', `/api/publish/agent/${enc(agentId)}/save`, { flow, autoFix: d.querySelector('[name=auto]').checked, replace: data.replace });
      return s;
    },
  });
  clearTimeout(pollTimer);
  previewOpen = false;
  if (closing === 'fixing') watching.add(agentId);
  if (saved && saved !== 'fix' && saved.id) {
    toast(`Saved ${saved.name} (inactive), linked to ${data.agent.name}`, 'ok');
    hooks.openFlow(saved.id, { reload: true });
  }
}

function setBusy(d, busy) {
  const b = d.querySelector('.dialog-actions [data-value=test]');
  if (b) {
    b.disabled = busy;
    b.textContent = busy ? 'Testing…' : 'Test (dry run)';
  }
}

function drawDry(d, r) {
  const box = d.querySelector('[data-dry]');
  box.hidden = false;
  const state = r.done ? r.run.state : 'running';
  box.innerHTML = `<b>Dry run</b> <span class="muted">every node checks what it needs; nothing is changed</span> <span class="pagent-dry-state" data-state="${esc(state)}">${esc(state === 'success' ? 'passed' : state)}</span>
    <ul>${r.lines
      .map((l) => {
        const [icon, cls] = DRY_ICONS[l.state] ?? ['·', 'muted'];
        return `<li><span class="pagent-dot ${cls}">${icon}</span><span class="pagent-node">${esc(l.name)}</span>${l.note ? `<small>${esc(l.note.slice(0, 400))}</small>` : ''}</li>`;
      })
      .join('')}</ul>`;
  const g = d.querySelector('[data-graph]');
  if (g && r.run.snapshot?.nodes) g.innerHTML = graphSvg(r.run.snapshot, r.run.nodes);
}

// The flow as a small read-only drawing (node boxes and wires), with the states of a dry run.
function graphSvg(flow, states = {}) {
  if (!flow?.nodes?.length) return '';
  const W = 190;
  const H = 52;
  const xs = flow.nodes.map((n) => n.x ?? 0);
  const ys = flow.nodes.map((n) => n.y ?? 0);
  const minX = Math.min(...xs) - 20;
  const minY = Math.min(...ys) - 20;
  const width = Math.max(...xs) - minX + W + 40;
  const height = Math.max(...ys) - minY + H + 40;
  const byId = Object.fromEntries(flow.nodes.map((n) => [n.id, n]));
  const wires = (flow.edges ?? [])
    .map((e) => {
      const a = byId[e.from];
      const b = byId[e.to];
      if (!a || !b) return '';
      const x1 = a.x - minX + W;
      const y1 = a.y - minY + H / 2;
      const x2 = b.x - minX;
      const y2 = b.y - minY + H / 2;
      const dx = Math.max(40, Math.abs(x2 - x1) / 2);
      return `<path class="pw ${esc(e.port)}" d="M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}" />`;
    })
    .join('');
  const boxes = flow.nodes
    .map((n) => {
      const st = states?.[n.id]?.state ?? '';
      const x = n.x - minX;
      const y = n.y - minY;
      const label = n.name.length > 24 ? `${n.name.slice(0, 23)}…` : n.name;
      return `<g class="pn" data-state="${esc(st)}"><rect x="${x}" y="${y}" width="${W}" height="${H}" rx="6" /><text x="${x + 12}" y="${y + 22}" class="pn-name">${esc(label)}</text><text x="${x + 12}" y="${y + 40}" class="pn-type">${esc(n.type)}${st && st !== 'idle' ? ` · ${esc(st)}` : ''}</text></g>`;
    })
    .join('');
  return `<svg viewBox="0 0 ${width} ${height}" preserveAspectRatio="xMidYMid meet" role="img" aria-label="The flow">${wires}${boxes}</svg>`;
}
