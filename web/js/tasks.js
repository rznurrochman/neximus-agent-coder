import { createBulk } from './bulk.js';
import { toast } from './ui.js';
import { apiFull, confirmBox, copyText, esc, fail, formDialog } from './wp6a-common.js';

// Background tasks (the desktop's menu of the same name, as a page): what the Neximus server does in the
// background, in five sections: long jobs (pulls, transfers, downloads, installs, backups, flow runs), its own
// services (the web server, the Vault agent, the terminal daemon, sync, helpers it started...), the AI agents with
// their process trees, what it runs on a schedule (Publish flows, SQL tasks), and the history of the last 24 h.
// Actions per row: Log, Open (the page it came from), Retry, Cancel / Stop (asks first); a process of an agent can
// be stopped alone. The totals at the top count CPU and RAM of everything listed.
// The indicator of the top bar (tasksIndicator) follows /ws/events ("tasks"): the jobs running, red after a failure
// newer than the last look; a click opens a popover with the running items and the latest failures.
// API: /api/tasks... (src/server/api_system/tasks.rs).
//
// Bulk selection (the shared web/js/bulk.js): a checkbox on every row that can be stopped or retried, the bar above
// the sections, "Retry" and "Cancel / Stop" for the selection.

const SECTIONS = [
  ['job', 'Long jobs', 'No long job runs now. Image pulls, file transfers, downloads, installs, backups and flow runs show here while they run.'],
  ['service', 'Services', 'No background service of Neximus runs now.'],
  ['agent', 'AI agents', 'No agent runs now.'],
  ['scheduled', 'Scheduled', "Nothing of Neximus runs on a schedule (Publish flows with a Schedule trigger, SQL tasks with a timer). The system's crontab is in Cron Jobs."],
  ['history', 'History (24 h)', 'Nothing finished in the last 24 hours.'],
];

const SEEN_KEY = 'neximus.tasks.seen';
const seenAt = () => Number(localStorage.getItem(SEEN_KEY) || 0) || 0;
const markSeen = () => {
  try {
    localStorage.setItem(SEEN_KEY, String(Date.now()));
  } catch {
    // not remembered
  }
};

const ICONS = {
  pull: 'docker',
  transfer: 'files',
  vmimage: 'vms',
  avd: 'vms',
  deps: 'deps',
  depsweb: 'deps',
  sqldump: 'sql',
  sqltask: 'sql',
  proxy: 'proxy',
  flow: 'publish',
  flowsched: 'publish',
  agent: 'agents',
  proc: 'services',
  adhoc: 'tasks',
};

function iconOf(t) {
  if (t.source === 'pull' && t.id.startsWith('pull:podman')) return 'podman';
  if (t.source === 'svc') {
    const id = t.id;
    if (id === 'svc:vault') return 'vault';
    if (id === 'svc:ptyd' || id.startsWith('svc:term.')) return 'konsole';
    if (id === 'svc:guard') return 'guard';
    if (id.startsWith('svc:files.')) return 'files';
    if (id.startsWith('svc:dockerev')) return 'docker';
    if (id.startsWith('svc:podmanev')) return 'podman';
    return 'services';
  }
  return ICONS[t.source] || 'tasks';
}

const svg = (name, cls = 'ico') => `<svg class="${cls}" aria-hidden="true"><use href="#i-${name}" /></svg>`;

// ---------- words ----------

export function fmtBytes(b) {
  if (b == null) return '';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let v = b;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return i === 0 ? `${b} B` : `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${units[i]}`;
}
const fmtRate = (r, unit) => (unit === 'B' ? `${fmtBytes(Math.max(0, Math.round(r)))}/s` : r >= 1000 ? `${(r / 1000).toFixed(1)}k ${unit}/s` : `${Math.round(r)} ${unit}/s`);
export function fmtDuration(secs) {
  const s = Math.max(0, Math.round(secs));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min ${String(s % 60).padStart(2, '0')} s`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ${String(Math.floor(s / 60) % 60).padStart(2, '0')} min`;
  return `${Math.floor(s / 86400)} d ${Math.floor(s / 3600) % 24} h`;
}
export function ago(ms, now = Date.now()) {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 10) return 'just now';
  if (s < 60) return `${s} s ago`;
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return `${Math.floor(s / 86400)} d ago`;
}
function until(ms, now = Date.now()) {
  const s = Math.max(0, Math.round((ms - now) / 1000));
  if (s < 60) return 'in less than a minute';
  if (s < 3600) return `in ${Math.floor(s / 60)} min`;
  if (s < 86400) return `in ${Math.floor(s / 3600)} h ${String(Math.floor(s / 60) % 60).padStart(2, '0')} min`;
  return `in ${Math.floor(s / 86400)} d ${Math.floor(s / 3600) % 24} h`;
}
function clock(ms, now = Date.now()) {
  const d = new Date(ms);
  const hm = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false });
  const day = (x) => new Date(x).toDateString();
  if (day(ms) === day(now)) return hm;
  if (Math.abs(ms - now) < 6.5 * 86400000) return `${d.toLocaleDateString([], { weekday: 'short' })} ${hm}`;
  return `${d.toLocaleDateString()} ${hm}`;
}

const STATE_LABEL = { queued: 'Queued', running: 'Running', done: 'Done', failed: 'Failed', cancelled: 'Cancelled', stopped: 'Stopped' };
function stateText(t) {
  if (t.kind === 'scheduled' && t.state === 'queued') return 'Waiting';
  if (t.kind === 'scheduled' && t.state === 'stopped') return 'Off';
  if (t.kind === 'agent') return t.status || 'running';
  return STATE_LABEL[t.state] || t.state;
}
const active = (t) => t.state === 'queued' || t.state === 'running';

function line2(t, now) {
  const parts = [];
  if (t.kind === 'scheduled') {
    if (t.nextRunMs) parts.push(`Next run ${until(t.nextRunMs, now)} (${clock(t.nextRunMs, now)})`);
    if (t.schedule) parts.push(`schedule ${t.schedule}`);
    if (t.status) parts.push(t.status);
    return parts.join(' · ');
  }
  if (t.status && t.kind !== 'agent') parts.push(t.status);
  if (active(t)) {
    if (t.doneBytes != null && t.totalBytes != null && t.rateUnit === 'B') parts.push(`${fmtBytes(t.doneBytes)} of ${fmtBytes(t.totalBytes)}`);
    else if (t.doneBytes) parts.push(fmtBytes(t.doneBytes));
    if (t.rate > 0) parts.push(fmtRate(t.rate, t.rateUnit));
    if (t.eta != null) parts.push(`${fmtDuration(t.eta)} left`);
  }
  if (!active(t) && t.finishedMs) parts.push(t.startedMs ? `ended ${ago(t.finishedMs, now)} · took ${fmtDuration((t.finishedMs - t.startedMs) / 1000)}` : `ended ${ago(t.finishedMs, now)}`);
  else if (t.startedMs) parts.push(`${t.kind === 'job' ? 'started' : 'since'} ${clock(t.startedMs, now)} (${fmtDuration((now - t.startedMs) / 1000)})`);
  return parts.join(' · ');
}

function resources(t) {
  if (t.cpu == null || t.rss == null) return '';
  const kids = t.kind === 'agent' && t.children?.length ? ` · ${t.children.length + 1} processes` : '';
  return `CPU ${Math.round(t.cpu)}% · RAM ${fmtBytes(t.rss)}${kids}`;
}

const matches = (t, q) => !q || [t.title, t.subtitle, t.target, t.sourceLabel, t.status, STATE_LABEL[t.state], t.error].some((f) => String(f ?? '').toLowerCase().includes(q));

// ---------- the page ----------

export function tasksPage(container, { openTarget = () => {} } = {}) {
  const st = {
    visible: false,
    data: null,
    error: '',
    query: '',
    show: 'all',
    folded: new Set(JSON.parse(localStorage.getItem('neximus.tasks.folded') || '[]')),
    timer: null,
    loading: false,
  };

  container.classList.add('wp-page', 'tasks-page');
  container.innerHTML = `
    <section class="wp-main">
      <div class="files-bar wp-bar tk-bar-top">
        <span class="wp-logo" aria-hidden="true">${svg('tasks', '')}</span>
        <b class="wp-title">Background tasks</b>
        <span class="wp-chips" data-el="totals"></span>
        <span class="spacer"></span>
        <span class="tk-updated" data-el="updated"></span>
      </div>
      <div class="tk-tools">
        <input type="search" data-el="q" placeholder="Search name, host, state…" spellcheck="false" autocomplete="off" />
        <select data-el="show" title="Which sections to show">
          <option value="all">Everything</option>${SECTIONS.map(([k, title]) => `<option value="${k}">${esc(title)}</option>`).join('')}
        </select>
        <label class="tk-notify" title="A notification (desktop and phone) when a job that ran 5 s or more finishes or fails"><input type="checkbox" data-el="notify" /> Notify when a long job ends</label>
        <span class="spacer"></span>
        <button class="btn small" data-act="clear" title="Empty the history and forget the finished jobs the menus keep">Clear finished</button>
        <button class="btn small" data-act="refresh" title="Refresh">&#8635;</button>
      </div>
      <div class="bulk-bar tk-bulkbar" data-el="bulkbar"></div>
      <div class="wp-body tk-body" data-el="body"></div>
    </section>`;
  const $ = (n) => container.querySelector(`[data-el="${n}"]`);
  const body = $('body');

  $('q').addEventListener('input', (e) => {
    st.query = e.target.value.trim().toLowerCase();
    render();
  });
  $('show').addEventListener('change', (e) => {
    st.show = e.target.value;
    render();
  });
  $('notify').addEventListener('change', async (e) => {
    try {
      await apiFull('PUT', '/api/tasks/notify', { on: e.target.checked });
      toast(e.target.checked ? 'A notification when a long job ends.' : 'No notifications of background tasks.');
    } catch (err) {
      fail(err);
    }
  });
  container.addEventListener('click', async (e) => {
    const b = e.target.closest('[data-act]');
    if (!b) return;
    const id = b.closest('[data-id]')?.dataset.id;
    const act = b.dataset.act;
    if (act === 'refresh') return load();
    if (act === 'clear') return clearFinished();
    if (act === 'fold') {
      const key = b.dataset.key;
      if (st.folded.has(key)) st.folded.delete(key);
      else st.folded.add(key);
      localStorage.setItem('neximus.tasks.folded', JSON.stringify([...st.folded]));
      return render();
    }
    const t = find(id);
    if (!t) return;
    if (act === 'log') return showLog(t);
    if (act === 'open') return open(t);
    if (act === 'retry') return run(`/api/tasks/${encodeURIComponent(t.id)}/retry`, 'Started again.');
    if (act === 'cancel') return cancel(t);
    if (act === 'kill') return killChild(t, Number(b.dataset.pid));
  });

  const selectable = (t) => t.canCancel || t.canRetry;
  const live = (id) => st.data?.items?.find((t) => t.id === id) ?? st.data?.history?.find((t) => t.id === id);
  const bulk = createBulk({
    one: 'item',
    many: 'items',
    redraw: () => render(),
    done: () => load(),
    actions: [
      {
        name: 'retry',
        label: 'Retry',
        verb: 'Starting again',
        applies: (id) => (live(id)?.canRetry ? true : 'cannot be run again'),
        run: (id) => apiFull('POST', `/api/tasks/${encodeURIComponent(id)}/retry`).then(() => ''),
      },
      {
        name: 'cancel',
        label: 'Cancel / Stop',
        verb: 'Stopping',
        danger: true,
        subtitle: 'Jobs are cancelled (what they did so far may stay); services, agents and processes are stopped.',
        applies: (id) => (live(id)?.canCancel ? true : 'not running'),
        detail: (id) => {
          const t = live(id);
          return t ? `${t.sourceLabel} · ${t.target || STATE_LABEL[t.state] || ''}` : null;
        },
        warn: (id) => (live(id)?.kind === 'agent' ? 'an agent: its CLI and everything it started stop' : null),
        run: (id) => apiFull('POST', `/api/tasks/${encodeURIComponent(id)}/cancel`).then(() => ''),
      },
    ],
  });
  bulk.attach(body, $('bulkbar'));

  const find = (id) => st.data?.items?.find((t) => t.id === id) ?? st.data?.history?.find((t) => t.id === id);

  async function load() {
    if (st.loading) return;
    st.loading = true;
    try {
      st.data = await apiFull('GET', `/api/tasks?seen=${seenAt()}`);
      st.error = '';
      markSeen();
    } catch (err) {
      st.error = err.message;
    } finally {
      st.loading = false;
    }
    render();
  }

  async function run(url, ok) {
    try {
      await apiFull('POST', url);
      if (ok) toast(ok);
    } catch (err) {
      fail(err);
    }
    load();
  }

  async function cancel(t) {
    const what = {
      job: [`Cancel ${t.title}?`, `${t.sourceLabel} · ${t.target}. The job stops; what it did so far may stay.`],
      agent: [`Stop the agent ${t.title}?`, 'Its CLI and everything it started (builds, tests, servers) are stopped.'],
      scheduled: [`Cancel the run of ${t.title}?`, 'The run in progress stops; the schedule stays.'],
      service: [`${t.stopLabel} ${t.title}?`, `${t.sourceLabel} · ${t.subtitle || t.target}`],
    }[t.kind] ?? [`Stop ${t.title}?`, ''];
    if (!(await confirmBox(what[0], what[1], { ok: t.stopLabel || 'Stop', danger: true }))) return;
    run(`/api/tasks/${encodeURIComponent(t.id)}/cancel`, t.kind === 'job' ? 'Cancelling…' : 'Stopping…');
  }

  async function killChild(t, pid) {
    const c = t.children?.find((x) => x.pid === pid);
    if (!(await confirmBox(`Stop process ${pid}?`, `${c?.cmd || c?.name || ''}\n\nIt gets SIGTERM, as from the terminal. The agent keeps running.`, { ok: 'Stop', danger: true }))) return;
    run(`/api/tasks/${encodeURIComponent(t.id)}/children/${pid}/stop`, `Process ${pid} stopped.`);
  }

  async function clearFinished() {
    if (!(await confirmBox('Clear finished?', 'Empties the history and forgets the finished jobs the menus keep (finished transfers, pulls, backups…). What runs is not touched.', { ok: 'Clear' }))) return;
    run('/api/tasks/history/clear', 'Cleared.');
  }

  function open(t) {
    const o = t.open;
    if (!o?.web) return;
    if (t.kind === 'agent') return openTarget(`agent:${t.id.slice('agent:'.length)}`);
    openTarget(`view:${o.web}`);
  }

  async function showLog(t) {
    let text = '';
    try {
      text = (await apiFull('GET', `/api/tasks/${encodeURIComponent(t.id)}/log`)).text;
    } catch (err) {
      text = err.message;
    }
    const r = await formDialog({
      title: `${t.sourceLabel} · ${t.title}`,
      body: `<pre class="wp-pre tk-log">${esc(text || '(empty)')}</pre>`,
      buttons: [{ label: 'Copy', value: 'copy' }, { label: 'Close', value: 'close', kind: 'primary' }],
      cancel: '',
      wide: true,
      onOpen: (form) => {
        const pre = form.querySelector('.tk-log');
        requestAnimationFrame(() => (pre.scrollTop = pre.scrollHeight));
      },
    });
    if (r?.button === 'copy') copyText(text, 'Log copied');
  }

  // ---------- rendering ----------

  function sections() {
    const items = st.data?.items ?? [];
    const hist = st.data?.history ?? [];
    return SECTIONS.filter(([k]) => st.show === 'all' || st.show === k).map(([key, title, empty]) => {
      const list =
        key === 'history' ? hist : key === 'job' ? items.filter((t) => t.kind === 'job' && active(t)) : items.filter((t) => t.kind === key);
      return { key, title, empty, list: list.filter((t) => matches(t, st.query)) };
    });
  }

  function buttons(t) {
    const b = [];
    if (t.hasLog) b.push(`<button class="btn small" data-act="log" title="The log / last output">Log</button>`);
    if (t.open?.web) b.push(`<button class="btn small" data-act="open" title="Open ${esc(t.open.label)}">Open</button>`);
    if (t.canRetry) b.push(`<button class="btn small" data-act="retry" title="Run it again">Retry</button>`);
    if (t.canCancel) b.push(`<button class="btn small danger" data-act="cancel" title="${esc(t.stopLabel)} (asks first)">${esc(t.stopLabel)}</button>`);
    return b.join('');
  }

  function rowHtml(t, now) {
    const pct = t.progress != null ? Math.round(t.progress * 100) : null;
    const bar =
      active(t) && t.kind === 'job'
        ? pct != null
          ? `<div class="tk-progress"><span class="tk-track"><i style="width:${pct}%"></i></span><span class="tk-pct">${pct}%</span></div>`
          : `<div class="tk-progress"><span class="tk-track tk-indet"><i></i></span></div>`
        : '';
    const meta = [t.sourceLabel, t.target].filter(Boolean).join(' · ');
    const res = resources(t);
    const runs = t.lastRuns?.length
      ? `<div class="tk-runs"><span class="tk-dim">Last runs</span>${t.lastRuns.map((r) => `<span class="tk-run ${r.ok ? 'ok' : 'bad'}" title="${esc(r.text)}">${r.ok ? '✓' : '✕'} ${esc(ago(r.at, now))}</span>`).join('')}</div>`
      : '';
    const kids =
      t.kind === 'agent' && t.children?.length
        ? `<div class="tk-kids">${t.children
            .slice(0, 24)
            .map(
              (c) =>
                `<div class="tk-kid"><code>${c.pid}</code><span class="tk-cmd" title="${esc(c.cmd || c.name)}">${esc(c.cmd || c.name)}</span><span class="tk-kres">${c.cpu != null ? Math.round(c.cpu) + '%' : '–'} · ${fmtBytes(c.rss)}</span><button class="btn small danger tk-kill" data-act="kill" data-pid="${c.pid}" title="Stop this process (asks first)">Stop</button></div>`,
            )
            .join('')}${t.children.length > 24 ? `<div class="tk-dim">… ${t.children.length - 24} more</div>` : ''}</div>`
        : '';
    // the shared row checkbox (web/js/bulk.js) on what can be stopped or retried
    const pick = selectable(t);
    return `<article class="tk-row s-${esc(t.state)} k-${esc(t.kind)} ${pick ? bulk.rowClass(t.id) : ''}" data-id="${esc(t.id)}"${pick ? ` data-bulk-row="${esc(t.id)}"` : ''}>
      <span class="tk-lead">${pick ? bulk.checkHtml(t.id) : ''}</span>
      <span class="tk-ico s-${esc(t.state)}">${svg(iconOf(t))}</span>
      <div class="tk-main">
        <div class="tk-head"><b class="tk-title">${esc(t.title)}</b><span class="tk-state s-${esc(t.state)}">${esc(stateText(t))}</span></div>
        ${meta ? `<div class="tk-meta">${esc(meta)}</div>` : ''}
        ${t.subtitle ? `<div class="tk-sub">${esc(t.subtitle)}</div>` : ''}
        ${bar}
        <div class="tk-line">${esc(line2(t, now))}</div>
        ${res ? `<div class="tk-res">${esc(res)}</div>` : ''}
        ${t.error ? `<div class="tk-err">${esc(String(t.error).slice(0, 400))}</div>` : ''}
        ${runs}${kids}
      </div>
      <div class="tk-actions">${buttons(t)}</div>
    </article>`;
  }

  function renderTotals() {
    const t = st.data?.totals ?? {};
    const failed = (st.data?.history ?? []).filter((h) => h.state === 'failed').length;
    const chip = (text, cls = '', title = '') => `<span class="wp-chip ${cls}" title="${esc(title)}">${esc(text)}</span>`;
    const n = (k) => t[k] ?? 0;
    $('totals').innerHTML = [
      chip(`${n('jobs')} job${n('jobs') === 1 ? '' : 's'} running`, n('jobs') ? 'active-chip' : '', 'Long jobs queued or running'),
      chip(`${n('services')} service${n('services') === 1 ? '' : 's'}`, '', 'Background services and helper processes of Neximus'),
      chip(`${n('agents')} agent${n('agents') === 1 ? '' : 's'}`, n('agents') ? 'good' : '', 'AI agents running'),
      chip(`${n('scheduled')} scheduled`, '', "Neximus's own schedules"),
      failed ? chip(`${failed} failed (24 h)`, 'bad', 'Failed in the last 24 hours (History)') : '',
      chip(t.cpu != null ? `CPU ${Math.round(t.cpu)}% · RAM ${fmtBytes(t.rss)} · ${n('processes')} processes` : 'CPU / RAM: measuring…', '', 'CPU (100% = one core) and memory of every process listed here, each counted once'),
    ].join('');
  }

  function render() {
    if (!st.visible) return;
    $('notify').checked = st.data?.notify !== false;
    $('updated').textContent = st.data ? `updated ${clock(st.data.at)}` : '';
    renderTotals();
    if (st.error && !st.data) {
      body.innerHTML = `<div class="wp-empty tk-error">Could not load: ${esc(st.error)}</div>`;
      return;
    }
    if (!st.data) {
      body.innerHTML = '<div class="wp-empty">Loading…</div>';
      return;
    }
    const now = Date.now();
    // keyed: a row is replaced only when it changed (hover and focus stay on the others)
    const want = sections();
    const picks = want.filter((s) => !st.folded.has(s.key)).flatMap((s) => s.list).filter(selectable);
    bulk.update(picks.map((t) => ({ id: t.id, label: t.title })), picks.map((t) => t.id));
    $('bulkbar').innerHTML = bulk.barHtml();
    const keys = want.map((s) => s.key).join(',');
    if (body.dataset.keys !== keys) {
      body.innerHTML = want.map((s) => `<section class="tk-sec" data-sec="${s.key}"></section>`).join('');
      body.dataset.keys = keys;
    }
    for (const s of want) {
      const sec = body.querySelector(`[data-sec="${s.key}"]`);
      const folded = st.folded.has(s.key);
      const head = `<button class="tk-sec-head" data-act="fold" data-key="${s.key}" aria-expanded="${!folded}"><span class="tk-caret">${folded ? '▸' : '▾'}</span>${esc(s.title)}<span class="tk-count">${s.list.length}</span></button>`;
      const html = folded ? '' : s.list.length ? s.list.map((t) => rowHtml(t, now)).join('') : `<p class="tk-empty">${esc(st.query ? 'Nothing matches the search.' : s.empty)}</p>`;
      let headEl = sec.querySelector(':scope > .tk-sec-head');
      if (!headEl || headEl.outerHTML !== head) {
        sec.innerHTML = `${head}<div class="tk-list"></div>`;
        headEl = sec.firstElementChild;
      }
      const list = sec.querySelector(':scope > .tk-list');
      if (list.dataset.html === html) continue;
      list.dataset.html = html;
      const tmp = document.createElement('div');
      tmp.innerHTML = html;
      const next = [...tmp.children];
      const old = new Map([...list.children].filter((c) => c.dataset.id).map((c) => [c.dataset.id, c]));
      list.replaceChildren(
        ...next.map((n) => {
          const o = n.dataset.id && old.get(n.dataset.id);
          return o && o.outerHTML === n.outerHTML ? o : n;
        }),
      );
    }
  }

  return {
    show() {
      st.visible = true;
      markSeen();
      render();
      load();
      clearInterval(st.timer);
      st.timer = setInterval(() => document.visibilityState === 'visible' && load(), 1500);
    },
    hide() {
      st.visible = false;
      clearInterval(st.timer);
      st.timer = null;
    },
    focusSearch() {
      $('q').focus();
    },
  };
}

// ---------- the indicator of the top bar and its popover ----------

export function tasksIndicator(button, popover, { openPage = () => {}, openTarget = () => {} } = {}) {
  let ev = { running: 0, jobs: [], failed: [] };
  const failedNew = () => ev.failed.filter((f) => (f.finishedMs ?? 0) > seenAt());

  function paint() {
    const failed = failedNew().length;
    button.classList.toggle('busy', ev.running > 0);
    button.classList.toggle('bad', failed > 0);
    button.querySelector('[data-el="n"]').textContent = ev.running > 0 ? String(ev.running) : failed > 0 ? `✕ ${failed}` : '';
    button.title = `Background tasks: ${ev.running} job${ev.running === 1 ? '' : 's'} running${failed ? `, ${failed} failed recently` : ''}. Click: the running items and the latest failures`;
    const badge = document.getElementById('tasks-live-count');
    if (badge) {
      badge.textContent = ev.running ? String(ev.running) : failed ? '!' : '';
      badge.classList.toggle('bad', failed > 0);
    }
    if (!popover.hidden) renderPop();
  }

  function renderPop() {
    const now = Date.now();
    const jobs = ev.jobs ?? [];
    const fails = ev.failed ?? [];
    popover.innerHTML = `
      <div class="tk-pop-head">${svg('tasks')}<b>Background tasks</b><span class="spacer"></span><span class="tk-dim">${ev.running} running</span></div>
      <div class="tk-pop-body">
        ${jobs.length ? '' : '<p class="tk-empty">No long job runs now.</p>'}
        ${jobs
          .map((t) => {
            const pct = t.progress != null ? Math.round(t.progress * 100) : null;
            const info = [t.sourceLabel, pct != null ? `${pct}%` : '', t.rate > 0 ? fmtRate(t.rate, t.rateUnit) : '', t.eta != null ? `${fmtDuration(t.eta)} left` : ''].filter(Boolean).join(' · ');
            return `<div class="tk-pop-job"><div class="tk-pop-title">${esc(t.title)}</div><span class="tk-track${pct == null ? ' tk-indet' : ''}"><i style="width:${pct ?? 30}%"></i></span><div class="tk-dim">${esc(info)}${t.target ? ` · ${esc(t.target)}` : ''}</div></div>`;
          })
          .join('')}
        ${ev.running > jobs.length ? `<p class="tk-dim">… and ${ev.running - jobs.length} more</p>` : ''}
        ${
          fails.length
            ? `<div class="tk-pop-sub">Latest failures</div>${fails
                .slice(0, 3)
                .map((f) => `<div class="tk-pop-fail"><span class="tk-x">✕</span><div><div>${esc(`${f.sourceLabel}: ${f.title}`)}</div><div class="tk-dim">${esc(String(f.error ?? '').slice(0, 140))} · ${esc(ago(f.finishedMs, now))}</div></div></div>`)
                .join('')}`
            : ''
        }
      </div>
      <div class="tk-pop-foot"><button class="btn primary small" data-pop="open">Open Background tasks</button></div>`;
  }

  function close() {
    popover.hidden = true;
    button.setAttribute('aria-expanded', 'false');
  }

  button.addEventListener('click', (e) => {
    e.stopPropagation();
    if (!popover.hidden) return close();
    markSeen();
    renderPop();
    popover.hidden = false;
    button.setAttribute('aria-expanded', 'true');
    paint();
  });
  popover.addEventListener('click', (e) => {
    e.stopPropagation();
    if (e.target.closest('[data-pop="open"]')) {
      close();
      openPage();
    }
  });
  document.addEventListener('click', () => !popover.hidden && close());
  document.addEventListener('keydown', (e) => e.key === 'Escape' && !popover.hidden && close());

  return {
    setEvents(v) {
      ev = v ?? ev;
      paint();
    },
    seen() {
      markSeen();
      paint();
    },
    openTarget,
  };
}
