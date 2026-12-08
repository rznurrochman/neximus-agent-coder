import { api, wsUrl } from './api.js';
import { askLocalSudo } from './sudo.js';
import { mountTerminal } from './terminal.js';
import { escapeHtml, formatBytes, toast } from './ui.js';
import { confirmDo, dialog, prompt } from './vms.js';
import { createBulk } from './bulk.js';

// The Android (AVD) tab of the Virtual machines page: the AVD Manager of the machine the Neximus server runs on
// (src/vms/avd/ through /api/avd, src/server/pages_infra/avd.rs). The AVDs and the devices adb sees on the left,
// the one chosen on the right: its settings and start options, and for a running device its screen (screenshots
// refreshed about every second; a click is a tap, a drag a swipe, keys and text are sent back), logcat (a
// WebSocket), APK upload, `adb shell` in a web terminal and emulator snapshots. System images are a view of their
// own (download / remove as jobs with progress). A missing SDK is installed through the Dependencies run.
//
// mountAvd(container) renders into the container and returns { show, hide, focusSearch } (polling only while shown).

const POLL_MS = 2500;
const JOB_POLL_MS = 800;
const SCREEN_MS = 1000;
const NAME_RE = /^[A-Za-z0-9._-]{1,64}$/;
const LEVELS = [
  ['V', 'Verbose'],
  ['D', 'Debug'],
  ['I', 'Info'],
  ['W', 'Warn'],
  ['E', 'Error'],
  ['F', 'Fatal'],
];
const MAX_LOG = 5000;
const esc = escapeHtml;
const recall = (k, d = null) => {
  try {
    return localStorage.getItem(k) ?? d;
  } catch {
    return d;
  }
};
const remember = (k, v) => {
  try {
    localStorage.setItem(k, v);
  } catch {
    // not remembered
  }
};
const mib = (n) => (n >= 1024 ? `${(n / 1024).toFixed(n % 1024 ? 1 : 0)} GB` : `${n} MB`);
const shortPath = (p) => String(p ?? '').replace(/^\/home\/[^/]+/, '~');
const gpuLabel = (g) => ({ auto: 'Automatic', host: 'Host GPU', swiftshader_indirect: 'Software (SwiftShader)', angle_indirect: 'ANGLE', guest: 'Guest', off: 'Off' })[g] ?? g;
const MISSING_LABEL = { sdk: 'Android SDK', 'cmdline-tools': 'Command-line tools (sdkmanager, avdmanager)', emulator: 'Emulator', 'platform-tools': 'Platform tools (adb)', java: 'Java (JDK)', kvm: 'KVM (fast virtualization)' };

export function mountAvd(root) {
  root.classList.add('avd-main');
  root.innerHTML = `
    <div class="files-bar docker-bar avd-bar" data-a="bar">
      <span class="type-dot" style="--c: var(--accent)"></span>
      <span class="avd-where" title="The AVD Manager works on the machine that runs Neximus: the SSH servers of the VMs tab are not used here">This machine (the Neximus server)</span>
      <span class="status-text" data-a="status"></span>
      <nav class="avd-views" role="tablist">
        <button class="avd-view" data-x="view" data-v="devices" role="tab">Devices</button>
        <button class="avd-view" data-x="view" data-v="images" role="tab">System images</button>
      </nav>
      <button class="btn small" data-x="refresh" title="Refresh (and look for the SDK again)">&#8635;</button>
    </div>
    <section class="avd-sdk" data-a="sdk" hidden></section>
    <div class="vm-split avd-split" data-a="split">
      <aside class="vm-side avd-side">
        <div class="vm-side-head"><b>Android Virtual Devices</b> <span class="muted" data-a="count"></span></div>
        <div class="vm-side-tools">
          <button class="btn small primary" data-x="new">+ New AVD</button>
          <button class="btn small" data-x="view" data-v="images">System images</button>
        </div>
        <input type="search" data-a="search" placeholder="Search name, Android version, device…" spellcheck="false" autocomplete="off" />
        <div class="vm-jobs" data-a="jobs"></div>
        <div class="bulk-bar" data-a="bulk"></div>
        <div class="vm-list avd-list" data-a="list"></div>
      </aside>
      <section class="vm-detail avd-detail" data-a="detail">
        <div class="vm-empty muted" data-a="empty">Choose an AVD or a running device, or make one: + New AVD.</div>
        <div class="vm-shown" data-a="shown" hidden>
          <div class="vm-head">
            <button class="btn small vm-back avd-back" data-x="back" title="Back to the list">&#8592;</button>
            <span class="vm-dot" data-a="d-dot"></span>
            <b class="vm-name" data-a="d-name"></b>
            <span class="vm-state" data-a="d-state"></span>
            <code class="muted ellipsis" data-a="d-sub"></code>
          </div>
          <div class="vm-actions" data-a="d-actions"></div>
          <nav class="docker-tabs avd-tabs" data-a="tabs"></nav>
          <div class="vm-tab avd-tab" data-a="tab"></div>
        </div>
      </section>
    </div>
    <section class="avd-images" data-a="images" hidden></section>`;
  const $ = (name) => root.querySelector(`[data-a="${name}"]`);
  queueMicrotask(() => avdBulk.attach($('list'), $('bulk')));

  let data = null; // the last /api/avd
  let shown = false;
  let timer = 0;
  let jobTimer = 0;
  let loading = false;
  let view = recall('neximus.avdView') === 'images' ? 'images' : 'devices';
  let selected = recall('neximus.avdSelected'); // "avd:NAME" | "dev:SERIAL"
  let tab = recall('neximus.avdTab') || 'overview';
  let query = '';
  let detailOpen = false;
  let focusMode = false; // the list hidden, for a larger screen
  let seeded = false;
  const seen = new Map(); // job id / notice time -> shown
  const busy = new Map(); // key -> what the page sent, until the overview shows it
  let tabSig = '';
  let screen = null; // the screen tab's state
  let logcat = null; // the logcat tab's state
  let term = null; // { serial, view }
  let images = null; // { list, note, licence, at } of /api/avd/images/available
  let imagesLoading = false;
  let imgFilter = { q: '', api: '', group: '', abi: 'host', installed: false, obsolete: false };
  let deps = null; // a Dependencies run started from here: { id, view }
  const narrowMq = matchMedia('(max-width: 700px)');

  // ---------- data ----------

  const avdOf = (name) => data?.avds.find((a) => a.name === name) ?? null;
  const runningOf = (serial) => data?.running.find((r) => r.serial === serial) ?? null;
  const runningOfAvd = (a) => (a?.running_serial ? runningOf(a.running_serial) : (data?.running.find((r) => r.avd === a?.name) ?? null));

  // what is selected: { kind: 'avd', avd, run } | { kind: 'dev', run }
  function current() {
    if (!data || !selected) return null;
    if (selected.startsWith('avd:')) {
      const avd = avdOf(selected.slice(4));
      return avd ? { kind: 'avd', avd, run: runningOfAvd(avd) } : null;
    }
    const run = runningOf(selected.slice(4));
    return run ? { kind: 'dev', run } : null;
  }
  // the serial a device tool talks to, when the device is up
  const serialOf = (c) => (c?.run && c.run.state === 'device' ? c.run.serial : null);
  const stopping = (serial) => !!serial && (data?.stopping ?? []).includes(serial);

  // ---------- bulk: Start / Stop / Delete the selected AVDs, each through its single route ----------

  const bulkAvd = (k) => avdOf(k.slice(4));
  const isUp = (a) => !!(a.pid || runningOfAvd(a));
  const avdBulk = createBulk({
    one: 'AVD',
    many: 'AVDs',
    redraw: () => renderList(),
    done: () => poll(),
    actions: [
      {
        name: 'start',
        label: 'Start',
        verb: 'Starting',
        applies: (k) => {
          const a = bulkAvd(k);
          if (!a) return 'gone';
          if (isUp(a)) return 'already running';
          if (a.broken) return a.broken;
          return data?.sdk.ok_for.run ? true : 'the emulator cannot run here yet (see the SDK note)';
        },
        detail: (k) => (bulkAvd(k) ? `${bulkAvd(k).android_name || `API ${bulkAvd(k).api}`} · ${mib(bulkAvd(k).ram_mb)} RAM` : null),
        notes: (ids) => (ids.length > 2 ? [`${ids.length} emulators at once need a lot of memory: each takes its RAM (and more).`] : []),
        run: async (k) => {
          const r = await api('POST', '/api/avd/start', { name: bulkAvd(k).name, opts: startOpts() });
          return r.running?.serial ? `on ${r.running.serial}` : '';
        },
      },
      {
        name: 'stop',
        label: 'Stop',
        verb: 'Stopping',
        applies: (k) => {
          const a = bulkAvd(k);
          if (!a) return 'gone';
          const r = runningOfAvd(a);
          if (r) return stopping(r.serial) ? 'stopping already' : true;
          return a.pid ? 'still starting: adb does not list it yet' : 'not running';
        },
        run: async (k) => {
          await api('POST', '/api/avd/stop', { serial: runningOfAvd(bulkAvd(k)).serial });
          return 'stopping';
        },
      },
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        subtitle: 'The AVDs and everything in them (apps, data, snapshots) are removed. System images stay installed.',
        applies: (k) => {
          const a = bulkAvd(k);
          if (!a) return 'gone';
          return isUp(a) ? 'running: stop it first' : true;
        },
        detail: (k) => (bulkAvd(k) ? `${mib(bulkAvd(k).size_on_disk_mb)} on disk` : null),
        run: async (k) => {
          await api('POST', '/api/avd/delete', { name: bulkAvd(k).name });
          if (selected === k) selected = null;
          return '';
        },
      },
    ],
  });

  async function poll() {
    clearTimeout(timer);
    if (!shown) return;
    if (loading) return void (timer = setTimeout(poll, POLL_MS));
    loading = true;
    try {
      data = await api('GET', '/api/avd');
      announce();
      render();
    } catch (e) {
      $('status').textContent = e.message;
      $('status').dataset.tone = 'bad';
    } finally {
      loading = false;
      if (shown) timer = setTimeout(poll, POLL_MS);
    }
    pollJobsSoon();
  }

  // the jobs (image downloads, APK installs) move faster than the rest: polled on their own while one runs
  function pollJobsSoon() {
    clearTimeout(jobTimer);
    if (!shown || !(data?.jobs ?? []).some((j) => !j.done)) return;
    jobTimer = setTimeout(async () => {
      try {
        data.jobs = (await api('GET', '/api/avd/jobs')).jobs;
        announce();
        renderJobs();
        if (view === 'images') renderImageJobs();
        if (tab === 'apps') renderAppsJobs();
      } catch {
        // the next poll tries again
      }
      pollJobsSoon();
    }, JOB_POLL_MS);
  }

  // the end of work done on the server: a toast once
  function announce() {
    for (const j of data.jobs) {
      const k = `job|${j.id}`;
      if (seeded && j.done && !seen.has(k)) {
        toast(j.error ? `${j.title}: ${j.error}` : `${j.title}: ${j.text}`, j.error ? (j.cancelled ? '' : 'error') : 'ok');
        if (j.kind.startsWith('image-')) images = null;
        if (j.kind.startsWith('image-') && view === 'images') loadImages(false);
      }
      if (j.done) seen.set(k, true);
    }
    for (const n of data.notices ?? []) {
      const k = `notice|${n.at}`;
      if (seeded && !seen.has(k)) toast(n.message, n.ok ? 'ok' : 'error');
      seen.set(k, true);
    }
    for (const [k, b] of busy) if (Date.now() - b.at > 20000) busy.delete(k);
    seeded = true;
  }

  // ---------- rendering ----------

  function render() {
    renderBar();
    renderSdk();
    root.querySelector('.avd-split').hidden = view !== 'devices';
    $('images').hidden = view !== 'images';
    if (view === 'devices') {
      renderJobs();
      renderList();
      renderDetail();
      applyStack();
    } else {
      renderImages();
    }
  }

  function renderBar() {
    for (const b of root.querySelectorAll('.avd-view')) {
      b.classList.toggle('active', b.dataset.v === view);
      b.setAttribute('aria-selected', String(b.dataset.v === view));
    }
    const st = $('status');
    if (!data) {
      st.textContent = 'loading…';
      st.dataset.tone = 'muted';
      return;
    }
    const s = data.sdk;
    st.textContent = s.missing.length ? `SDK: ${s.missing.length} missing` : 'SDK ready';
    st.dataset.tone = s.missing.length ? 'bad' : 'good';
    st.title = `SDK: ${s.root}${s.root_exists ? '' : ' (not there)'}\nAVDs: ${s.avd_home}\nFast system images here: ${s.host_abi}${s.display ? '' : '\nNo display: emulators run headless'}`;
  }

  // what the SDK lacks, and the button that installs it through the Dependencies run
  function renderSdk() {
    const box = $('sdk');
    const s = data?.sdk;
    const missing = s?.missing ?? [];
    const running = deps && !deps.done;
    box.hidden = !s || (!missing.length && !deps);
    if (box.hidden) return;
    const sig = JSON.stringify([missing, s.hints, s.kvm, !!deps, deps?.done, deps?.exit, s.display]);
    if (box.dataset.sig === sig) return;
    box.dataset.sig = sig;
    const onlyKvm = missing.length === 1 && missing[0] === 'kvm';
    const items = missing.map((m, i) => `<li><b>${esc(MISSING_LABEL[m] ?? m)}</b><span class="muted">${esc(s.hints[i] ?? '')}</span></li>`).join('');
    box.innerHTML = `
      <div class="avd-sdk-head">
        <b>${missing.length ? (onlyKvm ? 'Emulators cannot start yet' : 'The Android SDK is not complete on this server') : 'Android SDK'}</b>
        <span class="spacer"></span>
        ${onlyKvm ? '' : `<button class="btn small primary" data-x="deps" ${running ? 'disabled' : ''}>${running ? '<span class="nxi-spin"></span> Installing…' : 'Install Android SDK + emulator'}</button>`}
        <button class="btn small" data-x="redetect">Check again</button>
      </div>
      ${missing.length ? `<ul class="avd-missing">${items}</ul>` : ''}
      ${missing.includes('kvm') ? `<p class="avd-kvm warn">${esc(s.kvm.hint || 'KVM is not usable: emulators would be very slow.')} Neximus does not change groups or install KVM itself.</p>` : ''}
      ${onlyKvm ? '' : '<p class="muted avd-sdk-note">The button runs the Android items of Dependencies (Android SDK command-line tools and the emulator, with Java and platform-tools as needed) in a terminal of the server, then looks again.</p>'}
      ${deps ? `<div class="avd-deps"><div class="avd-deps-head"><b>Dependencies run</b><span class="muted" data-a="deps-state">${esc(deps.done ? (deps.exit === 0 ? 'finished: all ok' : `finished (exit ${deps.exit ?? '?'})`) : 'running…')}</span><span class="spacer"></span>${deps.done ? '' : '<button class="btn small danger" data-x="deps-stop">Stop</button>'}<button class="btn small" data-x="deps-close">Close</button></div><div class="avd-deps-term" data-a="deps-term"></div></div>` : ''}`;
    if (deps) {
      deps.view?.dispose();
      deps.view = mountTerminal(box.querySelector('[data-a="deps-term"]'), deps.id, { endpoint: '/ws/deps', what: 'install' });
    }
  }

  function renderJobs() {
    const jobs = (data?.jobs ?? []).filter((j) => !j.done || !seen.get(`closed|${j.id}`));
    const recent = jobs.filter((j) => !j.done || (j.finished && Date.now() / 1000 - j.finished < 30));
    $('jobs').innerHTML = recent.map(jobHtml).join('');
  }

  function jobHtml(j) {
    const pct = j.percent ?? null;
    const bar = j.done ? '' : `<span class="vm-progress ${pct == null ? 'indeterminate' : ''}"><span style="width:${pct == null ? 30 : pct}%"></span></span>`;
    const btn = j.done ? `<button class="btn tiny" data-x="job-close" data-id="${esc(j.id)}">Close</button>` : `<button class="btn tiny danger" data-x="job-cancel" data-id="${esc(j.id)}" ${j.kind === 'apk-install' ? 'hidden' : ''}>Cancel</button>`;
    const state = j.error ? `<span class="bad">${esc(j.error)}</span>` : esc(`${pct != null && !j.done ? `${pct}% · ` : ''}${j.text}`);
    return `<div class="vm-job" data-job="${esc(j.id)}"><b class="ellipsis" title="${esc(j.title)}">${esc(j.title)}</b>${bar}<span class="vm-job-text muted">${state}</span>${btn}</div>`;
  }

  function stateOf(c) {
    const r = c?.run;
    if (r && stopping(r.serial)) return ['busy', 'stopping…'];
    if (c?.avd && busy.get(`avd:${c.avd.name}`)) return ['busy', busy.get(`avd:${c.avd.name}`).text];
    if (c?.avd?.broken) return ['broken', 'broken'];
    if (!r) return c?.avd?.pid ? ['busy', 'starting…'] : ['stopped', 'stopped'];
    if (r.state === 'starting') return ['busy', 'starting…'];
    if (r.state !== 'device') return ['paused', r.state];
    if (!r.booted) return ['busy', 'booting…'];
    return ['running', r.kind === 'device' ? 'connected' : 'running'];
  }

  function renderList() {
    const avds = data?.avds ?? [];
    const others = (data?.running ?? []).filter((r) => !(r.kind === 'emulator' && r.avd && avds.some((a) => a.name === r.avd)));
    const ql = query.trim().toLowerCase();
    const match = (...xs) => !ql || xs.join(' ').toLowerCase().includes(ql);
    $('count').textContent = data ? `${avds.length}` : '';
    const shownAvds = avds.filter((a) => match(a.name, a.display_name, a.android_name, a.api, a.device_name, a.tag_label, a.abi));
    // the bulk bar: every AVD, the ones the search shows (devices adb sees are not ours to delete)
    avdBulk.update(
      avds.map((a) => ({ id: `avd:${a.name}`, label: a.display_name || a.name })),
      shownAvds.map((a) => `avd:${a.name}`),
    );
    const bar = avdBulk.barHtml();
    if ($('bulk').dataset.html !== bar) {
      $('bulk').innerHTML = bar;
      $('bulk').dataset.html = bar;
    }
    const cards = shownAvds
      .map((a) => {
        const c = { kind: 'avd', avd: a, run: runningOfAvd(a) };
        const [st, label] = stateOf(c);
        const up = st === 'running' || st === 'busy' || st === 'paused';
        const k = `avd:${a.name}`;
        return `<div class="avd-card ${k === selected ? 'selected' : ''} ${avdBulk.rowClass(k)}" data-key="${esc(k)}" data-bulk-row="${esc(k)}" data-state="${st}" tabindex="0">
          <div class="vm-card-top">${avdBulk.checkHtml(k)}<span class="vm-dot"></span><b class="ellipsis" title="${esc(a.name)}">${esc(a.display_name || a.name)}</b><span class="vm-state">${esc(label)}</span></div>
          <div class="vm-card-mid muted"><span class="ellipsis">${esc(a.android_name || `API ${a.api}`)} · ${esc(a.tag_label || a.tag)} · ${esc(a.device_name || a.device_id)}</span></div>
          ${a.broken ? `<div class="avd-card-warn bad">${esc(a.broken)}</div>` : ''}
          <div class="vm-card-act">
            ${up ? `<button class="btn tiny" data-x="stop" data-key="${esc(k)}" ${c.run && !stopping(c.run.serial) ? '' : 'disabled'}>Stop</button><button class="btn tiny" data-x="go" data-tab="screen" data-key="${esc(k)}">Screen</button>` : `<button class="btn tiny primary" data-x="start" data-key="${esc(k)}" ${a.broken || !data.sdk.ok_for.run ? 'disabled' : ''} title="${esc(startTitle())}">Start</button>`}
            <span class="muted avd-card-size">${esc(mib(a.ram_mb))} RAM · ${esc(mib(a.size_on_disk_mb))} on disk</span>
          </div>
        </div>`;
      })
      .join('');
    const devs = others
      .filter((r) => match(r.serial, r.model, r.avd ?? '', r.state))
      .map((r) => {
        const c = { kind: 'dev', run: r };
        const [st, label] = stateOf(c);
        const k = `dev:${r.serial}`;
        return `<div class="avd-card ${k === selected ? 'selected' : ''}" data-key="${esc(k)}" data-state="${st}" tabindex="0">
          <div class="vm-card-top"><span class="vm-dot"></span><b class="ellipsis">${esc(r.model || r.serial)}</b><span class="vm-state">${esc(label)}</span></div>
          <div class="vm-card-mid muted"><span class="ellipsis">${esc(r.kind === 'device' ? 'Physical device' : `Emulator${r.avd ? ` (${r.avd})` : ''}`)} · ${esc(r.serial)}</span></div>
        </div>`;
      })
      .join('');
    const empty = !avds.length ? `<p class="muted vm-note">${data ? (data.sdk.ok_for.create ? 'No AVD yet: + New AVD makes one from an installed system image.' : 'No AVD yet. Install the SDK first (above).') : 'Loading…'}</p>` : '';
    const html = `${empty}${cards}${devs ? `<div class="avd-list-head muted">Other devices adb sees</div>${devs}` : ''}`;
    if ($('list').dataset.html !== html) {
      $('list').innerHTML = html;
      $('list').dataset.html = html;
    }
  }

  const startTitle = () => (data && !data.sdk.ok_for.run ? `Cannot start: ${data.sdk.missing.includes('kvm') ? data.sdk.kvm.hint : 'the emulator, adb or KVM is missing.'}` : 'Start with the options last used (headless on a server without a display)');

  function tabsFor(c) {
    const t = [];
    if (c.kind === 'avd') t.push(['overview', 'Overview']);
    t.push(['screen', 'Screen'], ['logcat', 'Logcat'], ['apps', 'Apps'], ['shell', 'Shell']);
    if (c.kind === 'avd' || c.run?.kind === 'emulator') t.push(['snapshots', 'Snapshots']);
    return t;
  }

  function renderDetail() {
    const c = current();
    $('empty').hidden = !!c;
    $('shown').hidden = !c;
    if (!c) {
      tabSig = '';
      closeTools();
      return;
    }
    const tabs = tabsFor(c);
    if (!tabs.some((t) => t[0] === tab)) tab = tabs[0][0];
    const [st, label] = stateOf(c);
    $('shown').dataset.state = st;
    $('d-name').textContent = c.kind === 'avd' ? c.avd.display_name || c.avd.name : c.run.model || c.run.serial;
    $('d-state').textContent = label;
    $('d-sub').textContent = c.kind === 'avd' ? `${c.avd.android_name} · API ${c.avd.api} · ${c.avd.abi}${c.run ? ` · ${c.run.serial}` : ''}` : `${c.run.serial} · ${c.run.kind}`;
    const acts = actionsHtml(c, st);
    if ($('d-actions').dataset.html !== acts) {
      $('d-actions').innerHTML = acts;
      $('d-actions').dataset.html = acts;
    }
    const tabsHtml = tabs.map(([k, l]) => `<button class="dtab ${k === tab ? 'active' : ''}" data-x="tab" data-tab="${k}">${l}</button>`).join('');
    if ($('tabs').dataset.html !== tabsHtml) {
      $('tabs').innerHTML = tabsHtml;
      $('tabs').dataset.html = tabsHtml;
    }
    renderTab(c);
  }

  function actionsHtml(c, st) {
    const serial = serialOf(c);
    const up = !!c.run || st === 'busy';
    const b = (x, label, extra = '') => `<button class="btn small ${extra}" data-x="${x}">${label}</button>`;
    const out = [];
    if (c.kind === 'avd') {
      const a = c.avd;
      if (!up) {
        out.push(`<button class="btn small primary" data-x="start" ${a.broken || !data.sdk.ok_for.run ? 'disabled' : ''} title="${esc(startTitle())}">&#9654; Start</button>`);
        out.push(b('start-opts', 'Start with options…'));
      } else {
        out.push(`<button class="btn small" data-x="stop" ${c.run && !stopping(c.run.serial) ? '' : 'disabled'}>&#9632; Stop</button>`);
      }
      out.push(`<span class="avd-sep"></span>`);
      out.push(`<button class="btn small" data-x="edit" ${up ? 'disabled title="Stop it first"' : ''}>Edit hardware…</button>`);
      out.push(b('duplicate', 'Duplicate…'));
      out.push(`<button class="btn small" data-x="rename" ${up ? 'disabled title="Stop it first"' : ''}>Rename…</button>`);
      out.push(`<button class="btn small" data-x="wipe" ${up ? 'disabled title="Stop it first"' : ''}>Wipe data…</button>`);
      out.push(`<button class="btn small danger" data-x="delete" ${up ? 'disabled title="Stop it first"' : ''}>Delete…</button>`);
    } else if (c.run.kind === 'emulator') {
      out.push(`<button class="btn small" data-x="stop" ${stopping(c.run.serial) ? 'disabled' : ''}>&#9632; Stop</button>`);
    }
    if (c.run && !serial) out.push(`<span class="muted avd-act-note">${esc(c.run.state === 'unauthorized' ? 'Allow USB debugging on the device (the prompt on its screen).' : c.run.state === 'starting' ? 'The emulator is starting…' : `adb says: ${c.run.state}`)}</span>`);
    return out.join('');
  }

  function renderTab(c) {
    const box = $('tab');
    const serial = serialOf(c);
    // (the overview shows every field; the device tools only care about the device being up)
    const sig = `${tab}|${selected}|${serial}|${c.run?.booted}|${tab === 'overview' ? JSON.stringify([c.avd, c.run]) : ''}`;
    if (sig === tabSig) {
      if (tab === 'apps') renderAppsJobs();
      return;
    }
    // a tab drawn again (another tab, device, or the device going up or away) ends the live parts of the old one
    closeTools();
    tabSig = sig;
    if (tab === 'overview') return showOverview(box, c);
    if (!serial) {
      box.innerHTML = `<p class="muted vm-note">${esc(c.kind === 'avd' && !c.run ? 'Start the emulator to use its screen, logcat, apps, shell and snapshots.' : c.run?.state === 'starting' ? 'The emulator is starting: adb sees it in a moment.' : `The device is not ready (adb: ${c.run?.state ?? 'gone'}).`)}</p>`;
      return;
    }
    if (tab === 'screen') return showScreen(box, serial, c);
    if (tab === 'logcat') return showLogcat(box, serial);
    if (tab === 'apps') return showApps(box, serial);
    if (tab === 'shell') return showShell(box, serial);
    if (tab === 'snapshots') return showSnapshots(box, serial, c);
  }

  function closeTools() {
    stopScreen();
    stopLogcat();
    if (term) {
      term.view.dispose();
      term = null;
    }
  }

  function applyStack() {
    const narrow = narrowMq.matches;
    const open = detailOpen && !!current();
    const focus = !narrow && focusMode && !!current();
    root.querySelector('.avd-split').dataset.mode = narrow ? (open ? 'detail' : 'list') : focus ? 'focus' : 'both';
    root.querySelector('.avd-back').hidden = !narrow && !focus;
    $('bar').hidden = narrow && open;
    if (narrow && open) $('sdk').hidden = true;
  }

  function select(key, openTab = null) {
    if (key !== selected) {
      closeTools();
      tabSig = '';
    }
    selected = key;
    remember('neximus.avdSelected', key);
    detailOpen = true;
    if (openTab) setTab(openTab);
    render();
  }

  function setTab(t) {
    tab = t;
    remember('neximus.avdTab', t);
    renderDetail();
  }

  function setView(v) {
    if (v === view) return;
    view = v;
    remember('neximus.avdView', v);
    if (v === 'images') {
      closeTools();
      tabSig = '';
      if (!images) loadImages(false);
    }
    render();
  }

  // ---------- overview ----------

  function showOverview(box, c) {
    const a = c.avd;
    const r = c.run;
    const chip = (t, cls = '') => `<span class="chip ${cls}">${esc(t)}</span>`;
    const row = (k, v) => `<div class="avd-kv"><span class="muted">${esc(k)}</span><span>${v}</span></div>`;
    const snaps = a.snapshots.length ? a.snapshots.map((s) => chip(s)).join(' ') : '<span class="muted">none</span>';
    box.innerHTML = `<div class="vm-overview">
      <div class="vm-chips">${chip(a.android_name || `API ${a.api}`)}${chip(`API ${a.api}`)}${chip(a.tag_label || a.tag)}${chip(a.abi)}${chip(a.device_name || a.device_id)}${r ? chip(r.serial, 'vm-live') : ''}${r?.headless ? chip('headless') : ''}</div>
      ${a.broken ? `<p class="bad nxi-text">${esc(a.broken)}</p>` : ''}
      <div class="avd-kvs">
        ${row('Memory (RAM)', esc(mib(a.ram_mb)))}
        ${row('Internal storage', esc(mib(a.storage_mb)))}
        ${row('SD card', esc(a.sdcard_mb ? mib(a.sdcard_mb) : 'none'))}
        ${row('Graphics', esc(gpuLabel(a.gpu)))}
        ${row('Keyboard', a.keyboard ? 'hardware keyboard' : 'on-screen only')}
        ${row('Device frame', a.frame ? 'shown' : 'hidden')}
        ${row('System image', `<code>${esc(a.image_pkg)}</code>`)}
        ${row('Size on disk', esc(mib(a.size_on_disk_mb)))}
        ${row('Folder', `<code class="avd-path" title="${esc(a.path)}">${esc(shortPath(a.path))}</code> <button class="btn tiny" data-x="copy" data-text="${esc(a.path)}">Copy</button>`)}
        ${row('Snapshots on disk', snaps)}
        ${r ? row('Running', esc(`${r.serial}${r.port ? ` · console port ${r.port}` : ''}${r.pid ? ` · PID ${r.pid}` : ''}${r.booted ? ' · booted' : ' · booting'}`)) : ''}
      </div>
      <details class="avd-log" ${a.broken ? '' : ''}><summary>Emulator log</summary><pre class="vm-pre" data-a="log">…</pre></details>
    </div>`;
    const det = box.querySelector('.avd-log');
    det.ontoggle = async () => {
      if (!det.open) return;
      try {
        const r2 = await api('GET', `/api/avd/log?name=${encodeURIComponent(a.name)}&n=80`);
        box.querySelector('[data-a="log"]').textContent = r2.log || 'No log yet: it is written when Neximus starts the emulator.';
      } catch (e) {
        box.querySelector('[data-a="log"]').textContent = e.message;
      }
    };
  }

  // ---------- the screen ----------

  function showScreen(box, serial, c) {
    const live = recall('neximus.avdLive', '1') === '1';
    box.innerHTML = `<div class="avd-screen-wrap">
      <div class="avd-screen" data-a="screen" tabindex="0" title="Click to tap, drag to swipe; while it has the focus, typing goes to the device">
        <img data-a="img" alt="" draggable="false" />
        <p class="muted avd-screen-msg" data-a="smsg">${c.run?.booted ? 'Loading the screen…' : 'The device is booting: the screen shows once it is up.'}</p>
      </div>
      <div class="avd-screen-side">
        <div class="avd-screen-row">
          <label class="check avd-live" title="A new screenshot about every second"><input type="checkbox" data-a="live" ${live ? 'checked' : ''}/> Live</label>
          <button class="btn small" data-x="shot" title="Take a screenshot now">&#8635;</button>
          <button class="btn small" data-x="save-shot" title="Save the screenshot as PNG">PNG</button>
          <button class="btn small avd-expand" data-x="expand" title="Wider: hide the list (again to show it)">&#10530;</button>
        </div>
        <div class="avd-keys">
          <button class="btn small" data-x="key" data-key="KEY_BACK" title="Back">&#9664;<span> Back</span></button>
          <button class="btn small" data-x="key" data-key="KEY_HOME" title="Home">&#9679;<span> Home</span></button>
          <button class="btn small" data-x="key" data-key="KEY_RECENTS" title="Recent apps">&#9632;<span> Recents</span></button>
          <button class="btn small" data-x="key" data-key="KEY_POWER" title="Power (screen on / off)">&#9211;<span> Power</span></button>
          <button class="btn small" data-x="key" data-key="KEY_VOLUME_DOWN" title="Volume down">&#8722;<span> Vol</span></button>
          <button class="btn small" data-x="key" data-key="KEY_VOLUME_UP" title="Volume up">+<span> Vol</span></button>
        </div>
        <form class="avd-type" data-a="type">
          <input name="text" placeholder="Text to type on the device…" spellcheck="false" autocomplete="off" maxlength="1000" />
          <span class="avd-type-btns">
            <button class="btn small primary" value="send">Send</button>
            <button class="btn small" type="button" data-x="key" data-key="KEY_ENTER" title="Enter">&#8629;</button>
            <button class="btn small" type="button" data-x="key" data-key="KEY_DEL" title="Backspace">&#9003;</button>
          </span>
        </form>
        <p class="muted avd-screen-info" data-a="sinfo"></p>
      </div>
    </div>`;
    screen = { serial, live, timer: 0, url: null, w: 0, h: 0, busy: false, down: null, buf: '', bufTimer: 0, gone: false, blob: null };
    const img = box.querySelector('[data-a="img"]');
    const el = box.querySelector('[data-a="screen"]');
    box.querySelector('[data-a="live"]').onchange = (e) => {
      screen.live = e.target.checked;
      remember('neximus.avdLive', screen.live ? '1' : '0');
      if (screen.live) shot();
    };
    box.querySelector('[data-a="type"]').onsubmit = (e) => {
      e.preventDefault();
      const input = e.target.text;
      if (!input.value) return;
      sendInput({ text: input.value });
      input.value = '';
    };
    // a click is a tap, a drag a swipe (in the screenshot's pixels = the device's)
    // (the image is drawn with object-fit: contain: centred, bars on two sides)
    const at = (ev) => {
      const r = img.getBoundingClientRect();
      if (!screen?.w || !r.width) return null;
      const k = Math.min(r.width / screen.w, r.height / screen.h);
      const ox = (r.width - screen.w * k) / 2;
      const oy = (r.height - screen.h * k) / 2;
      const x = Math.round((ev.clientX - r.left - ox) / k);
      const y = Math.round((ev.clientY - r.top - oy) / k);
      if (x < 0 || y < 0 || x >= screen.w || y >= screen.h) return null;
      return { x, y, t: performance.now() };
    };
    img.onpointerdown = (ev) => {
      ev.preventDefault();
      el.focus();
      screen.down = at(ev);
      img.setPointerCapture?.(ev.pointerId);
    };
    img.onpointerup = (ev) => {
      const from = screen.down;
      screen.down = null;
      const to = at(ev);
      if (!from || !to) return;
      const far = Math.hypot(to.x - from.x, to.y - from.y) > Math.max(12, screen.w / 60);
      if (far) sendInput({ swipe: { x1: from.x, y1: from.y, x2: to.x, y2: to.y, ms: Math.min(2000, Math.max(100, Math.round(to.t - from.t))) } });
      else {
        ripple(el, ev);
        sendInput({ tap: { x: from.x, y: from.y } });
      }
    };
    // keys typed while the screen has the focus
    el.onkeydown = (ev) => {
      if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
      const special = { Enter: 'KEY_ENTER', Backspace: 'KEY_DEL', Escape: 'KEY_BACK', Home: 'KEY_HOME' }[ev.key];
      if (special) {
        ev.preventDefault();
        flushTyped();
        return sendInput({ key: special });
      }
      if (ev.key.length === 1 && ev.key >= ' ' && ev.key <= '~') {
        ev.preventDefault();
        screen.buf += ev.key;
        clearTimeout(screen.bufTimer);
        screen.bufTimer = setTimeout(flushTyped, 250);
      }
    };
    shot();
  }

  function flushTyped() {
    if (!screen?.buf) return;
    const t = screen.buf;
    screen.buf = '';
    sendInput({ text: t });
  }

  function ripple(el, ev) {
    const r = el.getBoundingClientRect();
    const dot = document.createElement('span');
    dot.className = 'avd-ripple';
    dot.style.left = `${ev.clientX - r.left}px`;
    dot.style.top = `${ev.clientY - r.top}px`;
    el.append(dot);
    setTimeout(() => dot.remove(), 500);
  }

  async function sendInput(what) {
    const s = screen?.serial ?? serialOf(current());
    if (!s) return;
    try {
      await api('POST', '/api/avd/input', { serial: s, ...what });
      if (screen) {
        clearTimeout(screen.timer);
        screen.timer = setTimeout(shot, 350);
      }
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  // one screenshot at a time; the next one about a second after this one started
  async function shot() {
    const s = screen;
    if (!s || s.busy) return;
    clearTimeout(s.timer);
    s.busy = true;
    const t0 = performance.now();
    try {
      const res = await fetch(`/api/avd/screen?serial=${encodeURIComponent(s.serial)}&t=${Date.now()}`, { cache: 'no-store' });
      if (!res.ok) throw new Error((await res.json().catch(() => null))?.error || `${res.status} ${res.statusText}`);
      const blob = await res.blob();
      if (screen !== s) return;
      const url = URL.createObjectURL(blob);
      const img = $('tab').querySelector('[data-a="img"]');
      await new Promise((ok) => {
        img.onload = ok;
        img.onerror = ok;
        img.src = url;
      });
      if (s.url) URL.revokeObjectURL(s.url);
      s.url = url;
      s.blob = blob;
      s.w = img.naturalWidth;
      s.h = img.naturalHeight;
      const msg = $('tab').querySelector('[data-a="smsg"]');
      if (msg) msg.hidden = !!s.w;
      const info = $('tab').querySelector('[data-a="sinfo"]');
      if (info) info.textContent = s.w ? `${s.w} × ${s.h} · ${Math.round(performance.now() - t0)} ms per screenshot. Click to tap, drag to swipe; keys typed while the screen has the focus go to the device.` : 'The screenshot is not an image.';
    } catch (e) {
      const msg = $('tab').querySelector('[data-a="smsg"]');
      if (msg && screen === s) {
        msg.hidden = false;
        msg.textContent = e.message;
      }
    } finally {
      s.busy = false;
      if (screen === s && s.live && shown) s.timer = setTimeout(shot, Math.max(150, SCREEN_MS - (performance.now() - t0)));
    }
  }

  function stopScreen() {
    if (!screen) return;
    clearTimeout(screen.timer);
    clearTimeout(screen.bufTimer);
    if (screen.url) URL.revokeObjectURL(screen.url);
    screen = null;
  }

  // ---------- logcat ----------

  function showLogcat(box, serial) {
    const f = { level: recall('neximus.avdLogLevel', ''), tag: '', q: '' };
    box.innerHTML = `<div class="avd-logcat">
      <div class="avd-log-bar">
        <select data-a="lv" title="The lowest level shown"><option value="">All levels</option>${LEVELS.map(([k, l]) => `<option value="${k}" ${k === f.level ? 'selected' : ''}>${k} · ${l}+</option>`).join('')}</select>
        <input data-a="ltag" placeholder="Tag" spellcheck="false" autocomplete="off" />
        <input type="search" data-a="lq" placeholder="Text in tag or message" spellcheck="false" autocomplete="off" />
        <span class="avd-log-btns">
          <button class="btn small" data-x="log-pause">Pause</button>
          <button class="btn small" data-x="log-clear" title="Clear the device's log buffer and this view">Clear</button>
          <button class="btn small" data-x="log-save" title="Download the lines shown">Save</button>
        </span>
        <span class="muted avd-log-state" data-a="lstate">connecting…</span>
      </div>
      <div class="avd-log-lines" data-a="lines" tabindex="0"></div>
    </div>`;
    logcat = { serial, ws: null, lines: [], held: [], paused: false, filter: f, timer: 0, follow: true };
    const linesEl = box.querySelector('[data-a="lines"]');
    linesEl.onscroll = () => {
      if (logcat) logcat.follow = linesEl.scrollTop + linesEl.clientHeight >= linesEl.scrollHeight - 30;
    };
    const refilter = () => {
      clearTimeout(logcat.timer);
      logcat.timer = setTimeout(() => connectLogcat(true), 350);
    };
    box.querySelector('[data-a="lv"]').onchange = (e) => {
      logcat.filter.level = e.target.value;
      remember('neximus.avdLogLevel', e.target.value);
      refilter();
    };
    box.querySelector('[data-a="ltag"]').oninput = (e) => {
      logcat.filter.tag = e.target.value.trim();
      refilter();
    };
    box.querySelector('[data-a="lq"]').oninput = (e) => {
      logcat.filter.q = e.target.value.trim();
      refilter();
    };
    connectLogcat(false);
  }

  function connectLogcat(reset) {
    const l = logcat;
    if (!l) return;
    l.ws?.close();
    if (reset) {
      l.lines = [];
      l.held = [];
      $('tab').querySelector('[data-a="lines"]').innerHTML = '';
    }
    const qs = new URLSearchParams({ serial: l.serial, level: l.filter.level, tag: l.filter.tag, q: l.filter.q, backlog: '1000' });
    const ws = new WebSocket(wsUrl(`/ws/avd/logcat?${qs}`));
    l.ws = ws;
    const state = (t) => {
      const el = $('tab').querySelector('[data-a="lstate"]');
      if (el && logcat === l) el.textContent = t;
    };
    ws.onopen = () => state('live');
    ws.onmessage = (ev) => {
      if (logcat !== l || l.ws !== ws) return;
      const m = JSON.parse(ev.data);
      if (m.t === 'lines') {
        if (l.paused) {
          l.held.push(...m.d);
          if (l.held.length > MAX_LOG) l.held.splice(0, l.held.length - MAX_LOG);
          state(`paused · ${l.held.length} new`);
        } else addLines(m.d);
      } else if (m.t === 'error') {
        state(m.d);
        toast(m.d, 'error');
      } else if (m.t === 'end') state('ended: the device went away');
    };
    ws.onclose = () => {
      if (logcat === l && l.ws === ws) state('closed');
    };
  }

  function addLines(lines) {
    const l = logcat;
    const el = $('tab').querySelector('[data-a="lines"]');
    if (!l || !el || !lines.length) return;
    l.lines.push(...lines);
    const frag = document.createDocumentFragment();
    for (const x of lines) {
      const row = document.createElement('div');
      row.className = `avd-ll lv-${x.level || 'none'}`;
      row.innerHTML = x.level ? `<span class="t">${esc(x.time.slice(6, 14))}<i>${esc(x.time.slice(14))}</i></span><span class="p">${x.pid}</span><span class="v">${x.level}</span><span class="g" title="${esc(x.tag)}">${esc(x.tag)}</span><span class="m">${esc(x.msg)}</span>` : `<span class="m sep">${esc(x.msg)}</span>`;
      frag.append(row);
    }
    el.append(frag);
    const extra = l.lines.length - MAX_LOG;
    if (extra > 0) {
      l.lines.splice(0, extra);
      for (let i = 0; i < extra && el.firstChild; i++) el.firstChild.remove();
    }
    if (l.follow) el.scrollTop = el.scrollHeight;
  }

  function stopLogcat() {
    if (!logcat) return;
    clearTimeout(logcat.timer);
    logcat.ws?.close();
    logcat = null;
  }

  async function logcatAct(x, btn) {
    const l = logcat;
    if (!l) return;
    if (x === 'log-pause') {
      l.paused = !l.paused;
      btn.textContent = l.paused ? 'Resume' : 'Pause';
      btn.classList.toggle('primary', l.paused);
      if (!l.paused) {
        const held = l.held;
        l.held = [];
        addLines(held);
        $('tab').querySelector('[data-a="lstate"]').textContent = 'live';
      }
    } else if (x === 'log-clear') {
      try {
        await api('POST', '/api/avd/logcat/clear', { serial: l.serial });
      } catch (e) {
        toast(e.message, 'error');
      }
      l.lines = [];
      l.held = [];
      $('tab').querySelector('[data-a="lines"]').innerHTML = '';
    } else if (x === 'log-save') {
      const text = l.lines.map((x2) => (x2.level ? `${x2.time} ${String(x2.pid).padStart(5)} ${String(x2.tid).padStart(5)} ${x2.level} ${x2.tag}: ${x2.msg}` : x2.msg)).join('\n');
      const a = document.createElement('a');
      a.href = URL.createObjectURL(new Blob([`${text}\n`], { type: 'text/plain' }));
      a.download = `logcat-${l.serial}-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, '-')}.txt`;
      a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 2000);
    }
  }

  // ---------- apps (APK upload) ----------

  function showApps(box, serial) {
    box.innerHTML = `<div class="vm-sections avd-apps">
      <section>
        <div class="vm-sec-head"><b>Install an APK</b></div>
        <label class="avd-drop" data-a="drop">
          <input type="file" accept=".apk,application/vnd.android.package-archive" data-a="file" hidden />
          <span class="avd-drop-big">Drop an .apk here</span>
          <span class="muted">or <u>choose a file</u> · up to 512 MB · installed with <code>adb install -r -t</code> (replaces an older version, test builds allowed)</span>
        </label>
        <div class="avd-upload" data-a="upload" hidden><span class="ellipsis" data-a="up-name"></span><span class="vm-progress"><span data-a="up-bar" style="width:0%"></span></span><span class="muted" data-a="up-text"></span><button class="btn tiny" data-x="up-cancel">Cancel</button></div>
      </section>
      <section>
        <div class="vm-sec-head"><b>Installs on this device</b></div>
        <div class="vm-jobs" data-a="apk-jobs"></div>
        <p class="muted" data-a="apk-none">None yet.</p>
      </section>
    </div>`;
    const drop = box.querySelector('[data-a="drop"]');
    box.querySelector('[data-a="file"]').onchange = (e) => {
      const f = e.target.files?.[0];
      e.target.value = '';
      if (f) uploadApk(serial, f);
    };
    drop.ondragover = (e) => {
      e.preventDefault();
      drop.classList.add('over');
    };
    drop.ondragleave = () => drop.classList.remove('over');
    drop.ondrop = (e) => {
      e.preventDefault();
      drop.classList.remove('over');
      const f = e.dataTransfer?.files?.[0];
      if (f) uploadApk(serial, f);
    };
    renderAppsJobs();
  }

  function renderAppsJobs() {
    const box = $('tab').querySelector('[data-a="apk-jobs"]');
    const serial = serialOf(current());
    if (!box || !serial) return;
    const jobs = (data?.jobs ?? []).filter((j) => j.kind === 'apk-install' && j.target === serial && !seen.get(`closed|${j.id}`)).reverse();
    const html = jobs.map(jobHtml).join('');
    if (box.dataset.html !== html) {
      box.innerHTML = html;
      box.dataset.html = html;
    }
    $('tab').querySelector('[data-a="apk-none"]').hidden = jobs.length > 0;
  }

  let upload = null;
  function uploadApk(serial, file) {
    if (!/\.apk$/i.test(file.name)) return toast('Choose an .apk file.', 'error');
    if (file.size > 512 * 1024 * 1024) return toast('The APK is larger than 512 MB.', 'error');
    if (upload) return toast('An upload runs already.', 'error');
    const box = $('tab');
    const show = (pct, text) => {
      const u = box.querySelector('[data-a="upload"]');
      if (!u) return;
      u.hidden = false;
      box.querySelector('[data-a="up-name"]').textContent = file.name;
      box.querySelector('[data-a="up-bar"]').style.width = `${pct}%`;
      box.querySelector('[data-a="up-text"]').textContent = text;
    };
    const xhr = new XMLHttpRequest();
    upload = xhr;
    xhr.open('POST', `/api/avd/apk?serial=${encodeURIComponent(serial)}&name=${encodeURIComponent(file.name)}`);
    xhr.setRequestHeader('Content-Type', 'application/octet-stream');
    xhr.upload.onprogress = (e) => e.lengthComputable && show(Math.round((e.loaded / e.total) * 100), `${formatBytes(e.loaded)} of ${formatBytes(e.total)}`);
    const done = () => {
      upload = null;
      const u = box.querySelector('[data-a="upload"]');
      if (u) u.hidden = true;
    };
    xhr.onload = () => {
      done();
      let body = null;
      try {
        body = JSON.parse(xhr.responseText);
      } catch {
        // not JSON
      }
      if (xhr.status >= 200 && xhr.status < 300) {
        toast(`Uploaded ${file.name}: installing…`, 'ok');
        poll();
      } else toast(body?.error || `Upload failed (${xhr.status}).`, 'error');
    };
    xhr.onerror = () => {
      done();
      toast('Upload failed: the connection broke.', 'error');
    };
    xhr.onabort = () => {
      done();
      toast('Upload cancelled.');
    };
    show(0, `0 of ${formatBytes(file.size)}`);
    xhr.send(file);
  }

  // ---------- adb shell ----------

  function showShell(box, serial) {
    const open = (data?.shells ?? []).includes(serial);
    box.innerHTML = `<div class="vm-console">
      <div class="vm-vbar">
        ${open ? '' : '<button class="btn small primary" data-x="shell-open">Open adb shell</button>'}
        <button class="btn small" data-x="shell-close" ${open ? '' : 'disabled'}>Close shell</button>
        <code class="muted ellipsis">adb -s ${esc(serial)} shell</code>
      </div>
      <div class="vm-term" data-a="term">${open ? '' : '<p class="muted vm-note">A shell on the device, in a terminal of the server: <code>adb shell</code>.</p>'}</div>
    </div>`;
    if (open) attachShell(serial);
  }

  function attachShell(serial) {
    const tbox = $('tab').querySelector('[data-a="term"]');
    if (!tbox) return;
    term?.view.dispose();
    tbox.innerHTML = '';
    term = { serial, view: mountTerminal(tbox, serial, { endpoint: '/ws/avd/shell', what: 'shell' }) };
    const close = $('tab').querySelector('[data-x="shell-close"]');
    if (close) close.disabled = false;
  }

  async function shellAct(x, serial) {
    try {
      if (x === 'shell-open') {
        await api('POST', '/api/avd/shell', { serial });
        if (data && !data.shells.includes(serial)) data.shells.push(serial);
        tabSig = '';
        renderDetail();
      } else {
        await api('DELETE', `/api/avd/shell?serial=${encodeURIComponent(serial)}`);
        if (data) data.shells = data.shells.filter((s) => s !== serial);
        term?.view.dispose();
        term = null;
        tabSig = '';
        renderDetail();
      }
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  // ---------- snapshots ----------

  async function showSnapshots(box, serial, c) {
    box.innerHTML = `<div class="vm-sections"><section>
      <div class="vm-sec-head"><b>Snapshots</b><span class="spacer"></span><button class="btn small primary" data-x="snap-save">Save a snapshot…</button><button class="btn small" data-x="snap-reload">&#8635;</button></div>
      <p class="muted">A snapshot keeps the whole running state of the emulator (apps, memory, screen); loading one goes back to it in seconds. The emulator saves <code>default_boot</code> itself when it stops (quick boot).</p>
      <div data-a="snaps"><p class="muted">Loading…</p></div>
    </section></div>`;
    if (c.run?.kind !== 'emulator') {
      box.querySelector('[data-a="snaps"]').innerHTML = '<p class="muted">Snapshots are for emulators.</p>';
      return;
    }
    try {
      const r = await api('GET', `/api/avd/snapshots?serial=${encodeURIComponent(serial)}`);
      const el = box.querySelector('[data-a="snaps"]');
      if (!el) return;
      el.innerHTML = r.snapshots.length
        ? r.snapshots.map((s) => `<div class="vm-row"><b>${esc(s.name)}</b><span class="muted">${esc(s.size)} · ${esc(s.date)}</span><span class="vm-row-act"><button class="btn tiny primary" data-x="snap-load" data-name="${esc(s.name)}">Load</button><button class="btn tiny danger" data-x="snap-del" data-name="${esc(s.name)}">Delete</button></span></div>`).join('')
        : '<p class="muted">No snapshot yet.</p>';
    } catch (e) {
      const el = box.querySelector('[data-a="snaps"]');
      if (el) el.innerHTML = `<p class="bad">${esc(e.message)}</p>`;
    }
  }

  async function snapAct(x, name, serial) {
    try {
      if (x === 'snap-save') {
        const n = await prompt('Save a snapshot', 'Name', `snap-${new Date().toISOString().slice(0, 16).replace(/[:T]/g, '-')}`, 'Letters, digits, dot, dash and underscore.');
        if (!n) return;
        if (!NAME_RE.test(n)) return toast('Snapshot names: letters, digits, dot, dash and underscore, at most 64.', 'error');
        toast('Saving the snapshot…');
        await api('POST', '/api/avd/snapshots', { serial, name: n, action: 'save' });
        toast(`Snapshot ${n} saved.`, 'ok');
      } else if (x === 'snap-load') {
        if (!(await confirmDo('Load snapshot', `Go back to snapshot "${name}"? What happened on the device since is lost (unless saved in another snapshot).`, 'Load', false))) return;
        await api('POST', '/api/avd/snapshots', { serial, name, action: 'load' });
        toast(`Snapshot ${name} loaded.`, 'ok');
      } else if (x === 'snap-del') {
        if (!(await confirmDo('Delete snapshot', `Delete snapshot "${name}"? This cannot be undone.`, 'Delete'))) return;
        await api('DELETE', `/api/avd/snapshots?serial=${encodeURIComponent(serial)}&name=${encodeURIComponent(name)}`);
        toast(`Snapshot ${name} deleted.`, 'ok');
      }
    } catch (e) {
      toast(e.message, 'error');
    }
    tabSig = '';
    renderDetail();
  }

  // ---------- AVD actions ----------

  function startOpts() {
    let o = {};
    try {
      o = JSON.parse(recall('neximus.avdStart', '{}')) || {};
    } catch {
      o = {};
    }
    const opts = { headless: true, cold: false, wipe: false, gpu: '', no_boot_anim: false, port: null, ...o };
    // a server without a display can only start headless
    if (!data?.sdk.display) opts.headless = true;
    // wipe is a one-time choice, never remembered
    opts.wipe = false;
    return opts;
  }

  async function start(a, opts = startOpts()) {
    const k = `avd:${a.name}`;
    busy.set(k, { text: 'starting…', at: Date.now() });
    render();
    try {
      await api('POST', '/api/avd/start', { name: a.name, opts });
      toast(`Starting ${a.display_name || a.name}${opts.headless ? ' (headless)' : ''}…`, 'ok');
    } catch (e) {
      toast(e.message, 'error');
    }
    busy.delete(k);
    poll();
  }

  async function startWithOptions(a) {
    const o = startOpts();
    const display = !!data?.sdk.display;
    const gpus = ['', ...(data?.gpu_modes ?? ['auto', 'host', 'swiftshader_indirect'])];
    const body = `<p class="muted nxi-text">${esc(a.display_name || a.name)} · ${esc(a.android_name)} · on this machine${display ? '' : ' (it has no display: the emulator runs headless, and is used from the Screen tab)'}.</p>
      <div class="vm-checks wrap avd-start-checks">
        <label class="check"><input type="checkbox" name="headless" ${o.headless ? 'checked' : ''} ${display ? '' : 'disabled'} /> Headless (no window, no audio)</label>
        <label class="check"><input type="checkbox" name="cold" ${o.cold ? 'checked' : ''} /> Cold boot (ignore the quick-boot snapshot)</label>
        <label class="check"><input type="checkbox" name="wipe" /> Wipe data first (factory reset)</label>
        <label class="check"><input type="checkbox" name="no_boot_anim" ${o.no_boot_anim ? 'checked' : ''} /> No boot animation (boots faster)</label>
      </div>
      ${display ? '' : '<p class="muted nxi-text">A window needs a display (DISPLAY or WAYLAND_DISPLAY) on the server: this one has none.</p>'}
      <div class="grid-2">
        <label class="field"><span>Graphics</span><select name="gpu">${gpus.map((g) => `<option value="${esc(g)}" ${g === o.gpu ? 'selected' : ''}>${esc(g ? gpuLabel(g) : `The AVD's setting (${gpuLabel(a.gpu)})`)}</option>`).join('')}</select></label>
        <label class="field"><span>Console port (even, 5554–5682)</span><input name="port" inputmode="numeric" placeholder="first free" value="${o.port ?? ''}" /></label>
      </div>
      ${display ? '' : '<p class="muted nxi-text">Without a display, Automatic and Host graphics become software rendering (SwiftShader).</p>'}`;
    const r = await dialog({
      title: `Start ${a.display_name || a.name}`,
      body,
      ok: 'Start',
      validate: (v) => {
        if (v.port && (!/^\d+$/.test(v.port) || +v.port < 5554 || +v.port > 5682 || +v.port % 2)) return 'Port: an even number from 5554 to 5682, or empty for the first free one.';
        return null;
      },
    });
    if (!r) return;
    const opts = { headless: display ? !!r.headless : true, cold: !!r.cold, wipe: !!r.wipe, gpu: r.gpu, no_boot_anim: !!r.no_boot_anim, port: r.port ? +r.port : null };
    if (opts.wipe && !(await confirmDo('Wipe data', `Start ${a.name} with its data wiped? Apps and files on it are lost.`, 'Wipe and start'))) return;
    remember('neximus.avdStart', JSON.stringify({ ...opts, wipe: false }));
    start(a, opts);
  }

  async function stop(c) {
    const serial = c?.run?.serial;
    if (!serial) return;
    try {
      await api('POST', '/api/avd/stop', { serial });
      if (data && !data.stopping.includes(serial)) data.stopping.push(serial);
      render();
    } catch (e) {
      toast(e.message, 'error');
    }
    poll();
  }

  function hardwareForm(a = null, extra = '') {
    const hw = a ?? { ram_mb: 2048, storage_mb: 6144, sdcard_mb: 512, gpu: 'auto', keyboard: true, frame: true };
    const gpus = data?.gpu_modes ?? ['auto', 'host', 'swiftshader_indirect', 'angle_indirect', 'guest', 'off'];
    return `${extra}
      <div class="grid-3">
        <label class="field"><span>RAM (MB)</span><input name="ram_mb" inputmode="numeric" value="${hw.ram_mb}" /></label>
        <label class="field"><span>Internal storage (MB)</span><input name="storage_mb" inputmode="numeric" value="${hw.storage_mb}" /></label>
        <label class="field"><span>SD card (MB, 0 = none)</span><input name="sdcard_mb" inputmode="numeric" value="${hw.sdcard_mb}" /></label>
      </div>
      <div class="grid-2">
        <label class="field"><span>Graphics</span><select name="gpu">${gpus.map((g) => `<option value="${esc(g)}" ${g === hw.gpu ? 'selected' : ''}>${esc(gpuLabel(g))}</option>`).join('')}</select></label>
        <div class="vm-checks"><label class="check"><input type="checkbox" name="keyboard" ${hw.keyboard ? 'checked' : ''}/> Hardware keyboard</label><label class="check"><input type="checkbox" name="frame" ${hw.frame ? 'checked' : ''}/> Device frame</label></div>
      </div>`;
  }

  function hwOf(v) {
    return { ram_mb: +v.ram_mb, storage_mb: +v.storage_mb, sdcard_mb: +v.sdcard_mb, gpu: v.gpu, keyboard: !!v.keyboard, frame: !!v.frame };
  }

  function hwError(v) {
    const n = (x) => /^\d+$/.test(String(x).trim());
    if (!n(v.ram_mb) || +v.ram_mb < 256 || +v.ram_mb > 65536) return 'RAM: 256 to 65536 MB.';
    if (!n(v.storage_mb) || +v.storage_mb < 512 || +v.storage_mb > 1048576) return 'Internal storage: 512 MB to 1 TB.';
    if (!n(v.sdcard_mb) || (+v.sdcard_mb !== 0 && (+v.sdcard_mb < 10 || +v.sdcard_mb > 1048576))) return 'SD card: 0 (none) or 10 MB to 1 TB.';
    return null;
  }

  async function createAvd() {
    if (!data) return;
    if (!data.sdk.ok_for.create) return toast(`Making an AVD needs avdmanager and Java: ${data.sdk.hints.join(' ')}`, 'error');
    const imgs = data.images;
    if (!imgs.length) {
      if (await confirmDo('No system image', 'An AVD runs a system image, and none is installed. Open the system images to download one?', 'System images', false)) setView('images');
      return;
    }
    const taken = new Set(data.avds.map((a) => a.name));
    const imgOpts = imgs.map((i) => `<option value="${esc(i.pkg)}">${esc(`${i.android_name} (API ${i.api}) · ${i.tag_label} · ${i.abi}${i.recommended ? '  ★' : ''}`)}</option>`).join('');
    const extra = `<label class="field"><span>Name</span><input name="name" spellcheck="false" placeholder="e.g. Pixel_8_API_36" /></label>
      <div class="grid-2">
        <label class="field"><span>Device profile</span><select name="device_id" data-a="devsel"><option value="">Loading the profiles…</option></select></label>
        <label class="field"><span>System image</span><select name="image_pkg">${imgOpts}</select></label>
      </div>
      <p class="muted nxi-text avd-img-hint">Only installed images are listed. <button type="button" class="btn tiny" data-a="get-images">Download another image…</button></p>`;
    let devices = [];
    const r = await dialog({
      title: 'New Android Virtual Device',
      wide: true,
      ok: 'Create',
      body: hardwareForm(null, extra),
      onOpen: async (form) => {
        form.querySelector('[data-a="get-images"]').onclick = (e) => {
          e.preventDefault();
          form.closest('dialog').querySelector('[data-cancel]').click();
          setView('images');
        };
        const suggest = () => {
          const img = imgs.find((i) => i.pkg === form.image_pkg.value);
          const dev = devices.find((d) => d.id === form.device_id.value);
          if (form.name.dataset.touched) return;
          let base = `${(dev?.name || 'Device').replace(/[^A-Za-z0-9._-]+/g, '_')}_API_${String(img?.api ?? '').replace(/[^A-Za-z0-9._-]+/g, '')}`.replace(/_+/g, '_').slice(0, 60);
          let n = base;
          for (let i = 2; taken.has(n); i++) n = `${base}_${i}`;
          form.name.value = n;
        };
        form.name.oninput = () => (form.name.dataset.touched = '1');
        form.image_pkg.onchange = suggest;
        form.device_id.onchange = suggest;
        suggest();
        try {
          const d = await api('GET', '/api/avd/devices');
          devices = d.devices;
          const sel = form.querySelector('[data-a="devsel"]');
          sel.innerHTML = d.categories
            .map((c) => {
              const list = devices.filter((x) => x.category === c.id);
              return list.length ? `<optgroup label="${esc(c.label)}">${list.map((x) => `<option value="${esc(x.id)}">${esc(`${x.name}${x.screen ? `  ${x.screen}` : ''}${x.oem && x.oem !== 'Google' ? `  (${x.oem})` : ''}`)}</option>`).join('')}</optgroup>` : '';
            })
            .join('');
          const pick = devices.find((x) => /^pixel_8$|^pixel_7$/.test(x.id)) ?? devices.find((x) => x.category === 'phone');
          if (pick) sel.value = pick.id;
          suggest();
        } catch (e) {
          form.querySelector('[data-a="devsel"]').innerHTML = `<option value="">${esc(e.message)}</option>`;
        }
      },
      validate: (v) => {
        if (!NAME_RE.test(v.name)) return 'Name: letters, digits, dot, dash and underscore, at most 64.';
        if (taken.has(v.name)) return `There is an AVD named ${v.name} already.`;
        if (!v.device_id) return 'Choose a device profile.';
        return hwError(v);
      },
    });
    if (!r) return;
    toast(`Making ${r.name}…`);
    try {
      await api('POST', '/api/avd/create', { name: r.name, display_name: r.name.replace(/_/g, ' '), device_id: r.device_id, image_pkg: r.image_pkg, hw: hwOf(r) });
      toast(`${r.name} is ready.`, 'ok');
      selected = `avd:${r.name}`;
      remember('neximus.avdSelected', selected);
      tab = 'overview';
      detailOpen = true;
    } catch (e) {
      toast(e.message, 'error');
    }
    poll();
  }

  async function avdAct(x, a) {
    try {
      if (x === 'edit') {
        const r = await dialog({ title: `Hardware of ${a.name}`, ok: 'Save', wide: true, body: hardwareForm(a, `<p class="muted nxi-text">A new SD card size makes a new, empty SD card.</p>`), validate: hwError });
        if (!r) return;
        await api('POST', '/api/avd/edit', { name: a.name, hw: hwOf(r) });
        toast(`${a.name} saved.`, 'ok');
      } else if (x === 'duplicate' || x === 'rename') {
        const taken = new Set(data.avds.map((v) => v.name));
        let n = x === 'duplicate' ? `${a.name}_copy` : a.name;
        for (let i = 2; x === 'duplicate' && taken.has(n); i++) n = `${a.name}_copy${i}`;
        const v = await prompt(x === 'duplicate' ? `Duplicate ${a.name}` : `Rename ${a.name}`, 'New name', n, x === 'duplicate' ? 'The copy gets the settings and the data of this AVD (not its snapshots).' : 'Letters, digits, dot, dash and underscore.');
        if (!v || v === a.name) return;
        if (!NAME_RE.test(v)) return toast('Name: letters, digits, dot, dash and underscore, at most 64.', 'error');
        if (taken.has(v)) return toast(`There is an AVD named ${v} already.`, 'error');
        if (x === 'duplicate') toast(`Copying ${a.name}…`);
        await api('POST', `/api/avd/${x}`, { name: a.name, new: v });
        toast(x === 'duplicate' ? `${v} made from ${a.name}.` : `Renamed to ${v}.`, 'ok');
        selected = `avd:${v}`;
        remember('neximus.avdSelected', selected);
      } else if (x === 'wipe') {
        if (!(await confirmDo('Wipe data', `Wipe the data of ${a.name}? Its apps, files, settings and quick-boot snapshots are deleted; the next start is like a new device.`, 'Wipe data'))) return;
        await api('POST', '/api/avd/wipe', { name: a.name });
        toast(`${a.name} wiped.`, 'ok');
      } else if (x === 'delete') {
        if (!(await confirmDo('Delete AVD', `Delete ${a.name} and its folder (${mib(a.size_on_disk_mb)})? This cannot be undone.`, 'Delete'))) return;
        await api('POST', '/api/avd/delete', { name: a.name });
        toast(`${a.name} deleted.`, 'ok');
        selected = null;
        detailOpen = false;
      }
    } catch (e) {
      toast(e.message, 'error');
    }
    tabSig = '';
    poll();
  }

  // ---------- the SDK through the Dependencies run ----------

  async function installSdk(btn) {
    const keys = ['android-sdk', 'android-emulator'];
    let plan;
    btn.disabled = true;
    try {
      plan = await api('POST', '/api/deps/plan', { keys, options: {} });
    } catch (e) {
      btn.disabled = false;
      return toast(e.message, 'error');
    }
    btn.disabled = false;
    if (!plan.steps.length) return toast(plan.skipped.length ? 'Everything is installed already: Check again.' : 'These items have no installer on this distro.', plan.skipped.length ? '' : 'error');
    const steps = plan.steps.map((s) => `<li><b>${esc(s.label)}</b>${s.needs_sudo ? ' <span class="chip">sudo</span>' : ''}${s.added_by_requirement ? ' <span class="muted">(required)</span>' : ''}</li>`).join('');
    const ok = await dialog({
      title: 'Install the Android SDK',
      wide: true,
      ok: `Install ${plan.steps.length} step${plan.steps.length === 1 ? '' : 's'}`,
      body: `${plan.dryRun ? '<p class="avd-warn nxi-text">Dry run: nothing is downloaded or installed.</p>' : ''}<p class="muted nxi-text">The Dependencies menu installs these on the server, in this order, in one terminal shown here. Licences of the Android SDK are accepted on your behalf (sdkmanager --licenses).</p><ol class="avd-steps">${steps}</ol>${plan.needs_sudo ? '<p class="nxi-text avd-warn">Some steps need root: the sudo password is asked once.</p>' : ''}`,
    });
    if (ok === null) return;
    let sudo = 'web';
    for (let attempt = 0; attempt < 4; attempt++) {
      const res = await fetch('/api/deps/install', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ keys, options: {}, sudo }) });
      const body = await res.json().catch(() => null);
      if (res.ok) {
        followDeps(body.id);
        return;
      }
      if (res.status === 403 && body?.needsSudo) {
        if (await askLocalSudo(body.error)) continue;
        if (await confirmDo('sudo password', 'Type the sudo password in the install terminal instead?', 'Use the terminal', false)) {
          sudo = 'terminal';
          continue;
        }
        return toast('Cancelled: some steps need root.');
      }
      if (res.status === 409 && body?.run) {
        followDeps(body.run.id);
        return toast('An install runs already: shown here.');
      }
      return toast(body?.error || `${res.status} ${res.statusText}`, 'error');
    }
  }

  function followDeps(id) {
    deps?.view?.dispose();
    deps = { id, view: null, done: false, exit: null, timer: 0 };
    $('sdk').dataset.sig = '';
    renderSdk();
    const tick = async () => {
      if (!deps || deps.id !== id) return;
      try {
        const r = (await api('GET', '/api/deps/run')).run;
        const live = ['running', 'stopping'].includes(r?.terminal?.state);
        if (!live && !deps.done) {
          deps.done = true;
          deps.exit = r?.terminal?.exitCode ?? null;
          toast(deps.exit === 0 ? 'Android SDK installed: looking again.' : 'The install ended: looking again.', deps.exit === 0 ? 'ok' : 'error');
          await redetect();
          $('sdk').dataset.sig = '';
          renderSdk();
          return;
        }
      } catch {
        // tried again
      }
      deps.timer = setTimeout(tick, 1500);
    };
    deps.timer = setTimeout(tick, 1500);
  }

  async function redetect() {
    images = null;
    try {
      data = await api('GET', '/api/avd?fresh=1');
      render();
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  // ---------- system images ----------

  async function loadImages(refresh) {
    if (imagesLoading) return;
    imagesLoading = true;
    renderImages();
    try {
      images = { ...(await api('GET', `/api/avd/images/available${refresh ? '?refresh=1' : ''}`)), at: Date.now() };
    } catch (e) {
      images = { error: e.message, images: [] };
    }
    imagesLoading = false;
    renderImages();
  }

  function renderImages() {
    const box = $('images');
    if (view !== 'images') return;
    const s = data?.sdk;
    if (!box.querySelector('.avd-img-head')) {
      box.innerHTML = `<div class="avd-img-head">
          <button class="btn small" data-x="view" data-v="devices">&#8592; Devices</button>
          <b>System images</b>
          <span class="spacer"></span>
          <button class="btn small" data-x="img-refresh" title="Ask the Android repository again (sdkmanager --list)">&#8635; Refresh list</button>
        </div>
        <div class="avd-img-filters">
          <input type="search" data-a="iq" placeholder="Search Android version, API, tag…" spellcheck="false" autocomplete="off" />
          <select data-a="iapi"></select>
          <select data-a="igroup"></select>
          <select data-a="iabi"></select>
          <label class="check"><input type="checkbox" data-a="iinst" /> Installed only</label>
          <label class="check"><input type="checkbox" data-a="iobs" /> Obsolete too</label>
        </div>
        <details class="avd-licence"><summary data-a="lic-sum">Licences</summary><div data-a="lic"></div></details>
        <div class="vm-jobs avd-img-jobs" data-a="ijobs"></div>
        <div class="avd-img-list" data-a="ilist"></div>`;
      const on = (n, ev, f) => (box.querySelector(`[data-a="${n}"]`)[ev] = f);
      on('iq', 'oninput', (e) => {
        imgFilter.q = e.target.value;
        renderImageList();
      });
      on('iapi', 'onchange', (e) => {
        imgFilter.api = e.target.value;
        renderImageList();
      });
      on('igroup', 'onchange', (e) => {
        imgFilter.group = e.target.value;
        renderImageList();
      });
      on('iabi', 'onchange', (e) => {
        imgFilter.abi = e.target.value;
        renderImageList();
      });
      on('iinst', 'onchange', (e) => {
        imgFilter.installed = e.target.checked;
        renderImageList();
      });
      on('iobs', 'onchange', (e) => {
        imgFilter.obsolete = e.target.checked;
        renderImageList();
      });
    }
    const lic = box.querySelector('[data-a="lic"]');
    box.querySelector('[data-a="lic-sum"]').textContent = 'Licences: downloading an image accepts the Android SDK licence';
    const licHtml = `<p class="nxi-text">${esc(images?.note ?? data?.licence_note ?? '')}</p>${images?.licence ? `<pre class="vm-pre avd-lic-text">${esc(images.licence)}</pre>` : '<p class="muted nxi-text">The full text is shown once an SDK package that carries it is installed (sdkmanager prints it while it installs, in its log).</p>'}${images?.accepted?.length ? `<p class="muted nxi-text">Accepted already: ${esc(images.accepted.join(', '))}</p>` : ''}`;
    if (lic.dataset.html !== licHtml) {
      lic.innerHTML = licHtml;
      lic.dataset.html = licHtml;
    }
    renderImageJobs();
    if (s && !s.ok_for.images) {
      box.querySelector('[data-a="ilist"]').innerHTML = `<p class="bad vm-note">Listing and downloading images needs sdkmanager and Java. ${esc(s.hints.join(' '))}</p>`;
      return;
    }
    renderImageList();
  }

  function renderImageJobs() {
    const el = $('images').querySelector('[data-a="ijobs"]');
    if (!el) return;
    const jobs = (data?.jobs ?? []).filter((j) => j.kind.startsWith('image-') && (!j.done || (j.finished && Date.now() / 1000 - j.finished < 60)) && !seen.get(`closed|${j.id}`));
    const html = jobs.map(jobHtml).join('');
    if (el.dataset.html !== html) {
      el.innerHTML = html;
      el.dataset.html = html;
    }
    // the rows show the job state too
    for (const row of $('images').querySelectorAll('[data-pkg]')) {
      const j = jobs.find((x) => x.target === row.dataset.pkg && !x.done);
      const st = row.querySelector('.avd-img-job');
      if (st) st.textContent = j ? `${j.kind === 'image-install' ? 'Downloading' : 'Removing'}${j.percent != null ? ` ${j.percent}%` : '…'}` : '';
      for (const b of row.querySelectorAll('button')) b.disabled = !!j;
    }
  }

  function renderImageList() {
    const box = $('images');
    const el = box.querySelector('[data-a="ilist"]');
    if (!el) return;
    if (imagesLoading && !images) {
      el.innerHTML = '<p class="muted vm-note"><span class="nxi-spin"></span> Asking the Android repository for the images (sdkmanager --list)…</p>';
      return;
    }
    if (images?.error) {
      el.innerHTML = `<p class="bad vm-note">${esc(images.error)}</p>`;
      return;
    }
    const all = images?.images ?? [];
    const hostAbi = images?.host_abi ?? data?.sdk.host_abi ?? 'x86_64';
    // the filter choices from the list
    const apis = [...new Map(all.map((i) => [i.api, i.android_name])).entries()];
    const groups = [...new Set(all.map((i) => i.tag_group))];
    const abis = [...new Set(all.map((i) => i.abi))];
    const fillSel = (name, opts, val) => {
      const sel = box.querySelector(`[data-a="${name}"]`);
      const html = opts.map(([v, l]) => `<option value="${esc(v)}" ${v === val ? 'selected' : ''}>${esc(l)}</option>`).join('');
      if (sel.dataset.html !== html) {
        sel.innerHTML = html;
        sel.dataset.html = html;
      }
    };
    fillSel('iapi', [['', 'All Android versions'], ...apis.map(([a, n]) => [a, `${n} (API ${a})`])], imgFilter.api);
    fillSel('igroup', [['', 'All kinds'], ...groups.map((g) => [g, g])], imgFilter.group);
    fillSel('iabi', [['host', `${hostAbi} (fast here)`], ['', 'All ABIs'], ...abis.filter((a) => a !== hostAbi).map((a) => [a, a])], imgFilter.abi);
    const ql = imgFilter.q.trim().toLowerCase();
    const list = all.filter(
      (i) =>
        (!ql || `${i.android_name} api ${i.api} ${i.tag_label} ${i.tag_group} ${i.abi} ${i.pkg} ${i.description}`.toLowerCase().includes(ql)) &&
        (!imgFilter.api || i.api === imgFilter.api) &&
        (!imgFilter.group || i.tag_group === imgFilter.group) &&
        (imgFilter.abi === '' || (imgFilter.abi === 'host' ? i.abi === hostAbi : i.abi === imgFilter.abi)) &&
        (!imgFilter.installed || i.installed) &&
        (imgFilter.obsolete || !i.obsolete || i.installed),
    );
    // recommended (and installed) first, then the backend's order (newest API first)
    const rank = (i) => (i.recommended ? 0 : 1);
    const sorted = list.map((i, n) => [i, n]).sort((a, b) => rank(a[0]) - rank(b[0]) || a[1] - b[1]).map((x) => x[0]);
    const rec = sorted.filter((i) => i.recommended);
    const rest = sorted.filter((i) => !i.recommended);
    const row = (i) => `<div class="avd-img ${i.installed ? 'installed' : ''}" data-pkg="${esc(i.pkg)}">
        <div class="avd-img-main">
          <b>${esc(i.android_name)}</b> <span class="muted">API ${esc(i.api)}</span>
          <span class="chip">${esc(i.tag_label)}</span><span class="chip">${esc(i.abi)}</span>
          ${i.recommended ? '<span class="chip avd-rec">recommended</span>' : ''}${i.obsolete ? '<span class="chip">obsolete</span>' : ''}
          <div class="muted avd-img-sub ellipsis" title="${esc(i.pkg)}">${esc(i.pkg)}${i.revision ? ` · rev ${esc(i.revision)}` : ''}${i.size_mb ? ` · ${esc(mib(i.size_mb))}` : ''}</div>
        </div>
        <span class="muted avd-img-job"></span>
        ${i.installed ? `<span class="good avd-img-ok">&#10003; installed</span><button class="btn small" data-x="img-remove" data-pkg="${esc(i.pkg)}">Remove</button>` : `<button class="btn small primary" data-x="img-install" data-pkg="${esc(i.pkg)}">Download</button>`}
      </div>`;
    const html = `${!all.length ? '<p class="muted vm-note">No images listed.</p>' : !list.length ? '<p class="muted vm-note">No image matches the filters.</p>' : ''}
      ${rec.length ? `<div class="avd-img-group">Recommended for this machine <span class="muted">(${esc(hostAbi)}, Google APIs / Google Play)</span></div>${rec.map(row).join('')}` : ''}
      ${rest.length ? `<div class="avd-img-group">${rec.length ? 'Other images' : 'Images'} <span class="muted">${rest.length}</span></div>${rest.map(row).join('')}` : ''}`;
    if (el.dataset.html !== html) {
      el.innerHTML = html;
      el.dataset.html = html;
    }
    renderImageJobs();
  }

  async function imageAct(x, pkg) {
    const img = images?.images.find((i) => i.pkg === pkg);
    try {
      if (x === 'img-install') {
        const ok = await dialog({
          title: 'Download a system image',
          wide: true,
          ok: 'Accept and download',
          body: `<p class="nxi-text"><b>${esc(img ? `${img.android_name} (API ${img.api}) · ${img.tag_label} · ${img.abi}` : pkg)}</b></p><p class="muted nxi-text">About 1 GB or more, downloaded by sdkmanager on the server; the progress shows here and in the list.</p><p class="nxi-text">${esc(images?.note ?? data?.licence_note ?? '')}</p>${images?.licence ? `<details><summary>Licence text</summary><pre class="vm-pre avd-lic-text">${esc(images.licence)}</pre></details>` : ''}`,
        });
        if (ok === null) return;
        await api('POST', '/api/avd/images/install', { pkg });
        toast('Downloading: the progress is shown above the list.', 'ok');
      } else if (x === 'img-remove') {
        const using = (await api('GET', `/api/avd/images/using?pkg=${encodeURIComponent(pkg)}`)).avds;
        const warn = using.length ? ` ${using.length === 1 ? 'The AVD' : 'These AVDs'} ${using.join(', ')} use${using.length === 1 ? 's' : ''} it and cannot start without it.` : '';
        if (!(await confirmDo('Remove system image', `Remove ${img ? `${img.android_name} · ${img.tag_label} · ${img.abi}` : pkg}?${warn}`, 'Remove'))) return;
        await api('POST', '/api/avd/images/uninstall', { pkg });
      }
    } catch (e) {
      toast(e.message, 'error');
    }
    poll();
  }

  // ---------- events ----------

  root.addEventListener('click', async (e) => {
    const t = e.target.closest('[data-x]');
    const card = e.target.closest('.avd-card');
    // while AVDs are selected a click on a card toggles it (bulk.js), it does not open it
    if (!t && card && (e.target.closest('.bulk-check, .bulk-bar') || avdBulk.selected().length || e.ctrlKey || e.metaKey)) return;
    if (!t && card) return select(card.dataset.key);
    if (!t) return;
    const x = t.dataset.x;
    const c = current();
    if (x === 'view') return setView(t.dataset.v);
    if (x === 'refresh') return redetect();
    if (x === 'redetect') return redetect();
    if (x === 'deps') return installSdk(t);
    if (x === 'deps-stop') return api('POST', '/api/deps/stop').catch((er) => toast(er.message, 'error'));
    if (x === 'deps-close') {
      deps?.view?.dispose();
      clearTimeout(deps?.timer);
      deps = null;
      $('sdk').dataset.sig = '';
      return renderSdk();
    }
    if (x === 'new') return createAvd();
    if (x === 'back') {
      if (focusMode && !narrowMq.matches) focusMode = false;
      else detailOpen = false;
      return render();
    }
    if (x === 'expand') {
      focusMode = !focusMode;
      return applyStack();
    }
    if (x === 'job-cancel') return api('POST', `/api/avd/jobs/${encodeURIComponent(t.dataset.id)}/cancel`).then(poll, (er) => toast(er.message, 'error'));
    if (x === 'job-close') {
      seen.set(`closed|${t.dataset.id}`, true);
      await api('DELETE', `/api/avd/jobs/${encodeURIComponent(t.dataset.id)}`).catch(() => {});
      return poll();
    }
    // the buttons on a card act on that card's AVD
    const key = t.dataset.key;
    if (key) {
      const a = key.startsWith('avd:') ? avdOf(key.slice(4)) : null;
      if (x === 'start' && a) return start(a);
      if (x === 'stop') return stop(a ? { run: runningOfAvd(a) } : { run: runningOf(key.slice(4)) });
      if (x === 'go') return select(key, t.dataset.tab);
    }
    if (x === 'tab') return setTab(t.dataset.tab);
    if (x === 'start' && c?.avd) return start(c.avd);
    if (x === 'start-opts' && c?.avd) return startWithOptions(c.avd);
    if (x === 'stop') return stop(c);
    if (['edit', 'duplicate', 'rename', 'wipe', 'delete'].includes(x) && c?.avd) return avdAct(x, c.avd);
    if (x === 'copy') {
      try {
        await navigator.clipboard.writeText(t.dataset.text);
        toast('Copied.', 'ok');
      } catch {
        toast(t.dataset.text);
      }
      return;
    }
    if (x === 'shot') return shot();
    if (x === 'key') return sendInput({ key: t.dataset.key });
    if (x === 'save-shot' && screen?.blob) {
      const a = document.createElement('a');
      a.href = URL.createObjectURL(screen.blob);
      a.download = `screenshot-${screen.serial}-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, '-')}.png`;
      a.click();
      return setTimeout(() => URL.revokeObjectURL(a.href), 2000);
    }
    if (x.startsWith('log-')) return logcatAct(x, t);
    if (x === 'up-cancel') return upload?.abort();
    if (x === 'shell-open' || x === 'shell-close') return shellAct(x, serialOf(c));
    if (x.startsWith('snap-')) {
      if (x === 'snap-reload') {
        tabSig = '';
        return renderDetail();
      }
      return snapAct(x, t.dataset.name, serialOf(c));
    }
    if (x === 'img-refresh') {
      images = null;
      return loadImages(true);
    }
    if (x === 'img-install' || x === 'img-remove') return imageAct(x, t.dataset.pkg);
  });
  root.addEventListener('keydown', (e) => {
    const card = e.target.closest?.('.avd-card');
    if (card && e.target === card && (e.key === 'Enter' || e.key === ' ')) {
      e.preventDefault();
      select(card.dataset.key);
    }
  });
  $('search').addEventListener('input', (e) => {
    query = e.target.value;
    renderList();
  });
  narrowMq.addEventListener('change', applyStack);

  return {
    show() {
      if (shown) return;
      shown = true;
      tabSig = '';
      render();
      poll();
      if (view === 'images' && !images) loadImages(false);
    },
    hide() {
      shown = false;
      clearTimeout(timer);
      clearTimeout(jobTimer);
      closeTools();
      tabSig = '';
    },
    focusSearch: () => (view === 'images' ? $('images').querySelector('[data-a="iq"]')?.focus() : $('search').focus()),
  };
}
