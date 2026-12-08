import { api } from './api.js';
import { mountTerminal } from './terminal.js';
import { escapeHtml, formatBytes, toast } from './ui.js';
import { chart, confirmDo, dialog, undoToast } from './vms.js';

// The Guard page (the Guard tab of the desktop app's Monitor menu, src/guard/view.rs): it keeps the Neximus server,
// its terminals and Neximus alive while agents run heavy builds. The state comes from the engine (in the terminal
// daemon) every two seconds: gauges, live graphs, the top consumers (pause, resume, lower, kill), what is paused,
// limits per agent (cgroups), the automatic priority rules, thresholds, protected apps and the root helper, what
// new sessions are told, and the history. The guard's events show as toasts, and as browser notifications when
// this browser allows them.
//
// mountGuard(container) renders the page into the container and returns { show, hide }.

const POLL_MS = 2000;
const LIVE = 360; // the last 12 minutes of samples (one every 2 s)
const esc = escapeHtml;
const rate = (v) => `${formatBytes(Math.max(0, Math.round(v || 0)))}/s`;
const num = (v) => (Number.isInteger(v) ? String(v) : String(v ?? ''));
const grade = (v, yellow, red) => (v >= red ? 2 : v >= yellow ? 1 : 0);
const LEVEL = ['good', 'warn', 'bad'];
const stamp = (ms) => {
  const d = new Date(ms);
  const p = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
};

export function mountGuard(root) {
  root.classList.add('nxi-page', 'gd-page');
  const sw = (key, label, title = '') => `<label class="gd-switch" title="${esc(title)}"><input type="checkbox" data-sw="${key}" /><span></span>${esc(label)}</label>`;
  const tin = (key, label) => `<label class="field"><span>${esc(label)}</span><input data-t="${key}" inputmode="decimal" /></label>`;
  root.innerHTML = `
    <section class="docker-main gd-main"><div class="gd-scroll">
      <div class="gd-head">
        <span class="gd-dot" data-r="dot"></span><b class="gd-headline" data-r="headline">Guard</b>
        ${sw('enabled', 'Guard on')}
        <button class="btn small primary" data-g="start" hidden>&#9654; Start the guard</button>
        <button class="btn small" data-g="resumeall" hidden>&#9654; Resume all</button>
        <p class="muted gd-engine" data-r="engine"></p>
      </div>
      <div class="gd-banner" data-r="banner" hidden></div>
      <div class="gd-gauges" data-r="gauges"></div>
      <section class="gd-card"><div class="gd-card-head"><b>Live</b><span class="muted">the last 12 minutes</span></div><div class="gd-graphs" data-r="graphs"></div></section>
      <section class="gd-card"><div class="gd-card-head"><b>Top consumers</b><span class="muted">By CPU and by memory, with their agent or project. Click a process to pause or resume its build, lower its priority, or kill it (asks first).</span></div>
        <div class="dtable-wrap gd-tablewrap"><table class="dtable gd-table" data-r="top"></table></div>
        <div class="gd-paused" data-r="paused"></div></section>
      <section class="gd-card"><div class="gd-card-head"><b>Limits per agent</b>${sw('cgroups', 'Run agents in their own cgroup')}</div>
        <p class="muted" data-r="cgnote"></p>
        <p class="muted">CPU: percent of the whole machine. RAM high: above it the agent is slowed and pushed to swap; RAM max: it is not given more. IO weight: 1 to 10000 (100 is normal). Empty or 0: no limit. Applied live to the agent's terminals and the next ones.</p>
        <div data-r="agents"></div></section>
      <section class="gd-card"><div class="gd-card-head"><b>Automatic priority</b>${sw('autoPriority', 'On')}</div>
        <p class="muted">Your processes named by a rule get nice 19, ionice idle and oom_score_adj 1000 (the OOM killer ends them first). Name: * and ? work, matched on the process and its program file. Only when the command holds: comma separated words (empty: always). Pause: may be paused when memory is critical.</p>
        <div class="gd-rules" data-r="rules"></div>
        <div class="gd-row-btns"><button class="btn small" data-g="ruleadd">+ Add rule</button><button class="btn small" data-g="rulereset">Reset to the defaults</button><span class="spacer"></span><button class="btn small primary" data-g="rulesave">Save rules</button></div></section>
      <section class="gd-card"><div class="gd-card-head"><b>Thresholds</b></div>
        <p class="muted">Warn: a notification and a badge. Pause: the youngest build tree is stopped (SIGSTOP, or its cgroup frozen), one more every 5 s while it stays critical. Resume: below both lines for 6 s, oldest first, one every 8 s. Nothing is ever killed by the guard.</p>
        <div class="gd-thresholds">${tin('warnRam', 'Warn: RAM %')}${tin('warnSwap', 'Warn: swap %')}${tin('pauseRam', 'Pause: RAM %')}${tin('pauseSwap', 'Pause: swap %')}${tin('pausePsi', 'Pause: memory PSI full')}${tin('resumeRam', 'Resume: RAM %')}${tin('resumeSwap', 'Resume: swap %')}${tin('interval', 'Sample every (s)')}</div>
        <div class="gd-switches">${sw('autoPause', 'Pause builds when critical')}${sw('notify', 'Desktop notifications (on the server)')}${sw('login', 'Start the guard at login')}<button class="btn small" data-g="browsernotify" hidden>Allow browser notifications</button></div>
        <p class="form-error" data-r="terror"></p>
        <div class="gd-row-btns"><button class="btn small" data-g="tdefaults">Defaults (longgar)</button><span class="spacer"></span><button class="btn small primary" data-g="tsave">Save</button></div></section>
      <section class="gd-card"><div class="gd-card-head"><b>Protected apps</b>${sw('protect', 'Protect from the OOM killer')}</div>
        <p class="muted">Neximus and its daemon, terminals (kitty, konsole, foot, alacritty...), the compositor and desktop shell (Hyprland, waybar, plasmashell, gnome-shell...) and the names below get a low oom_score_adj, so the kernel ends a build before them. Lowering it needs root: install the helper once.</p>
        <p class="gd-protected" data-r="protected"></p>
        <div class="grid-2"><label class="field"><span>More apps (comma separated, * works)</span><input data-r="pextra" spellcheck="false" /></label><label class="field"><span>oom_score_adj (-900 to 0)</span><input data-r="pvalue" inputmode="numeric" /></label></div>
        <div class="gd-row-btns"><span class="spacer"></span><button class="btn small primary" data-g="psave">Save</button></div>
        <div class="gd-helper"><div class="gd-card-head"><b>Root helper</b><span data-r="hstatus"></span><button class="btn small" data-g="hinstall" hidden>Install…</button><button class="btn small danger" data-g="huninstall" hidden>Uninstall…</button></div>
          <p class="bad" data-r="herror" hidden></p>
          <p class="muted">It accepts one command only: set oom_score_adj of pid P to V, for a process of yours (checked against PKEXEC_UID) and V from -900 to 1000. It runs through pkexec; a polkit rule lets your active local session use it without a password. The files and commands:</p>
          <pre class="k8s-pre" data-r="hfiles"></pre>
          <div class="gd-term-box" data-r="termbox" hidden><div class="gd-card-head"><b data-r="termtitle"></b><span class="spacer"></span><button class="btn small" data-g="termclose">Close</button></div><div class="gd-term" data-r="term"></div></div></div></section>
      <section class="gd-card"><div class="gd-card-head"><b>Tell the agents</b></div>
        <div class="gd-switches">${sw('tellEnv', 'Size builds for new agent sessions')}${sw('tellType', 'Type a notice in its prompt')}</div>
        <p class="muted gd-env" data-r="env"></p></section>
      <section class="gd-card"><div class="gd-card-head"><b>History</b><span class="muted" data-r="hcount"></span></div>
        <div class="gd-row-btns"><label class="gd-keep"><span class="muted">Keep (days)</span><input data-r="retention" inputmode="numeric" /></label><button class="btn small" data-g="hsave">Save</button><span class="spacer"></span><button class="btn small danger" data-g="hclear">Clear</button></div>
        <div data-r="hchart"></div>
        <div class="dtable-wrap gd-tablewrap"><table class="dtable gd-table" data-r="events"></table></div></section>
    </div></section>`;
  const $ = (n) => root.querySelector(`[data-r="${n}"]`);

  let shown = false;
  let timer = 0;
  let fetching = false;
  let data = null; // the last /api/guard/status
  let cfg = null; // the settings as saved
  let lastAt = 0;
  const hist = []; // [at, cpu, ram, swap, iowait, psiCpu, psiMem, psiMemFull, psiIo]
  const seen = new Set();
  let seeded = false;
  let rules = null; // the rules being edited
  let rulesDirty = false;
  let agentsSig = '';
  let historyAt = 0;
  let termView = null;
  let filledFor = null; // the config the inputs were filled from

  // ---------- polling ----------

  async function poll() {
    clearTimeout(timer);
    if (!shown || fetching) return;
    fetching = true;
    try {
      const d = await api('GET', `/api/guard/status?since=${lastAt}`);
      data = d;
      for (const p of d.status.history ?? []) {
        if (p.at <= lastAt) continue;
        hist.push([p.at, p.cpu, p.ram, p.swap, p.iowait, p.psiCpu, p.psiMem, p.psiMemFull, p.psiIo]);
        lastAt = p.at;
      }
      if (hist.length > LIVE) hist.splice(0, hist.length - LIVE);
      events(d.status.events ?? []);
      render();
    } catch (e) {
      $('engine').textContent = e.message;
    } finally {
      fetching = false;
      if (shown) timer = setTimeout(poll, POLL_MS);
    }
  }

  // what the guard just did: a toast, and a browser notification when allowed (the desktop's notifications)
  function events(list) {
    for (const e of [...list].reverse()) {
      if (seen.has(e.id)) continue;
      seen.add(e.id);
      if (!seeded) continue;
      const msg = `Guard: ${e.message}`;
      if (['pause', 'resume', 'kill', 'lower', 'critical', 'warn'].includes(e.kind)) toast(msg, e.kind === 'critical' ? 'error' : '');
      else if (e.kind === 'error') toast(msg, 'error');
      else continue;
      if (document.hidden && 'Notification' in window && Notification.permission === 'granted') {
        try {
          new Notification('Neximus Guard', { body: e.message, tag: `guard-${e.id}` });
        } catch {
          // not shown
        }
      }
    }
    seeded = true;
  }

  // ---------- rendering ----------

  function render() {
    if (!data) return;
    cfg = data.config;
    renderHead();
    renderGauges();
    renderGraphs();
    renderTop();
    renderPaused();
    renderAgents();
    renderSettings();
    renderHelper();
    $('env').textContent = data.env;
    if (Date.now() - historyAt > 15000) loadHistory();
  }

  function renderHead() {
    const v = data.status;
    const e = v.engine;
    const running = e.observer === false;
    const enabled = (e.enabled ?? true) && cfg.enabled;
    const level = { critical: 2, warn: 1 }[v.level] ?? 0;
    $('dot').dataset.level = running && enabled ? LEVEL[level] : 'off';
    $('headline').textContent = !enabled ? 'The guard is off' : !running ? 'The guard is not running' : v.level === 'critical' ? 'Memory is critical' : v.level === 'warn' ? 'Memory is running out' : 'All good: the server has room';
    $('engine').textContent = running
      ? `Running ${e.host === 'daemon' ? 'in the terminal daemon (keeps watching with no page open)' : 'in the Neximus server (the terminal daemon could not run it)'} · pid ${e.pid} · every ${num(e.interval)} s · its own use ${(e.cpu ?? 0).toFixed(1)}% CPU, ${formatBytes(e.rss ?? 0)} · ${e.procs} processes, ${e.heavy} of them builds${e.sandbox ? ` · sandbox: only below pid ${e.sandbox}` : ''}`
      : enabled
        ? 'Shown from this page only: nothing is lowered, protected or paused until the guard runs.'
        : 'Turn it on to lower builds, protect the server and pause builds when memory is critical.';
    root.querySelector('[data-g=start]').hidden = running;
    const paused = v.paused ?? [];
    root.querySelector('[data-g=resumeall]').hidden = !paused.length;
    const banner = $('banner');
    banner.hidden = !paused.length;
    if (paused.length) {
      const names = paused.map((p) => `${p.name ?? '?'} (pid ${p.pid}${p.agent ? `, agent ${agentName(p.agent)}` : ''})`);
      banner.textContent = `Paused: ${names.join(', ')}. They continue by themselves, oldest first, when RAM is below ${Math.round(cfg.thresholds.resumeRam)}% and swap below ${Math.round(cfg.thresholds.resumeSwap)}%.`;
    }
  }

  const agentName = (unit) => data.status.agents?.find((a) => a.unit === unit)?.name ?? data.agents.find((a) => a.unit === unit)?.name ?? unit;

  function renderGauges() {
    const n = data.status.now ?? {};
    const t = cfg.thresholds;
    const f = (k) => n[k] ?? 0;
    const io = Math.max(f('psiIo'), f('iowait'));
    const g = (label, value, text, sub, level) => `<div class="gd-gauge" data-level="${LEVEL[level]}"><div class="gd-gauge-top"><span>${esc(label)}</span><b>${esc(text)}</b></div><span class="mbar"><span style="width:${Math.min(100, Math.max(0, value)).toFixed(1)}%" data-level="${['low', 'mid', 'high'][level]}"></span></span><small class="muted">${esc(sub)}</small></div>`;
    $('gauges').innerHTML = [
      g('CPU', f('cpu'), `${Math.round(f('cpu'))}%`, `${data.status.cores ?? 1} cores · IO wait ${Math.round(f('iowait'))}%`, grade(f('cpu'), 75, 95)),
      g('Memory', f('ram'), `${Math.round(f('ram'))}%`, `${formatBytes(f('ramUsed'))} of ${formatBytes(f('ramTotal'))}`, grade(f('ram'), t.resumeRam, t.warnRam)),
      g('Swap', f('swap'), `${Math.round(f('swap'))}%`, f('swapTotal') > 0 ? `${formatBytes(f('swapUsed'))} of ${formatBytes(f('swapTotal'))}` : 'no swap', grade(f('swap'), t.resumeSwap, t.warnSwap)),
      g('Disk IO', io, `${Math.round(io)}%`, `▼ ${rate(f('diskR'))}  ▲ ${rate(f('diskW'))}`, grade(io, 10, 40)),
      g('CPU pressure', f('psiCpu'), `${f('psiCpu').toFixed(1)}%`, 'some, avg10', grade(f('psiCpu'), 20, 60)),
      g('Memory pressure', f('psiMem'), `${f('psiMem').toFixed(1)}%`, `full ${f('psiMemFull').toFixed(1)}% · pause > ${num(t.pausePsi)}`, grade(f('psiMemFull'), t.pausePsi / 2, t.pausePsi)),
      g('IO pressure', f('psiIo'), `${f('psiIo').toFixed(1)}%`, `full ${f('psiIoFull').toFixed(1)}%`, grade(f('psiIo'), 10, 40)),
    ].join('');
  }

  function renderGraphs() {
    const col = (i) => hist.map((h) => h[i]);
    const last = hist.at(-1) ?? [];
    const pct = (v) => (v == null ? null : `${Math.round(v)}%`);
    $('graphs').innerHTML =
      chart(
        [
          { label: 'CPU', cls: 's-cpu', values: col(1), now: pct(last[1]) },
          { label: 'RAM', cls: 's-mem', values: col(2), now: pct(last[2]) },
          { label: 'Swap', cls: 's-swap', values: col(3), now: pct(last[3]) },
          { label: 'IO wait', cls: 's-io', values: col(4), now: pct(last[4]) },
        ],
        { max: 100, format: (v) => `${Math.round(v)}%` },
      ) +
      chart(
        [
          { label: 'CPU some', cls: 's-cpu', values: col(5) },
          { label: 'Memory some', cls: 's-mem', values: col(6) },
          { label: 'Memory full', cls: 's-full', values: col(7) },
          { label: 'IO some', cls: 's-tx', values: col(8) },
        ],
        { max: Math.min(100, Math.ceil(Math.max(5, ...hist.flatMap((h) => h.slice(5))) * 1.15)), format: (v) => `${v.toFixed(0)}% PSI` },
      );
  }

  function topRows() {
    const top = [...(data.status.top ?? [])];
    top.sort((a, b) => (b.cpu ?? 0) * 1e9 + (b.rss ?? 0) / 1e3 - ((a.cpu ?? 0) * 1e9 + (a.rss ?? 0) / 1e3));
    return top;
  }

  function renderTop() {
    const top = topRows();
    const who = (p) => (p.agentName && p.project ? `${p.agentName} · ${p.project}` : p.agentName || p.project || (p.own ? '–' : '(other user)'));
    const state = (p) => (p.paused ? 'paused' : p.cli ? 'agent CLI' : p.protected ? 'protected' : p.rule ? `rule ${p.rule}` : (p.state ?? ''));
    const stCls = (p) => (p.paused ? 'bad' : p.cli || p.protected ? 'good' : '');
    $('top').innerHTML = `<thead><tr><th class="gd-w2">PID</th><th>Name</th><th>Agent / project</th><th class="num">CPU%</th><th class="num">Memory</th><th class="num gd-w3">Disk r / w</th><th class="num gd-w3">NI</th><th class="num gd-w3">OOM</th><th class="gd-w2">State</th></tr></thead><tbody>${top
      .map(
        (p, i) => `<tr data-i="${i}" class="${p.own && !p.cli && !p.protected ? 'gd-act' : ''}"><td class="gd-w2"><code>${p.pid}</code></td><td class="ellipsis" title="${esc(p.cmd)}">${esc(p.name)}</td><td class="ellipsis">${esc(who(p))}</td><td class="num ${(p.cpu ?? 0) >= 90 ? 'warn' : ''}">${Math.round(p.cpu ?? 0)}</td><td class="num">${formatBytes(p.rss ?? 0)}</td><td class="num gd-w3">${p.own ? `${rate(p.ioR)} / ${rate(p.ioW)}` : '–'}</td><td class="num gd-w3">${p.nice ?? ''}</td><td class="num gd-w3">${p.oom ?? '–'}</td><td class="gd-w2 ${stCls(p)}">${esc(state(p))}</td></tr>`,
      )
      .join('')}</tbody>`;
  }

  function renderPaused() {
    const paused = data.status.paused ?? [];
    $('paused').innerHTML = paused
      .map((p) => {
        const how = typeof p.cgroup === 'string' ? 'cgroup frozen' : 'stopped';
        return `<div class="vm-row" data-pid="${p.pid}"><span class="bad">⏸</span><b>${esc(`${p.name ?? '?'} (pid ${p.pid})${p.agent ? ` · agent ${agentName(p.agent)}` : ''}`)}</b><span class="muted">${esc(`${(p.members ?? []).length} processes ${how} ${stamp(p.at)} · ${formatBytes(p.rss ?? 0)} · ${p.auto ? 'by the guard' : 'by hand'}`)}</span><span class="vm-row-act"><button class="btn tiny" data-g="resume">&#9654; Resume</button></span></div>`;
      })
      .join('');
  }

  function renderAgents() {
    const support = data.status.cgroups ?? {};
    $('cgnote').textContent = `${support.note ?? ''}${cfg.cgroups ? '' : ' Off: new terminals start as before.'}`;
    const sig = data.agents.map((a) => `${a.id}=${a.name}`).join(',');
    const box = $('agents');
    if (sig !== agentsSig) {
      agentsSig = sig;
      const val = (v) => (v ? String(v) : '');
      box.innerHTML = data.agents.length
        ? data.agents
            .map((a) => {
              const l = cfg.limits?.[a.id] ?? {};
              const f = (k, label, v, tip) => `<label class="field" title="${esc(tip)}"><span>${esc(label)}</span><input data-l="${k}" value="${val(v)}" placeholder="none" inputmode="numeric" /></label>`;
              return `<div class="gd-agent" data-agent="${esc(a.id)}" data-unit="${esc(a.unit)}"><div class="gd-agent-name"><b>${esc(a.name)}</b><small class="muted" data-use>not running</small></div>
                ${f('cpu', 'CPU %', l.cpu, 'Percent of the whole machine (100 = every core)')}${f('high', 'RAM high MB', l.memHigh, 'Above it the agent is slowed down and pushed to swap')}${f('max', 'RAM max MB', l.memMax, "The agent's processes get no more than this (the kernel ends one of them)")}${f('io', 'IO weight', l.io, '1 to 10000; 100 is normal')}
                <button class="btn small" data-g="limits" title="Saves the limits and puts them on the agent's slice now">Apply</button></div>`;
            })
            .join('')
        : '<p class="muted">No agents yet (Workspace: + Add agent).</p>';
    }
    for (const el of box.querySelectorAll('[data-agent]')) {
      const u = data.status.agents?.find((x) => x.unit === el.dataset.unit);
      el.querySelector('[data-use]').textContent = u?.running ? `${(u.cpu ?? 0).toFixed(1)}% CPU · ${formatBytes(u.mem ?? 0)} · disk ▼ ${rate(u.ioR)} ▲ ${rate(u.ioW)}` : support.ok ? 'not running in its cgroup' : 'no cgroup on this machine';
    }
  }

  // the switches follow the saved settings; the inputs are filled when the settings changed (not while typed in)
  function renderSettings() {
    for (const el of root.querySelectorAll('[data-sw]')) {
      const k = el.dataset.sw;
      el.checked = k === 'login' ? data.login : !!cfg[k];
    }
    const sig = JSON.stringify([cfg.thresholds, cfg.interval, cfg.protectExtra, cfg.protectValue, cfg.retentionDays]);
    if (sig !== filledFor) {
      filledFor = sig;
      fillThresholds(cfg.thresholds, cfg.interval);
      $('pextra').value = (cfg.protectExtra ?? []).join(', ');
      $('pvalue').value = cfg.protectValue;
      $('retention').value = cfg.retentionDays;
    }
    if (!rules || !rulesDirty) {
      rules = structuredClone(cfg.rules);
      drawRules();
    }
    const list = (data.status.protected ?? []).map((p) => `${p.name ?? '?'} ${p.pid} (oom ${p.oom ?? '?'})`).sort().slice(0, 40);
    $('protected').textContent = list.length ? `Running now: ${list.join(' · ')}` : 'None of them runs now.';
    const nb = root.querySelector('[data-g=browsernotify]');
    nb.hidden = !('Notification' in window) || Notification.permission !== 'default';
  }

  function fillThresholds(t, interval) {
    for (const [k, v] of Object.entries({ ...t, interval })) {
      const el = root.querySelector(`[data-t=${k}]`);
      if (el) el.value = num(v);
    }
    $('terror').textContent = '';
  }

  function drawRules() {
    const check = (i, k, label, on, tip) => `<label class="check small" title="${esc(tip)}"><input type="checkbox" data-rk="${k}" ${on ? 'checked' : ''} /> <span>${esc(label)}</span></label>`;
    $('rules').innerHTML = rules
      .map(
        (r, i) => `<div class="gd-rule" data-rule="${i}">
          <label class="gd-switch" title="Rule on"><input type="checkbox" data-rk="on" ${r.on ? 'checked' : ''} /><span></span></label>
          <input data-rk="pattern" value="${esc(r.pattern)}" placeholder="name, e.g. rustc or ld.*" spellcheck="false" />
          <input data-rk="args" value="${esc(r.args)}" placeholder="only when the command holds… (optional)" spellcheck="false" />
          <span class="gd-rule-checks">${check(i, 'nice', 'nice 19', r.nice, 'Lowest CPU priority')}${check(i, 'ionice', 'ionice idle', r.ionice, 'Disk only when nothing else needs it')}${check(i, 'oom', 'OOM first', r.oom, 'oom_score_adj 1000')}${check(i, 'pause', 'Pause', r.pause, 'May be paused when memory is critical')}</span>
          <button class="btn tiny" data-g="ruledel" title="Remove this rule (saved with Save rules)">&#10005;</button></div>`,
      )
      .join('');
  }

  function readRules() {
    return [...$('rules').querySelectorAll('[data-rule]')].map((el) => {
      const v = (k) => el.querySelector(`[data-rk=${k}]`);
      return { pattern: v('pattern').value.trim(), args: v('args').value.trim(), on: v('on').checked, nice: v('nice').checked, ionice: v('ionice').checked, oom: v('oom').checked, pause: v('pause').checked };
    });
  }

  function renderHelper() {
    const st = data.status.helper;
    const label = data.status.helperLabel ?? st;
    const h = $('hstatus');
    h.textContent = label;
    h.className = st === 'installed' ? 'good' : st === 'unsafe' ? 'bad' : 'warn';
    root.querySelector('[data-g=hinstall]').hidden = st === 'installed';
    root.querySelector('[data-g=huninstall]').hidden = st === 'missing';
    const err = data.status.protectError;
    $('herror').hidden = !err;
    $('herror').textContent = err ? `Protecting failed: ${err}. The guard tries again in 30 minutes.` : '';
    if ($('hfiles').textContent !== data.helperFiles) $('hfiles').textContent = data.helperFiles;
  }

  async function loadHistory() {
    historyAt = Date.now();
    let h;
    try {
      h = await api('GET', '/api/guard/history');
    } catch {
      return;
    }
    $('hcount').textContent = `${h.count} events in the last ${h.days} days`;
    // days ago, oldest on the left
    const warn = [...h.warn].reverse();
    const pause = [...h.pause].reverse();
    $('hchart').innerHTML = chart(
      [
        { label: 'Warnings', cls: 's-tx', values: warn },
        { label: 'Pauses', cls: 's-full', values: pause },
      ],
      { format: (v) => `${Math.round(v)} a day` },
    ) + `<div class="gd-days muted"><span>${h.days - 1} days ago</span><span>today</span></div>`;
    $('events').innerHTML = `<thead><tr><th>When</th><th>Kind</th><th class="num gd-w2">RAM</th><th class="num gd-w2">Swap</th><th>What happened</th></tr></thead><tbody>${
      h.events.length
        ? h.events.map((e) => `<tr><td class="nowrap">${esc(stamp(e.at ?? 0))}</td><td class="${{ pause: 'bad', critical: 'bad', warn: 'warn', resume: 'good' }[e.kind] ?? ''}">${esc(e.kind)}</td><td class="num gd-w2">${Math.round(e.ram ?? 0)}%</td><td class="num gd-w2">${Math.round(e.swap ?? 0)}%</td><td class="gd-msg">${esc(e.message)}</td></tr>`).join('')
        : '<tr><td class="dempty" colspan="5">Nothing happened yet: no warning, no pause.</td></tr>'
    }</tbody>`;
  }

  // ---------- actions ----------

  async function save(body, okMsg) {
    try {
      const r = await api('PUT', '/api/guard/config', body);
      data.config = r.config;
      cfg = r.config;
      toast(okMsg ?? r.message, 'ok');
      render();
      return true;
    } catch (e) {
      toast(e.message, 'error');
      render();
      return false;
    }
  }

  async function send(cmd, extra = {}) {
    try {
      const r = await api('POST', '/api/guard/cmd', { cmd, ...extra });
      if (r.message) toast(r.message, 'ok');
    } catch (e) {
      toast(e.message, 'error');
    }
    poll();
  }

  async function processDialog(p) {
    const running = data.status.engine.observer === false;
    if (!running) return toast('The guard is not running: start it first.', 'error');
    if (!p.own) return toast("That is another user's process: the guard leaves it alone.", 'error');
    if (p.cli || p.protected) return toast(`${p.name} is an agent's CLI or a protected app: the guard never touches it.`);
    const r = await dialog({
      title: `Process ${p.pid}: ${p.name}`,
      body: `<pre class="k8s-pre">${esc(p.cmd)}</pre><p class="muted nxi-text">CPU ${Math.round(p.cpu ?? 0)}% · ${formatBytes(p.rss ?? 0)} · nice ${p.nice} · oom_score_adj ${p.oom}${p.agentName ? ` · agent ${esc(p.agentName)}` : ''}. Pause stops it and everything it started (a whole build) until you resume it.</p>
        <div class="gd-row-btns"><button type="button" class="btn small primary" data-pick="${p.paused ? 'resume' : 'pause'}">${p.paused ? 'Resume' : 'Pause'}</button><button type="button" class="btn small" data-pick="lower" title="nice 19, ionice idle and oom_score_adj 1000 for it and what it started">Lower priority</button><button type="button" class="btn small danger" data-pick="kill" title="SIGTERM to it and what it started, SIGKILL after 5 s">Kill…</button><input type="hidden" name="pick" /></div>`,
      ok: '',
      onOpen(form) {
        form.addEventListener('click', (e) => {
          const b = e.target.closest('[data-pick]');
          if (!b) return;
          form.pick.value = b.dataset.pick;
          form.closest('dialog').close();
          choose(b.dataset.pick);
        });
      },
    });
    void r;
    async function choose(cmd) {
      if (cmd === 'kill' && !(await confirmDo('Kill this process?', `${p.name} (pid ${p.pid}) and every process it started get SIGTERM, then SIGKILL after 5 s. Unsaved work in them is lost.`, 'Kill'))) return;
      send(cmd, { pid: p.pid, start: p.start });
    }
  }

  async function helper(op) {
    const install = op === 'install';
    const text = install
      ? 'With sudo, in a terminal below: the helper is copied to /usr/local/libexec (root:root, 0755) and a polkit policy is written (root:root, 0644; your active local session may run the helper without a password). The helper only sets oom_score_adj of one of your own processes, from -900 to 1000. Uninstall removes both files.'
      : 'With sudo, in a terminal below: the helper and its polkit policy are removed. The protected apps keep their oom_score_adj until they restart.';
    if (!(await confirmDo(install ? 'Install the root helper?' : 'Uninstall the root helper?', text, install ? 'Install' : 'Uninstall', !install))) return;
    try {
      const r = await api('POST', '/api/guard/helper', { op });
      $('termbox').hidden = false;
      $('termtitle').textContent = r.title;
      termView?.dispose();
      termView = mountTerminal($('term'), 'helper', { endpoint: '/ws/guard/term', what: 'terminal' });
      termView.focus();
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  root.addEventListener('change', async (e) => {
    const k = e.target.dataset.sw;
    if (k) {
      if (k === 'login') {
        try {
          toast((await api('POST', '/api/guard/login', { on: e.target.checked })).message, 'ok');
        } catch (er) {
          toast(er.message, 'error');
        }
        return poll();
      }
      const ok = await save({ [k]: e.target.checked }, k === 'enabled' && e.target.checked ? 'Starting the guard…' : 'Saved.');
      if (ok && k === 'enabled') setTimeout(poll, 1500);
      return;
    }
    if (e.target.closest('[data-rule]')) rulesDirty = true;
  });
  root.addEventListener('input', (e) => {
    if (e.target.closest('[data-rule]')) rulesDirty = true;
  });

  root.addEventListener('click', async (e) => {
    const t = e.target;
    const g = t.closest('[data-g]')?.dataset.g;
    if (g === 'start') {
      try {
        toast((await api('POST', '/api/guard/start')).message);
      } catch (er) {
        toast(er.message, 'error');
      }
      return setTimeout(poll, 2000);
    }
    if (g === 'resumeall') return send('resumeAll');
    if (g === 'resume') return send('resume', { pid: Number(t.closest('[data-pid]').dataset.pid) });
    if (g === 'ruleadd') {
      rules = readRules();
      rules.push({ pattern: '', args: '', on: true, nice: true, ionice: true, oom: true, pause: true });
      rulesDirty = true;
      return drawRules();
    }
    if (g === 'rulereset') {
      if (!(await confirmDo('Reset the rules?', 'The rules go back to the defaults (builds, linkers and language servers). Your own rules are removed when you save.', 'Reset'))) return;
      rules = structuredClone(data.defaults.rules);
      rulesDirty = true;
      return drawRules();
    }
    if (g === 'ruledel') {
      rules = readRules();
      const i = Number(t.closest('[data-rule]').dataset.rule);
      const [gone] = rules.splice(i, 1);
      rulesDirty = true;
      drawRules();
      return undoToast(`${gone.pattern ? `Rule "${gone.pattern}"` : 'Empty rule'} removed (Save rules keeps it so)`, () => {
        rules = readRules();
        rules.splice(Math.min(i, rules.length), 0, gone);
        drawRules();
      });
    }
    if (g === 'rulesave') {
      const list = readRules().filter((r) => r.pattern);
      if (await save({ rules: list }, 'Rules saved.')) {
        rulesDirty = false;
        rules = structuredClone(cfg.rules);
        drawRules();
      }
      return;
    }
    if (g === 'tdefaults') return fillThresholds(data.defaults.thresholds, data.defaults.interval);
    if (g === 'tsave') {
      const read = (k) => parseFloat(String(root.querySelector(`[data-t=${k}]`).value).replace(',', '.'));
      const keys = ['warnRam', 'warnSwap', 'pauseRam', 'pauseSwap', 'pausePsi', 'resumeRam', 'resumeSwap'];
      const t2 = Object.fromEntries(keys.map((k) => [k, read(k)]));
      if (keys.some((k) => !Number.isFinite(t2[k]) || t2[k] < 1 || t2[k] > 100)) return void ($('terror').textContent = 'Each threshold is a number from 1 to 100.');
      try {
        const r = await api('PUT', '/api/guard/config', { thresholds: t2, interval: Number.isFinite(read('interval')) ? read('interval') : 1.5 });
        cfg = data.config = r.config;
        toast(r.message, 'ok');
        $('terror').textContent = '';
        render();
      } catch (er) {
        $('terror').textContent = er.message;
      }
      return;
    }
    if (g === 'browsernotify') {
      Notification.requestPermission().then(() => render());
      return;
    }
    if (g === 'psave') return save({ protectExtra: $('pextra').value, protectValue: $('pvalue').value.trim() }, 'Protected apps saved.');
    if (g === 'hinstall') return helper('install');
    if (g === 'huninstall') return helper('uninstall');
    if (g === 'termclose') {
      termView?.dispose();
      termView = null;
      $('termbox').hidden = true;
      return poll();
    }
    if (g === 'limits') {
      const el = t.closest('[data-agent]');
      const v = (k) => el.querySelector(`[data-l=${k}]`).value.trim();
      try {
        const r = await api('POST', '/api/guard/limits', { agentId: el.dataset.agent, cpu: v('cpu'), high: v('high'), max: v('max'), io: v('io') });
        toast(r.message, 'ok');
      } catch (er) {
        toast(er.message, 'error');
      }
      return poll();
    }
    if (g === 'hsave') return save({ retentionDays: $('retention').value.trim() }, 'Saved.').then(loadHistory);
    if (g === 'hclear') {
      try {
        const r = await api('DELETE', '/api/guard/history');
        if (!r.removed.length) return toast('The history is empty.');
        loadHistory();
        undoToast(`History cleared (${r.removed.length} event${r.removed.length === 1 ? '' : 's'})`, async () => {
          await api('POST', '/api/guard/history/restore', { events: r.removed });
          loadHistory();
          toast('History restored', 'ok');
        });
      } catch (er) {
        toast(er.message, 'error');
      }
      return;
    }
    const tr = t.closest('[data-r=top] tr[data-i]');
    if (tr) {
      const p = topRows()[Number(tr.dataset.i)];
      if (p) processDialog(p);
    }
  });

  return {
    show() {
      if (shown) return;
      shown = true;
      historyAt = 0;
      poll();
    },
    hide() {
      shown = false;
      clearTimeout(timer);
    },
  };
}
