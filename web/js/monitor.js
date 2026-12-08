import { onThemeChange } from './appearance.js';
import { api } from './api.js';
import { ask, confirmHostKey } from './files.js';
import { askLocalSudo } from './sudo.js';
import { escapeHtml, formatBytes, toast } from './ui.js';
import { contextMenu, copyText } from './sql-api.js';
import { createBulk } from './bulk.js';

// Monitor menu: a btop-like view of the saved SSH servers (and this machine on Linux). The overview shows one card per
// machine from the 'monitor' event; the detail view polls /api/monitor/:id/live every 1.5 s while it is open.

const $ = (id) => document.getElementById(id);
const POLL_MS = 1500;
const LIVE_POINTS = 160; // ~4 minutes of live samples per graph
const HISTORY_REFRESH_MS = 30000;

let state = { machines: [], config: { targets: [], alerts: [] }, firing: [], events: [], metrics: {} };
let shown = false;
let detail = null; // { id, data, buffer: [], range: 'live', history, historyAt, timer, procSort, procDesc, procFilter, tree }
let pingTimer = null;
let seenEvent = null; // the newest alert event already shown
let root = null;
let restored = false; // the last open detail was opened again (once per page)

const recall = (key, fallback) => {
  try {
    return localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
};
const remember = (key, value) => {
  try {
    localStorage.setItem(key, value);
  } catch {
    // not remembered
  }
};

// ---------- formatting ----------

const pct = (v) => (v === null || v === undefined ? '–' : `${Math.round(v)}%`);
const rateText = (v) => `${formatBytes(Math.max(0, v ?? 0))}/s`;
function uptimeText(s) {
  if (!s) return '–';
  const d = Math.floor(s / 86400);
  const h = Math.floor((s % 86400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  return d ? `${d}d ${h}h` : h ? `${h}h ${m}m` : `${m}m`;
}
const level = (v) => (v >= 90 ? 'high' : v >= 70 ? 'mid' : 'low');
const bar = (v, label = '') => `<span class="mbar" title="${escapeHtml(label || pct(v))}"><span style="width:${Math.min(100, Math.max(0, v ?? 0))}%" data-level="${level(v ?? 0)}"></span></span>`;

// ---------- graphs (canvas) ----------

const cssVar = (name, fallback) => getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;

// series: [{ points: [[t, v]], color }]; opts: { max (fixed, else auto), from, to, format }
function drawGraph(canvas, series, { max = null, from = null, to = null, format = (v) => String(Math.round(v)) } = {}) {
  if (!canvas) return;
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth;
  const h = canvas.clientHeight;
  if (!w || !h) return;
  if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
  }
  const ctx = canvas.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const all = series.flatMap((s) => s.points);
  const t0 = from ?? Math.min(...all.map((p) => p[0]), Date.now() - 60000);
  const t1 = to ?? Math.max(...all.map((p) => p[0]), Date.now());
  const top = max ?? Math.max(1, ...all.map((p) => p[1] ?? 0)) * 1.15;
  const grid = cssVar('--line', '#12203a');
  ctx.strokeStyle = grid;
  ctx.lineWidth = 1;
  for (let i = 1; i < 4; i++) {
    const y = Math.round((h * i) / 4) + 0.5;
    ctx.beginPath();
    ctx.moveTo(0, y);
    ctx.lineTo(w, y);
    ctx.stroke();
  }
  const x = (t) => ((t - t0) / Math.max(1, t1 - t0)) * w;
  const y = (v) => h - 2 - (Math.min(top, Math.max(0, v)) / top) * (h - 4);
  for (const s of series) {
    const pts = s.points.filter((p) => p[1] !== null && p[1] !== undefined && p[0] >= t0);
    if (pts.length < 2) continue;
    ctx.beginPath();
    pts.forEach((p, i) => (i ? ctx.lineTo(x(p[0]), y(p[1])) : ctx.moveTo(x(p[0]), y(p[1]))));
    ctx.strokeStyle = s.color;
    ctx.lineWidth = 1.5;
    ctx.lineJoin = 'round';
    ctx.stroke();
    ctx.lineTo(x(pts.at(-1)[0]), h);
    ctx.lineTo(x(pts[0][0]), h);
    ctx.closePath();
    const grad = ctx.createLinearGradient(0, 0, 0, h);
    grad.addColorStop(0, `${s.color}55`);
    grad.addColorStop(1, `${s.color}05`);
    ctx.fillStyle = grad;
    ctx.fill();
  }
  ctx.fillStyle = cssVar('--muted', '#64748f');
  ctx.font = '10px ui-monospace, monospace';
  ctx.fillText(format(top), 4, 11);
}

function sparkSvg(points, key, color, max = 100) {
  const vals = points.map((p) => p[key]).filter((v) => v !== null && v !== undefined);
  if (vals.length < 2) return '<svg class="mspark" viewBox="0 0 100 24" preserveAspectRatio="none"></svg>';
  const top = max ?? Math.max(1, ...vals) * 1.1;
  const d = vals.map((v, i) => `${((i / (vals.length - 1)) * 100).toFixed(1)},${(23 - (Math.min(top, v) / top) * 22).toFixed(1)}`).join(' ');
  return `<svg class="mspark" viewBox="0 0 100 24" preserveAspectRatio="none"><polyline points="0,24 ${d} 100,24" fill="${color}22" stroke="none"/><polyline points="${d}" fill="none" stroke="${color}" stroke-width="1.4" vector-effect="non-scaling-stroke"/></svg>`;
}

const COLORS = { cpu: '#6ea2ff', mem: '#a78bfa', swap: '#f472b6', rx: '#34d399', tx: '#fbbf24', read: '#38bdf8', write: '#fb923c', gpu: '#4ade80' };

// ---------- overview ----------

function renderOverview() {
  const body = $('mon-body');
  const machines = state.machines;
  $('mon-title').textContent = 'All machines';
  $('mon-back').hidden = true;
  $('mon-ranges').hidden = true;
  $('mon-machine-tools').hidden = true;
  if (!machines.length) {
    body.innerHTML = `<div class="mon-empty"><b>No machines to watch yet</b><p>Add a Linux server in the SSH menu (<b>+ Add server</b>). ${state.supported === false ? '' : ''}</p></div>`;
    return;
  }
  const firingBy = new Map();
  for (const f of state.firing) firingBy.set(f.host, (firingBy.get(f.host) ?? 0) + 1);
  body.innerHTML = `
    ${state.firing.length ? `<div class="mon-firing">${state.firing.map((f) => `<span class="pill" style="--c:var(--bad)">${escapeHtml(f.hostName)}: ${escapeHtml(state.metrics[f.metric]?.label ?? f.metric)}${f.metric === 'offline' ? '' : ` ${Math.round(f.value ?? 0)}${state.metrics[f.metric]?.unit ?? ''}`}</span>`).join('')}</div>` : ''}
    <div class="mon-grid">${machines.map((m) => cardHtml(m, firingBy.get(m.id) ?? 0)).join('')}</div>
    ${eventsHtml()}`;
}

function cardHtml(m, firing) {
  const s = m.summary;
  const stale = m.at && Date.now() - m.at > 60000;
  const status = m.error
    ? `<span class="mstate bad" title="${escapeHtml(m.error)}">${m.hostKey ? 'host key not trusted' : 'unreachable'}</span>`
    : !m.monitored
      ? '<span class="mstate">monitoring off</span>'
      : s && !stale
        ? '<span class="mstate ok">live</span>'
        : '<span class="mstate">waiting...</span>';
  const info = m.info ? `${escapeHtml(m.info.distro ?? 'Linux')} · ${m.info.cores} cores${s ? ` · up ${uptimeText(s.uptime)}` : ''}` : escapeHtml(m.local ? 'The machine Neximus runs on' : m.target ?? '');
  return `
    <div class="mon-card ${firing ? 'alerting' : ''}" data-open="${escapeHtml(m.id)}" style="--c:${escapeHtml(m.color)}" tabindex="0">
      <div class="mc-head">
        <span class="type-dot"></span><b class="ellipsis" title="${escapeHtml(m.name)}">${escapeHtml(m.name)}</b>
        <span class="spacer"></span>${status}
        <label class="switch" title="${m.monitored ? 'Monitoring on: history and alerts, also when this page is closed' : 'Turn on to keep history and check alerts in the background'}" data-stop>
          <input type="checkbox" data-monitor="${escapeHtml(m.id)}" ${m.monitored ? 'checked' : ''} /><span class="track"></span>
        </label>
      </div>
      <div class="mc-info muted ellipsis">${info}</div>
      ${
        s
          ? `<div class="mc-rows">
              <div class="mc-row"><i>CPU</i>${bar(s.cpu)}<b>${pct(s.cpu)}</b></div>
              <div class="mc-row"><i>MEM</i>${bar(s.mem, `${formatBytes(s.memUsed)} of ${formatBytes(s.memTotal)}`)}<b>${pct(s.mem)}</b></div>
              <div class="mc-row"><i>DISK</i>${bar(s.disk ?? 0, 'Fullest mount')}<b>${pct(s.disk)}</b></div>
              ${s.gpu !== null ? `<div class="mc-row"><i>GPU</i>${bar(s.gpu)}<b>${pct(s.gpu)}</b></div>` : ''}
              <div class="mc-net"><span title="Received">▼ ${rateText(s.rx)}</span><span title="Sent">▲ ${rateText(s.tx)}</span><span title="Load average (1, 5, 15 min)">load ${s.load.map((l) => l.toFixed(2)).join(' ')}</span>${s.temp ? `<span title="CPU temperature">${Math.round(s.temp)}°C</span>` : ''}</div>
            </div>
            ${sparkSvg(m.spark, 'cpu', COLORS.cpu)}`
          : `<div class="mc-off muted">${m.error ? escapeHtml(m.error) : m.monitored ? 'Connecting...' : 'Click to look at it live, or turn monitoring on for history and alerts.'}</div>`
      }
    </div>`;
}

function eventsHtml() {
  if (!state.events.length) return '';
  return `<section class="mon-events">
      <div class="mon-sec-head"><b>Recent alerts</b><span class="spacer"></span><button class="btn small" data-clear-events>Clear</button></div>
      ${state.events
        .slice(0, 12)
        .map((e) => `<div class="mev ${e.kind}"><span class="mev-dot"></span><span class="muted">${new Date(e.at).toLocaleString()}</span><span>${escapeHtml(e.message)}</span></div>`)
        .join('')}
    </section>`;
}

// ---------- detail ----------

function openDetail(id) {
  closeDetail();
  detail = { id, data: null, buffer: [], range: recall('neximus.monRange', 'live'), history: null, historyAt: 0, procSort: recall('neximus.monSort', 'cpu'), procDesc: true, procFilter: '', tree: recall('neximus.monTree', '0') === '1', timer: null };
  skeleton();
  poll();
  detail.timer = setInterval(poll, POLL_MS);
}

function closeDetail() {
  if (detail?.timer) clearInterval(detail.timer);
  detail = null;
}

async function poll() {
  const d = detail;
  if (!d || !shown) return;
  try {
    const data = await api('GET', `/api/monitor/${encodeURIComponent(d.id)}/live`);
    if (detail !== d) return;
    d.data = data;
    const s = data.sample;
    if (s && !s.first && d.buffer.at(-1)?.at !== s.at) {
      d.buffer.push({ at: s.at, cpu: s.cpu.total, cores: s.cpu.cores, mem: s.mem.pct, swap: s.swap.pct, rx: s.net.rx, tx: s.net.tx, read: s.disk.read, write: s.disk.write, gpu: s.gpus.length ? Math.max(...s.gpus.map((g) => g.util ?? 0)) : null });
      if (d.buffer.length > LIVE_POINTS) d.buffer.shift();
    }
    if (d.range !== 'live' && Date.now() - d.historyAt > HISTORY_REFRESH_MS) loadHistory();
    renderDetail();
  } catch (err) {
    if (detail === d) {
      d.data = { ...(d.data ?? {}), error: err.message };
      renderDetail();
    }
  }
}

async function loadHistory() {
  const d = detail;
  if (!d || d.range === 'live') return;
  d.historyAt = Date.now();
  try {
    const h = await api('GET', `/api/monitor/${encodeURIComponent(d.id)}/history?range=${d.range}`);
    if (detail === d) {
      d.history = h;
      renderGraphs();
    }
  } catch (err) {
    toast(err.message, 'error');
  }
}

function skeleton() {
  const m = state.machines.find((x) => x.id === detail.id);
  $('mon-title').textContent = m?.name ?? detail.id;
  $('mon-back').hidden = false;
  $('mon-ranges').hidden = false;
  $('mon-machine-tools').hidden = false;
  renderRanges();
  $('mon-body').innerHTML = `
    <div class="mon-detail">
      <div class="mon-status" id="md-status"></div>
      <section class="mpanel mp-cpu">
        <div class="mp-head"><b>CPU</b><span class="muted" id="md-cpu-model"></span><span class="spacer"></span><b class="mp-big" id="md-cpu-pct"></b></div>
        <div class="mp-cpu-body">
          <div class="mp-graph"><canvas id="md-g-cpu"></canvas></div>
          <div class="mp-side">
            <div class="mp-cores" id="md-cores"></div>
            <div class="mp-kv" id="md-cpu-kv"></div>
          </div>
        </div>
      </section>
      <section class="mpanel">
        <div class="mp-head"><b>Memory</b><span class="spacer"></span><b class="mp-big" id="md-mem-pct"></b></div>
        <div class="mp-graph small"><canvas id="md-g-mem"></canvas></div>
        <div id="md-mem"></div>
      </section>
      <section class="mpanel">
        <div class="mp-head"><b>Network</b><span class="spacer"></span><span class="mp-legend"><i style="--c:${COLORS.rx}"></i>in <i style="--c:${COLORS.tx}"></i>out</span></div>
        <div class="mp-graph small"><canvas id="md-g-net"></canvas></div>
        <div id="md-net"></div>
      </section>
      <section class="mpanel">
        <div class="mp-head"><b>Disks</b><span class="spacer"></span><span class="mp-legend"><i style="--c:${COLORS.read}"></i>read <i style="--c:${COLORS.write}"></i>write</span></div>
        <div class="mp-graph small"><canvas id="md-g-disk"></canvas></div>
        <div id="md-disk"></div>
      </section>
      <section class="mpanel" id="md-gpu-panel" hidden>
        <div class="mp-head"><b>GPU</b></div>
        <div id="md-gpu"></div>
      </section>
      <section class="mpanel mp-wide" id="md-docker-panel" hidden>
        <div class="mp-head"><b>Docker containers</b><span class="spacer"></span><span class="muted" id="md-docker-note"></span></div>
        <div class="mtable-wrap"><table class="mtable" id="md-docker"></table></div>
      </section>
      <section class="mpanel mp-wide mp-procs">
        <div class="mp-head">
          <b>Processes</b><span class="muted" id="md-proc-count"></span><span class="spacer"></span>
          <input type="search" id="md-proc-filter" placeholder="Filter name, command, user, pid...  ( / )" spellcheck="false" autocomplete="off" />
          <label class="check small"><input type="checkbox" id="md-proc-tree" ${detail.tree ? 'checked' : ''} /><span>Tree</span></label>
        </div>
        <div class="bulk-bar" id="md-proc-bulk"></div>
        <div class="mtable-wrap procs" id="md-procs-wrap"><table class="mtable" id="md-procs"></table></div>
      </section>
    </div>`;
  procBulk.attach($('md-procs-wrap'), $('md-proc-bulk'));
  $('md-proc-filter').addEventListener('input', (e) => {
    detail.procFilter = e.target.value.trim().toLowerCase();
    renderProcs();
  });
  $('md-proc-tree').addEventListener('change', (e) => {
    detail.tree = e.target.checked;
    remember('neximus.monTree', detail.tree ? '1' : '0');
    renderProcs();
  });
  if (detail.range !== 'live') loadHistory();
}

function renderRanges() {
  $('mon-ranges').innerHTML = ['live', '1h', '6h', '24h', '7d']
    .map((r) => `<button class="chip ${detail?.range === r ? 'active' : ''}" data-range="${r}" title="${r === 'live' ? 'The last few minutes, every 1.5 s' : `History of the last ${r} (monitoring on)`}">${r === 'live' ? 'Live' : r}</button>`)
    .join('');
}

function renderDetail() {
  if (!detail) return;
  const d = detail.data ?? {};
  const s = d.sample;
  const m = state.machines.find((x) => x.id === detail.id);
  const statusEl = $('md-status');
  if (!statusEl) return;
  const monitored = m?.monitored;
  $('mon-monitor-toggle').checked = Boolean(monitored);
  $('mon-sudo').hidden = !d.status?.connected || d.status.root || !d.status.hasSudo;
  $('mon-sudo').textContent = d.status?.sudoTyped ? 'sudo ✓' : 'sudo';
  if (d.error) {
    statusEl.innerHTML = `<div class="mon-problem"><b>${d.hostKey ? 'The host key of this server is not trusted yet.' : 'Cannot read this machine.'}</b><span>${escapeHtml(d.error)}</span><button class="btn small primary" data-connect>${d.hostKey ? 'Check the host key and connect' : 'Try again'}</button></div>`;
  } else if (!s) {
    statusEl.innerHTML = '<div class="mon-problem"><b>Connecting...</b></div>';
  } else {
    const i = d.info ?? {};
    statusEl.innerHTML = `<span><b>${escapeHtml(i.hostname ?? '')}</b> · ${escapeHtml(i.distro ?? '')} · kernel ${escapeHtml(i.kernel ?? '')} · ${escapeHtml(i.arch ?? '')}</span><span>up ${uptimeText(s.uptime)}</span><span>${s.tasks.total} threads, ${s.tasks.running} running</span>${monitored ? '<span class="mstate ok">monitoring on</span>' : '<span class="mstate">monitoring off: no history or alerts</span>'}`;
  }
  if (!s) return;
  const i = d.info ?? {};
  $('md-cpu-model').textContent = `${i.model ?? ''} · ${s.cpu.cores.length} threads`;
  $('md-cpu-pct').textContent = pct(s.cpu.total);
  $('md-cores').innerHTML = s.cpu.cores.map((c, n) => `<div class="mcore" title="CPU ${n}: ${pct(c)}"><i>${n}</i>${bar(c)}<b>${Math.round(c)}</b></div>`).join('');
  const temps = s.temps.filter((t) => !/^(acpitz|nvme|drivetemp)$/.test(t.chip)).slice(0, 6);
  $('md-cpu-kv').innerHTML = `
    <div><i>load</i><b>${s.load.map((l) => l.toFixed(2)).join('  ')}</b></div>
    ${s.cpu.temp !== null ? `<div><i>temp</i><b>${Math.round(s.cpu.temp)}°C</b></div>` : ''}
    ${temps.length > 1 ? `<div class="mtemps" title="${escapeHtml(s.temps.map((t) => `${t.chip} ${t.label}: ${t.c}°C`).join('\n'))}">${temps.map((t) => `<span>${escapeHtml(t.label || t.chip)} ${Math.round(t.c)}°</span>`).join('')}</div>` : ''}`;
  $('md-mem-pct').textContent = pct(s.mem.pct);
  $('md-mem').innerHTML = `
    <div class="mrow"><i>RAM</i>${bar(s.mem.pct)}<b>${formatBytes(s.mem.used)} / ${formatBytes(s.mem.total)}</b></div>
    <div class="mrow"><i>cache</i>${bar(s.mem.total ? (s.mem.cached / s.mem.total) * 100 : 0)}<b>${formatBytes(s.mem.cached)}</b></div>
    <div class="mrow"><i>avail</i>${bar(s.mem.total ? (s.mem.available / s.mem.total) * 100 : 0)}<b>${formatBytes(s.mem.available)}</b></div>
    <div class="mrow"><i>swap</i>${bar(s.swap.pct)}<b>${s.swap.total ? `${formatBytes(s.swap.used)} / ${formatBytes(s.swap.total)}` : 'none'}</b></div>`;
  $('md-net').innerHTML = `<table class="mtable compact"><tr><th>Interface</th><th>In</th><th>Out</th><th>Total in</th><th>Total out</th></tr>${s.net.ifaces
    .sort((a, b) => a.virtual - b.virtual || b.rx + b.tx - (a.rx + a.tx))
    .slice(0, 8)
    .map((n) => `<tr class="${n.virtual ? 'dim' : ''}"><td>${escapeHtml(n.name)}</td><td>${rateText(n.rx)}</td><td>${rateText(n.tx)}</td><td>${formatBytes(n.rxTotal)}</td><td>${formatBytes(n.txTotal)}</td></tr>`)
    .join('')}</table>`;
  $('md-disk').innerHTML = `
    ${s.disk.mounts.map((x) => `<div class="mrow" title="${escapeHtml(x.fs)}"><i class="ellipsis">${escapeHtml(x.mount)}</i>${bar(x.pct)}<b>${formatBytes(x.used)} / ${formatBytes(x.size)} · ${pct(x.pct)}</b></div>`).join('')}
    <div class="mdev">${s.disk.devices.map((x) => `<span><b>${escapeHtml(x.name)}</b> R ${rateText(x.read)} · W ${rateText(x.write)}</span>`).join('')}</div>`;
  $('md-gpu-panel').hidden = !s.gpus.length;
  if (s.gpus.length) {
    $('md-gpu').innerHTML = s.gpus
      .map(
        (g) => `<div class="mgpu"><b>${g.index}: ${escapeHtml(g.name)}</b>
        <div class="mrow"><i>util</i>${bar(g.util ?? 0)}<b>${pct(g.util)}</b></div>
        <div class="mrow"><i>mem</i>${bar(g.memPct ?? 0)}<b>${g.memUsed !== null ? `${formatBytes(g.memUsed)} / ${formatBytes(g.memTotal)}` : '–'}</b></div>
        <div class="mrow"><i>power</i>${bar(g.power && g.powerLimit ? (g.power / g.powerLimit) * 100 : 0)}<b>${g.power !== null ? `${Math.round(g.power)} W${g.powerLimit ? ` / ${Math.round(g.powerLimit)} W` : ''}` : '–'}${g.temp !== null ? ` · ${g.temp}°C` : ''}</b></div></div>`,
      )
      .join('');
  }
  const dk = d.docker;
  $('md-docker-panel').hidden = !d.info?.docker;
  if (d.info?.docker) {
    $('md-docker-note').textContent = dk ? (dk.error ? dk.error : `${dk.containers.length} running`) : 'reading...';
    $('md-docker').innerHTML = dk?.containers.length
      ? `<tr><th>Name</th><th>CPU</th><th>Memory</th><th>Net in / out</th><th>Block read / write</th><th>PIDs</th></tr>${dk.containers
          .map((c) => `<tr><td title="${escapeHtml(c.id)}">${escapeHtml(c.name)}</td><td>${bar(Math.min(100, c.cpu))} ${c.cpu.toFixed(1)}%</td><td>${bar(c.memPct)} ${formatBytes(c.memUsed)}${c.memLimit ? ` / ${formatBytes(c.memLimit)}` : ''}</td><td>${formatBytes(c.netRx)} / ${formatBytes(c.netTx)}</td><td>${formatBytes(c.blockRead)} / ${formatBytes(c.blockWrite)}</td><td>${c.pids}</td></tr>`)
          .join('')}`
      : '';
  }
  renderGraphs();
  renderProcs();
}

function renderGraphs() {
  if (!detail || !$('md-g-cpu')) return;
  const live = detail.range === 'live';
  const rows = live ? detail.buffer : (detail.history?.rows ?? []).map((r) => ({ at: r.at, cpu: r.cpu, mem: r.mem, swap: r.swap, rx: r.rx, tx: r.tx, read: r.dr, write: r.dw, gpu: r.gpu }));
  const span = { live: 4 * 60000, '1h': 3600e3, '6h': 6 * 3600e3, '24h': 24 * 3600e3, '7d': 7 * 24 * 3600e3 }[detail.range];
  const to = Date.now();
  const from = to - span;
  const series = (key, color) => ({ points: rows.map((r) => [r.at, r[key]]), color });
  drawGraph($('md-g-cpu'), [series('cpu', COLORS.cpu), ...(rows.some((r) => r.gpu !== null && r.gpu !== undefined) ? [series('gpu', COLORS.gpu)] : [])], { max: 100, from, to, format: (v) => `${Math.round(v)}%` });
  drawGraph($('md-g-mem'), [series('mem', COLORS.mem), series('swap', COLORS.swap)], { max: 100, from, to, format: (v) => `${Math.round(v)}%` });
  drawGraph($('md-g-net'), [series('rx', COLORS.rx), series('tx', COLORS.tx)], { from, to, format: (v) => rateText(v) });
  drawGraph($('md-g-disk'), [series('read', COLORS.read), series('write', COLORS.write)], { from, to, format: (v) => rateText(v) });
  if (!live && !rows.length) {
    const note = $('md-status');
    if (note && !note.querySelector('.mhist-note')) note.insertAdjacentHTML('beforeend', '<span class="mhist-note mstate">no history for this range yet: turn monitoring on to keep it</span>');
  }
}

// ----- processes -----

// bulk Terminate / Kill (web/js/bulk.js; POST .../process/bulk checks each pid as the single route does, and that it
// still runs the program shown). One pid per call: sudo is asked for at most once a run (withSudo).
const procOf = (pid) => detail?.data?.procs?.list.find((p) => String(p.pid) === String(pid));
function procWarn(pid) {
  const p = procOf(pid);
  if (!p) return null;
  if (p.pid === 1) return 'PID 1 (init): signalling it can take the whole machine down';
  if (detail.data.selfPid && p.pid === detail.data.selfPid) return 'this is the Neximus server itself: it quits';
  const login = detail.data.status?.user;
  return p.user && login && p.user !== login ? `${p.user}'s process: needs sudo` : null;
}
const viaSignal = (action) => ({
  run: async (pid, o) => {
    if (o.__noSudo) throw new Error('Cancelled: this needs root.');
    const id = detail.id;
    try {
      const r = await withSudo(id, () => sudoRequest('POST', `/api/monitor/${encodeURIComponent(id)}/process/bulk`, { action, ids: [String(pid)] }));
      const x = r.results[0];
      if (!x?.ok) throw new Error(x?.error ?? 'failed');
      return x.detail;
    } catch (err) {
      if (/^Cancelled: this needs root/.test(err.message)) o.__noSudo = true;
      throw err;
    }
  },
});
const procSignal = (name, label, verb, subtitle) => ({
  name, label, verb, subtitle, danger: true,
  applies: (pid) => (procOf(pid) ? true : 'gone'),
  warn: procWarn,
  detail: (pid) => {
    const p = procOf(pid);
    return p ? `${p.user} · CPU ${(p.cpu ?? 0).toFixed(1)}% · ${formatBytes(p.rss)}` : null;
  },
  ...viaSignal(name),
});
const procBulk = createBulk({
  one: 'process',
  many: 'processes',
  redraw: () => renderProcs(),
  done: () => poll(),
  actions: [
    procSignal('term', 'Terminate', 'Terminating', 'SIGTERM: each is asked to quit (it may clean up first).'),
    procSignal('kill', 'Kill', 'Killing', 'SIGKILL: each stops at once, without saving anything.'),
  ],
});

const PROC_COLS = [
  ['pid', 'PID'],
  ['user', 'User'],
  ['name', 'Command'],
  ['cpu', 'CPU%'],
  ['mem', 'MEM%'],
  ['rss', 'RSS'],
  ['threads', 'Thr'],
  ['nice', 'NI'],
  ['state', 'S'],
];

function renderProcs() {
  const table = $('md-procs');
  if (!table || !detail) return;
  const procs = detail.data?.procs;
  if (!procs) {
    table.innerHTML = '<tr><td class="muted">Reading the process list...</td></tr>';
    procBulk.update([], []);
    if ($('md-proc-bulk')) $('md-proc-bulk').innerHTML = '';
    return;
  }
  const q = detail.procFilter;
  const key = detail.procSort;
  const dir = detail.procDesc ? -1 : 1;
  const cmp = (a, b) => {
    const x = a[key];
    const y = b[key];
    return (typeof x === 'string' ? x.localeCompare(y) : x - y) * dir || a.pid - b.pid;
  };
  const match = (p) => !q || String(p.pid) === q || p.name.toLowerCase().includes(q) || p.cmd.toLowerCase().includes(q) || p.user.toLowerCase().includes(q);
  let rows;
  if (detail.tree) {
    const byParent = new Map();
    const pids = new Set(procs.list.map((p) => p.pid));
    for (const p of procs.list) {
      const parent = pids.has(p.ppid) && p.ppid !== p.pid ? p.ppid : 0;
      if (!byParent.has(parent)) byParent.set(parent, []);
      byParent.get(parent).push(p);
    }
    // a filter keeps the matching processes and the branches that lead to them
    const keep = new Set();
    if (q) {
      const byPid = new Map(procs.list.map((p) => [p.pid, p]));
      for (const p of procs.list.filter(match)) for (let c = p; c && !keep.has(c.pid); c = byPid.get(c.ppid)) keep.add(c.pid);
    }
    rows = [];
    const walk = (parent, depth) => {
      for (const p of (byParent.get(parent) ?? []).sort(cmp)) {
        if (q && !keep.has(p.pid)) continue;
        rows.push({ ...p, depth });
        walk(p.pid, depth + 1);
      }
    };
    walk(0, 0);
  } else {
    rows = procs.list.filter(match).sort(cmp).slice(0, 300);
  }
  $('md-proc-count').textContent = `${procs.list.length}${q ? `, ${rows.length} shown` : ''}${procs.first ? ' · measuring CPU...' : ''}`;
  procBulk.update(procs.list.map((p) => ({ id: String(p.pid), label: `${p.name} (${p.pid})` })), rows.map((p) => String(p.pid)));
  $('md-proc-bulk').innerHTML = procBulk.barHtml();
  const head = `<tr><th class="bulk-cell"></th>${PROC_COLS.map(([k, label]) => `<th data-sort="${k}" class="${k === key ? 'sorted' : ''}">${label}${k === key ? (detail.procDesc ? ' ▾' : ' ▴') : ''}</th>`).join('')}<th></th></tr>`;
  table.innerHTML =
    head +
    rows
      .map(
        (p) => `<tr data-pid="${p.pid}" data-bulk-row="${p.pid}" class="${procBulk.rowClass(String(p.pid))}">
        <td class="bulk-cell">${procBulk.checkHtml(String(p.pid))}</td><td>${p.pid}</td><td class="ellipsis">${escapeHtml(p.user)}</td>
        <td class="mcmd" title="${escapeHtml(p.cmd)}">${detail.tree ? `<span class="mindent" style="width:${p.depth * 12}px"></span>${p.depth ? '└ ' : ''}` : ''}<b>${escapeHtml(p.name)}</b> <span class="muted">${escapeHtml(p.cmd)}</span></td>
        <td class="num ${p.cpu >= 50 ? 'hot' : ''}">${(p.cpu ?? 0).toFixed(1)}</td><td class="num">${(p.mem ?? 0).toFixed(1)}</td><td class="num">${formatBytes(p.rss)}</td><td class="num">${p.threads}</td><td class="num">${p.nice}</td><td>${escapeHtml(p.state)}</td>
        <td><button class="btn small" data-proc="${p.pid}" title="Send a signal or change its priority">⋯</button></td></tr>`,
      )
      .join('');
}

async function procActions(pid) {
  const p = detail?.data?.procs?.list.find((x) => x.pid === pid);
  if (!p) return;
  const r = await ask({
    title: `Process ${pid}: ${p.name}`,
    html: `<p><code>${escapeHtml(p.cmd)}</code></p><p class="muted">User ${escapeHtml(p.user)} · CPU ${p.cpu}% · ${formatBytes(p.rss)} · nice ${p.nice}. Another user's process (or a lower nice) needs sudo.</p>`,
    input: { label: 'New nice value (-20 = highest priority, 19 = lowest), for "Renice"', value: String(p.nice) },
    buttons: [
      { label: 'Renice', value: 'renice' },
      { label: 'Terminate (TERM)', value: 'TERM', kind: 'danger' },
      { label: 'Kill (KILL)', value: 'KILL', kind: 'danger' },
      { label: 'Hang up (HUP)', value: 'HUP' },
      { label: p.state === 'T' ? 'Continue (CONT)' : 'Pause (STOP)', value: p.state === 'T' ? 'CONT' : 'STOP' },
    ],
  });
  if (!r) return;
  const id = detail.id;
  try {
    if (r.button === 'renice') {
      await withSudo(id, () => sudoRequest('POST', `/api/monitor/${encodeURIComponent(id)}/process/${pid}/renice`, { nice: Number(r.value) }));
      toast(`Nice of ${p.name} (${pid}) is now ${r.value}`, 'ok');
    } else {
      if (['TERM', 'KILL'].includes(r.button)) {
        const sure = await ask({ title: `${r.button === 'KILL' ? 'Kill' : 'Terminate'} ${p.name}?`, html: `<p>Send ${r.button} to process ${pid} (${escapeHtml(p.user)}) on ${escapeHtml(state.machines.find((m) => m.id === id)?.name ?? id)}?</p>`, buttons: [{ label: r.button === 'KILL' ? 'Kill' : 'Terminate', value: 'yes', kind: 'danger' }] });
        if (!sure) return;
      }
      await withSudo(id, () => sudoRequest('POST', `/api/monitor/${encodeURIComponent(id)}/process/${pid}/signal`, { signal: r.button }));
      toast(`Sent ${r.button} to ${p.name} (${pid})`, 'ok');
    }
  } catch (err) {
    toast(err.message, 'error');
  }
}

// A signal from the process's right-click menu (TERM and KILL ask first, as in its dialog).
async function quickSignal(pid, signal) {
  const p = detail?.data?.procs?.list.find((x) => x.pid === pid);
  if (!p || !detail) return;
  const id = detail.id;
  if (['TERM', 'KILL'].includes(signal)) {
    const sure = await ask({ title: `${signal === 'KILL' ? 'Kill' : 'Terminate'} ${p.name}?`, html: `<p>Send ${signal} to process ${pid} (${escapeHtml(p.user)}) on ${escapeHtml(state.machines.find((m) => m.id === id)?.name ?? id)}?</p>`, buttons: [{ label: signal === 'KILL' ? 'Kill' : 'Terminate', value: 'yes', kind: 'danger' }] });
    if (!sure) return;
  }
  try {
    await withSudo(id, () => sudoRequest('POST', `/api/monitor/${encodeURIComponent(id)}/process/${pid}/signal`, { signal }));
    toast(`Sent ${signal} to ${p.name} (${pid})`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

const copied = (text, what) => copyText(text).then((ok) => toast(ok ? `Copied ${what}` : 'The browser did not allow copying.', ok ? 'ok' : 'error'));

// The right-click menus of the desktop app: a machine's card and a process.
function machineMenu(id, x, y) {
  const m = state.machines.find((x) => x.id === id);
  if (!m) return;
  const monitored = state.config.targets.includes(id);
  contextMenu(x, y, [
    { label: 'Open the detail', run: () => (remember('neximus.monDetail', id), openDetail(id)) },
    {
      label: monitored ? 'Monitoring off' : 'Monitoring on (history and alerts)',
      run: async () => {
        try {
          setState(await api('POST', `/api/monitor/${encodeURIComponent(id)}/monitored`, { on: !monitored }));
          toast(monitored ? 'Monitoring off' : 'Monitoring on: history and alerts', 'ok');
        } catch (err) {
          toast(err.message, 'error');
        }
      },
    },
    { label: 'Alert rules...', run: editAlerts },
    m.target ? '-' : null,
    m.target ? { label: 'Copy the address', run: () => copied(m.target, m.target) } : null,
  ]);
}

function procMenu(pid, x, y) {
  const p = detail?.data?.procs?.list.find((q) => q.pid === pid);
  if (!p) return;
  const paused = p.state === 'T';
  contextMenu(x, y, [
    { label: 'Signals & renice...', run: () => procActions(pid) },
    { label: 'Terminate (TERM)...', run: () => quickSignal(pid, 'TERM') },
    { label: 'Kill (KILL)...', danger: true, run: () => quickSignal(pid, 'KILL') },
    { label: paused ? 'Continue (CONT)' : 'Pause (STOP)', run: () => quickSignal(pid, paused ? 'CONT' : 'STOP') },
    '-',
    { label: 'Copy the PID', run: () => copied(String(pid), String(pid)) },
    { label: 'Copy the command', run: () => copied(p.cmd, 'the command') },
  ]);
}

// A request that may answer 403 + needsSudo: then the sudo password is asked for and it is sent again.
async function sudoRequest(method, url, body) {
  const res = await fetch(url, { method, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body ?? {}) });
  const data = await res.json().catch(() => null);
  if (!res.ok) throw Object.assign(new Error(data?.error || `${res.status} ${res.statusText}`), { needsSudo: Boolean(data?.needsSudo) });
  return data;
}

async function withSudo(id, fn) {
  for (let attempt = 0; ; attempt++) {
    try {
      return await fn();
    } catch (err) {
      if (!err.needsSudo || attempt >= 2) throw err;
      if (!(await askSudo(id, err.message))) throw new Error('Cancelled: this needs root.');
    }
  }
}

async function askSudo(id, message) {
  if (id === 'local') return askLocalSudo(message);
  let note = message;
  for (;;) {
    const r = await ask({
      title: 'sudo password',
      html: `<p>${escapeHtml(note)}</p><p class="muted">The Neximus server keeps it in memory until you disconnect. It is never saved.</p>`,
      input: { label: `Password of ${detail?.data?.status?.user ?? 'the SSH user'}`, password: true },
      buttons: [{ label: 'OK', value: 'ok', kind: 'primary' }],
    });
    if (!r) return false;
    try {
      await api('POST', `/api/linux/${encodeURIComponent(id)}/sudo`, { password: r.value });
      return true;
    } catch (err) {
      note = err.message;
    }
  }
}

// Connects through the Services menu's connection, with the host key check.
async function connect(id, trustHostKey) {
  try {
    const res = await fetch(`/api/linux/${encodeURIComponent(id)}/connect`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ trustHostKey }) });
    const data = await res.json().catch(() => null);
    if (res.status === 409 && data?.hostKey) {
      const server = state.machines.find((m) => m.id === id);
      if (await confirmHostKey(server, data.hostKey)) return connect(id, data.hostKey.fingerprint);
      return;
    }
    if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
    poll();
  } catch (err) {
    toast(err.message, 'error');
  }
}

// ---------- alert rules ----------

async function editAlerts() {
  const dialog = $('mon-alerts-dialog');
  const rules = structuredClone(state.config.alerts);
  const machines = state.machines;
  const metricOptions = (sel) => Object.entries(state.metrics).map(([k, m]) => `<option value="${k}" ${k === sel ? 'selected' : ''}>${escapeHtml(m.label)}</option>`).join('');
  const hostOptions = (sel) => `<option value="*" ${sel === '*' ? 'selected' : ''}>Every monitored machine</option>${machines.map((m) => `<option value="${escapeHtml(m.id)}" ${m.id === sel ? 'selected' : ''}>${escapeHtml(m.name)}</option>`).join('')}`;
  const draw = () => {
    $('mon-alerts-list').innerHTML = rules.length
      ? rules
          .map(
            (r, i) => `<div class="mrule" data-i="${i}">
          <input type="checkbox" data-f="enabled" ${r.enabled ? 'checked' : ''} title="On" />
          <select data-f="host">${hostOptions(r.host)}</select>
          <select data-f="metric">${metricOptions(r.metric)}</select>
          <span class="mrule-op" ${r.metric === 'offline' ? 'hidden' : ''}>above <input type="number" data-f="threshold" value="${r.threshold}" step="any" /> ${escapeHtml(state.metrics[r.metric]?.unit ?? '')}</span>
          <span>for <input type="number" data-f="forMinutes" value="${r.forMinutes}" min="0" max="1440" /> min</span>
          <button type="button" class="btn small danger" data-del="${i}" title="Delete">✕</button>
        </div>`,
          )
          .join('')
      : '<p class="muted">No rules.</p>';
  };
  draw();
  $('mon-alerts-retention').value = String(state.config.retentionDays ?? 7);
  const notifyBtn = $('mon-alerts-notify');
  const perm = 'Notification' in window ? Notification.permission : 'unsupported';
  notifyBtn.textContent = perm === 'granted' ? 'Desktop notifications on' : perm === 'denied' ? 'Notifications blocked by the browser' : perm === 'unsupported' ? 'No desktop notifications here' : 'Turn on desktop notifications';
  notifyBtn.disabled = perm !== 'default';
  $('mon-alerts-error').textContent = '';
  const onInput = (e) => {
    const row = e.target.closest('[data-i]');
    if (!row) return;
    const r = rules[Number(row.dataset.i)];
    const f = e.target.dataset.f;
    if (!f) return;
    r[f] = e.target.type === 'checkbox' ? e.target.checked : e.target.type === 'number' ? Number(e.target.value) : e.target.value;
    if (f === 'metric') draw();
  };
  const onClick = (e) => {
    const del = e.target.closest('[data-del]');
    if (del) {
      rules.splice(Number(del.dataset.del), 1);
      draw();
    }
  };
  const list = $('mon-alerts-list');
  list.addEventListener('change', onInput);
  list.addEventListener('click', onClick);
  const add = () => {
    rules.push({ host: '*', metric: 'cpu', threshold: 90, forMinutes: 5, enabled: true });
    draw();
  };
  $('mon-alerts-add').addEventListener('click', add);
  const save = async (e) => {
    e.preventDefault();
    try {
      setState(await api('PUT', '/api/monitor/config', { alerts: rules, retentionDays: Number($('mon-alerts-retention').value) }));
      dialog.close();
      toast('Alert rules saved', 'ok');
    } catch (err) {
      $('mon-alerts-error').textContent = err.message;
    }
  };
  $('mon-alerts-form').addEventListener('submit', save);
  dialog.addEventListener(
    'close',
    () => {
      list.removeEventListener('change', onInput);
      list.removeEventListener('click', onClick);
      $('mon-alerts-add').removeEventListener('click', add);
      $('mon-alerts-form').removeEventListener('submit', save);
    },
    { once: true },
  );
  dialog.showModal();
}

// ---------- alerts as they happen: a toast in the page, and a desktop notification when allowed ----------

function announce(events) {
  if (!events.length) return;
  const newest = events[0].id;
  if (seenEvent === null) {
    seenEvent = newest; // what happened before this page opened is in the list, not announced again
    return;
  }
  const fresh = events.filter((e) => e.id > seenEvent).reverse();
  seenEvent = Math.max(seenEvent, newest);
  for (const e of fresh) {
    toast(e.message, e.kind === 'fire' ? 'error' : 'ok');
    if ('Notification' in window && Notification.permission === 'granted') {
      try {
        new Notification(e.kind === 'fire' ? 'Neximus alert' : 'Neximus: resolved', { body: e.message, tag: `${e.ruleId}|${e.host}` });
      } catch {
        // some browsers only allow notifications from a service worker
      }
    }
  }
}

// ---------- the menu ----------

export function setState(next) {
  if (!next) return;
  state = next;
  announce(state.events ?? []);
  const count = $('monitor-alert-count');
  if (count) count.textContent = state.firing.length ? String(state.firing.length) : '';
  if (!shown) return;
  // the detail that was open last opens again once its machine is known (the list comes after the page opens)
  const last = !detail && !restored ? recall('neximus.monDetail', '') : '';
  if (last && state.machines.some((m) => m.id === last)) {
    restored = true;
    return openDetail(last);
  }
  if (detail) {
    if (!state.machines.some((m) => m.id === detail.id)) {
      closeDetail();
      renderOverview();
    } else renderDetail();
  } else renderOverview();
}

function show() {
  shown = true;
  const last = recall('neximus.monDetail', '');
  if (!detail && last && state.machines.some((m) => m.id === last)) openDetail(last);
  else if (detail) {
    skeleton();
    poll();
    detail.timer ??= setInterval(poll, POLL_MS);
  } else renderOverview();
  ping();
  clearInterval(pingTimer);
  pingTimer = setInterval(ping, 5000);
}

function hide() {
  shown = false;
  clearInterval(pingTimer);
  pingTimer = null;
  if (detail?.timer) {
    clearInterval(detail.timer);
    detail.timer = null;
  }
}

const ping = () => api('POST', '/api/monitor/ping').catch(() => {});

function init() {
  root = $('view-monitor');
  if (!root) return;
  root.addEventListener('click', async (e) => {
    if (e.target.closest('[data-stop]')) return; // the monitoring switch inside a card
    const open = e.target.closest('[data-open]');
    if (open) {
      remember('neximus.monDetail', open.dataset.open);
      openDetail(open.dataset.open);
      return;
    }
    const range = e.target.closest('[data-range]');
    if (range && detail) {
      detail.range = range.dataset.range;
      remember('neximus.monRange', detail.range);
      detail.history = null;
      detail.historyAt = 0;
      renderRanges();
      $('md-status')?.querySelector('.mhist-note')?.remove();
      if (detail.range === 'live') renderGraphs();
      else loadHistory();
      return;
    }
    const sort = e.target.closest('[data-sort]');
    if (sort && detail) {
      if (detail.procSort === sort.dataset.sort) detail.procDesc = !detail.procDesc;
      else {
        detail.procSort = sort.dataset.sort;
        detail.procDesc = !['pid', 'user', 'name', 'state'].includes(sort.dataset.sort);
      }
      remember('neximus.monSort', detail.procSort);
      renderProcs();
      return;
    }
    const proc = e.target.closest('[data-proc]');
    if (proc) return procActions(Number(proc.dataset.proc));
    if (e.target.closest('[data-connect]') && detail) return connect(detail.id);
    if (e.target.closest('[data-clear-events]')) {
      await api('DELETE', '/api/monitor/events').catch((err) => toast(err.message, 'error'));
    }
  });
  root.addEventListener('contextmenu', (e) => {
    const row = e.target.closest('tr[data-pid]');
    const card = e.target.closest('[data-open]');
    if (!row && !card) return;
    e.preventDefault();
    if (row) procMenu(Number(row.dataset.pid), e.clientX, e.clientY);
    else machineMenu(card.dataset.open, e.clientX, e.clientY);
  });
  root.addEventListener('keydown', (e) => {
    const card = e.target.closest?.('[data-open]');
    if (card && (e.key === 'Enter' || e.key === ' ') && !e.target.closest('[data-stop]')) {
      e.preventDefault();
      card.click();
    }
  });
  root.addEventListener('change', async (e) => {
    const box = e.target.closest('[data-monitor]');
    if (!box) return;
    try {
      setState(await api('POST', `/api/monitor/${encodeURIComponent(box.dataset.monitor)}/monitored`, { on: box.checked }));
    } catch (err) {
      box.checked = !box.checked;
      toast(err.message, 'error');
    }
  });
  $('mon-back').addEventListener('click', () => {
    closeDetail();
    remember('neximus.monDetail', '');
    renderOverview();
  });
  $('mon-monitor-toggle').addEventListener('change', async (e) => {
    if (!detail) return;
    try {
      setState(await api('POST', `/api/monitor/${encodeURIComponent(detail.id)}/monitored`, { on: e.target.checked }));
    } catch (err) {
      e.target.checked = !e.target.checked;
      toast(err.message, 'error');
    }
  });
  $('mon-sudo').addEventListener('click', () => detail && askSudo(detail.id, 'Reading other users\' Docker containers and changing their processes needs root. Type the sudo password.').then(poll));
  $('mon-alerts').addEventListener('click', editAlerts);
  $('mon-alerts-notify').addEventListener('click', async () => {
    if (!('Notification' in window)) return;
    const perm = await Notification.requestPermission();
    $('mon-alerts-notify').textContent = perm === 'granted' ? 'Desktop notifications on' : 'Notifications blocked by the browser';
    $('mon-alerts-notify').disabled = true;
  });
  $('mon-alerts-dialog').addEventListener('click', (e) => {
    if (e.target.closest('[data-close]')) $('mon-alerts-dialog').close();
  });
  window.addEventListener('resize', () => detail && renderGraphs());
  onThemeChange(() => detail && renderGraphs()); // the canvases read the theme's colours when drawn
}

export const monitorMenu = {
  init,
  setState,
  show,
  hide,
  focusSearch: () => (detail ? $('md-proc-filter')?.focus() : null),
};
