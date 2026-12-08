// The Quality menu (the native app's src/views/quality.rs, ui/quality.xml) in the web: for one project, its
// dependencies (what is outdated, the advisories; updates run in the terminal below), a secret scanner with a git
// pre-commit hook, its GitHub Actions runs (through gh: jobs, logs, rerun, cancel, workflow_dispatch; act locally)
// and its linters and tests. Everything runs on the server (/api/quality/*): the same Rust code as the desktop's.
import { confirmAction, copyText, enc, esc, followJob, get, mountTerm, openDialog, pickFolder, plural, post, put, recall, remember, shown, toast } from './devkit.js';

const TABS = ['Dependencies', 'Secrets', 'CI', 'Lint & test'];

let root = null;
let folder = '';
let tab = recall('neximus.qualityTab') || 'Dependencies';
let term = null;
let termTimer = 0;
const state = { deps: null, depJob: null, sec: null, secJob: null, lint: null, lintJob: null, ci: null, runs: [], run: null, runSel: null };

const $ = (s) => root.querySelector(s);

export function renderQuality(container) {
  if (root !== container) {
    root = container;
    build();
  }
  loadProjects();
}

function build() {
  root.classList.add('qa-page');
  root.innerHTML = `
    <div class="nx-bar"><span class="muted">Project</span><select id="qa-project" class="ac-grow"></select><button class="btn small" type="button" id="qa-pick" title="Choose a folder of the server">Folder...</button><button class="btn small" type="button" id="qa-termbtn" title="Show the terminal">Terminal</button></div>
    <div class="nx-tabs" id="qa-tabs">${TABS.map((t) => `<button type="button" data-t="${t}">${t}</button>`).join('')}</div>
    <div class="qa-body" id="qa-body">${TABS.map((t) => `<div class="qa-pane" data-pane="${t}" hidden></div>`).join('')}</div>
    <div class="qa-console" id="qa-console" hidden>
      <div class="nx-row qa-termhead"><b id="qa-termtitle">Terminal</b><span class="muted" id="qa-termstate"></span><span class="spacer"></span><button class="btn tiny danger" type="button" id="qa-termstop">Stop</button><button class="btn tiny" type="button" id="qa-termhide">Hide</button></div>
      <div class="qa-term" id="qa-term"></div>
    </div>`;
  $('#qa-project').addEventListener('change', (e) => (e.target.value === '\u0000pick' ? choose() : setFolder(e.target.value)));
  $('#qa-pick').addEventListener('click', choose);
  $('#qa-tabs').addEventListener('click', (e) => {
    const t = e.target.closest('[data-t]')?.dataset.t;
    if (t) showTab(t);
  });
  $('#qa-termbtn').addEventListener('click', () => showTerm());
  $('#qa-termhide').addEventListener('click', () => ($('#qa-console').hidden = true));
  $('#qa-termstop').addEventListener('click', () => post('/api/dev/term/quality/stop'));
  showTab(tab);
}

async function loadProjects() {
  let r;
  try {
    r = await get('/api/quality/projects');
  } catch (err) {
    return toast(err.message, 'error');
  }
  const first = !folder;
  if (!folder) folder = r.current || r.projects[0]?.folder || '';
  const list = r.projects.some((p) => p.folder === folder) || !folder ? r.projects : [...r.projects, { folder, label: folder }];
  $('#qa-project').innerHTML = `${list.map((p) => `<option value="${esc(p.folder)}"${p.folder === folder ? ' selected' : ''}>${esc(p.label)}</option>`).join('')}<option value="\u0000pick">Choose a folder...</option>`;
  if (first) showTab(tab);
}

async function choose() {
  const f = await pickFolder(folder);
  if (f) setFolder(f);
  else $('#qa-project').value = folder;
}

async function setFolder(f) {
  try {
    await post('/api/quality/folder', { folder: f });
  } catch (err) {
    return toast(err.message, 'error');
  }
  for (const j of [state.depJob, state.secJob, state.lintJob]) j?.stop();
  folder = f;
  Object.assign(state, { deps: null, sec: null, lint: null, ci: null, runs: [], run: null, runSel: null });
  for (const p of $('#qa-body').children) p.innerHTML = '';
  loadProjects();
  showTab(tab);
}

function showTab(t) {
  tab = TABS.includes(t) ? t : 'Dependencies';
  remember('neximus.qualityTab', tab);
  for (const b of $('#qa-tabs').querySelectorAll('[data-t]')) b.classList.toggle('active', b.dataset.t === tab);
  for (const p of $('#qa-body').children) p.hidden = p.dataset.pane !== tab;
  const pane = $(`.qa-pane[data-pane="${tab}"]`);
  if (!folder) {
    pane.innerHTML = '<p class="nx-empty"><b>Choose a project</b>An agent\'s folder, or any folder of the server (Folder...).</p>';
    return;
  }
  if (!pane.childElementCount) ({ Dependencies: buildDeps, Secrets: buildSecrets, CI: buildCi, 'Lint & test': buildLint })[tab](pane);
}

// ---------- the terminal (updates, act, gh auth login) ----------

async function showTerm() {
  $('#qa-console').hidden = false;
  term ??= await mountTerm($('#qa-term'), 'quality');
  term.fit();
  pollTerm();
}

async function pollTerm() {
  clearTimeout(termTimer);
  if ($('#qa-console').hidden || !shown(root)) return;
  try {
    const t = await get('/api/dev/term/quality');
    $('#qa-termtitle').textContent = t?.title || 'Terminal';
    $('#qa-termstate').textContent = !t ? 'updates, act and gh auth login run here' : t.live ? 'running...' : `ended, exit ${t.exitCode ?? '?'}`;
    $('#qa-termstop').hidden = !t?.live;
  } catch {
    // shown again next time
  }
  termTimer = setTimeout(pollTerm, 1500);
}

async function inTerm(url, body) {
  try {
    await post(url, { folder, ...body });
    await showTerm();
    term?.focus();
  } catch (err) {
    toast(err.message, 'error');
  }
}

// ---------- dependencies ----------

const SEV = { critical: 'light-dark(#be123c, #ff5470)', high: 'light-dark(#c2410c, #fb923c)', moderate: 'light-dark(#a16207, #fbbf24)', low: 'light-dark(#1d4ed8, #6ea2ff)', unknown: 'var(--muted)' };

function buildDeps(pane) {
  pane.innerHTML = `
    <div class="nx-bar"><button class="btn small primary" type="button" data-check>↻ Check</button><button class="btn small danger" type="button" data-stop hidden>Stop</button><button class="btn small" type="button" data-all>Update all compatible</button><button class="btn small" type="button" data-fix hidden>Audit fix</button>
      <select data-show><option value="0">Outdated and vulnerable</option><option value="1">Vulnerable only</option><option value="2">Major updates</option><option value="3">Compatible updates</option><option value="4">Direct dependencies</option></select><input data-q placeholder="Filter packages" spellcheck="false" style="width:170px" /></div>
    <p class="muted qa-pad" data-status>Press Check: Neximus asks the package managers of the project (Cargo, npm / pnpm / yarn, pip, Composer, Go).</p>
    <div data-notes></div>
    <div class="qa-split"><div class="qa-table" data-list></div><div class="qa-detail" data-detail><p class="muted qa-pad">Select a package to see its advisories.</p></div></div>`;
  const q = (s) => pane.querySelector(s);
  let sel = null;
  const draw = () => {
    const r = state.deps;
    if (!r) return;
    const show = q('[data-show]').value;
    const f = q('[data-q]').value.toLowerCase();
    const list = r.pkgs.filter((p) => (!f || p.name.toLowerCase().includes(f)) && (show === '0' ? p.outdated || p.advisories.length : show === '1' ? p.advisories.length : show === '2' ? p.kind === 'major' : show === '3' ? p.compatible : p.direct));
    q('[data-fix]').hidden = !r.fix;
    q('[data-notes]').innerHTML = r.notes.map((n) => `<p class="qa-note ${n.error ? 'bad' : 'muted'}">${esc(n.eco)}: ${esc(n.text)}${n.hint ? ` <code>${esc(n.hint)}</code>` : ''}</p>`).join('');
    q('[data-list]').innerHTML = list.length
      ? `<table class="nx-table"><thead><tr><th>Package</th><th>Manager</th><th>Current</th><th>Wanted</th><th>Latest</th><th>Update</th><th>Advisories</th><th></th></tr></thead><tbody>${list
          .map(
            (p) =>
              `<tr data-i="${p.index}" class="${sel === p.index ? 'sel' : ''}"><td><b>${esc(p.name)}</b>${p.direct ? '' : ' <small class="muted">indirect</small>'}${p.dev ? ' <small class="muted">dev</small>' : ''}</td><td class="muted">${esc(p.eco)}</td><td><code>${esc(p.current)}</code></td><td><code>${esc(p.wanted)}</code></td><td><code>${esc(p.latest)}</code></td><td>${p.kind !== 'none' ? `<span class="pill qa-kind ${p.kind}">${esc(p.kind)}</span>` : ''}</td><td>${p.worst ? `<span class="pill" style="--c:${SEV[p.worst.toLowerCase()] ?? 'var(--muted)'}">${esc(p.worst)} · ${p.advisories.length}</span>` : ''}</td><td class="ac-ract">${p.compatible ? '<button class="btn tiny" type="button" data-up="0">Update</button>' : ''}${p.kind === 'major' ? '<button class="btn tiny" type="button" data-up="1">To latest</button>' : ''}</td></tr>`,
          )
          .join('')}</tbody></table>`
      : '<p class="muted qa-pad">Nothing to show with this filter.</p>';
  };
  const detail = () => {
    const p = state.deps?.pkgs[sel];
    q('[data-detail]').innerHTML = p
      ? `<div class="qa-pad"><b>${esc(p.name)}</b> <span class="muted">${esc(p.eco)} · ${esc(p.current)} → ${esc(p.latest || p.wanted)}</span></div>${p.advisories.length ? p.advisories.map((a) => `<div class="nx-card"><span class="pill" style="--c:${SEV[a.severity.toLowerCase()] ?? 'var(--muted)'}">${esc(a.severity)}</span> <b>${esc(a.id)}</b> ${esc(a.title)}${a.fixed ? `<div class="muted">Fixed in ${esc(a.fixed)}</div>` : ''}${a.url ? `<div><a href="${esc(a.url)}" target="_blank" rel="noopener noreferrer">${esc(a.url)}</a></div>` : ''}</div>`).join('') : '<p class="muted qa-pad">No advisory.</p>'}`
      : '<p class="muted qa-pad">Select a package to see its advisories.</p>';
  };
  q('[data-check]').addEventListener('click', async () => {
    if (state.depJob) return;
    try {
      const r = await post('/api/quality/deps', { folder });
      if (r.none) {
        q('[data-status]').textContent = r.none;
        return;
      }
      q('[data-status]').textContent = `Checking ${r.ecos.join(', ')}...`;
      q('[data-stop]').hidden = false;
      q('[data-check]').disabled = true;
      state.depJob = followJob(r.job, { onProgress: (p) => (q('[data-status]').textContent = `Checking ${p.checking}...`) });
      const end = await state.depJob.done;
      if (end.error) q('[data-status]').textContent = end.error;
      else {
        state.deps = end.result;
        const out = end.result.pkgs.filter((p) => p.outdated).length;
        const vul = end.result.pkgs.filter((p) => p.advisories.length).length;
        q('[data-status]').textContent = `${end.result.ecos.join(', ')}: ${plural(end.result.pkgs.length, 'package')} listed · ${out} outdated · ${vul} with advisories`;
        draw();
      }
    } catch (err) {
      q('[data-status]').textContent = err.message;
    }
    state.depJob = null;
    q('[data-stop]').hidden = true;
    q('[data-check]').disabled = false;
  });
  q('[data-stop]').addEventListener('click', () => state.depJob?.stop());
  q('[data-show]').addEventListener('change', draw);
  q('[data-q]').addEventListener('input', draw);
  q('[data-list]').addEventListener('click', async (e) => {
    const tr = e.target.closest('[data-i]');
    if (!tr) return;
    sel = Number(tr.dataset.i);
    const up = e.target.closest('[data-up]');
    if (up) {
      const latest = up.dataset.up === '1';
      const p = state.deps.pkgs[sel];
      const { command } = await post('/api/quality/deps/update', { folder, index: sel, latest, dry: true });
      if (latest && !(await confirmAction({ title: 'Major update', html: `<p>${esc(p.name)} ${esc(p.current)} → ${esc(p.latest)} is a major update: it may break the build, and the manifest is changed.</p><pre class="nx-pre">${esc(command)}</pre>`, label: 'Update', kind: 'primary' }))) return;
      return inTerm('/api/quality/deps/update', { index: sel, latest });
    }
    draw();
    detail();
  });
  q('[data-all]').addEventListener('click', async () => {
    let cmd;
    try {
      cmd = (await post('/api/quality/deps/update', { folder, all: true, dry: true })).command;
    } catch (err) {
      return toast(err.message, 'error');
    }
    if (await confirmAction({ title: 'Update all compatible', html: `<p>Every update the manifests allow (no major version), in the terminal:</p><pre class="nx-pre">${esc(cmd)}</pre>`, label: 'Update', kind: 'primary' })) inTerm('/api/quality/deps/update', { all: true });
  });
  q('[data-fix]').addEventListener('click', async () => {
    const cmd = (await post('/api/quality/deps/update', { folder, fix: true, dry: true })).command;
    if (await confirmAction({ title: 'Audit fix', html: `<p>Apply the fixes of the advisories (compatible versions only):</p><pre class="nx-pre">${esc(cmd)}</pre>`, label: 'Run', kind: 'primary' })) inTerm('/api/quality/deps/update', { fix: true });
  });
  if (state.deps) draw();
}

// ---------- secrets ----------

function buildSecrets(pane) {
  pane.innerHTML = `
    <div class="nx-bar"><button class="btn small primary" type="button" data-scan>Scan</button><button class="btn small danger" type="button" data-stop hidden>Stop</button><label class="check dt-check"><input type="checkbox" data-history /> Whole git history</label><label class="check dt-check"><input type="checkbox" data-ext /> Also gitleaks / trufflehog</label><input data-q placeholder="Filter" spellcheck="false" style="width:160px" /></div>
    <div class="nx-card qa-hook"><b>Pre-commit hook</b> <span class="muted" data-hookstate>...</span> <button class="btn tiny" type="button" data-hook="install">Install</button> <button class="btn tiny danger" type="button" data-hook="remove" hidden>Remove</button> <button class="btn tiny" type="button" data-allow>Allowlist</button></div>
    <p class="muted qa-pad" data-status>Press Scan to look for secrets in the project.</p>
    <div class="qa-table" data-list></div>`;
  const q = (s) => pane.querySelector(s);
  const hook = async () => {
    try {
      const h = await get(`/api/quality/hook?folder=${enc(folder)}`);
      q('[data-hookstate]').textContent = h.text;
      q('[data-hook=install]').textContent = h.ours ? 'Reinstall' : 'Install';
      q('[data-hook=install]').disabled = !h.install;
      q('[data-hook=remove]').hidden = !h.remove;
      q('[data-hook=install]').dataset.foreign = h.foreign ? '1' : '';
    } catch (err) {
      q('[data-hookstate]').textContent = err.message;
    }
  };
  const draw = () => {
    const r = state.sec;
    if (!r) return;
    const f = q('[data-q]').value.toLowerCase();
    const list = r.findings.filter((x) => !f || `${x.file} ${x.title} ${x.rule}`.toLowerCase().includes(f));
    q('[data-list]').innerHTML = list.length
      ? `<table class="nx-table"><thead><tr><th>File</th><th>Line</th><th>What</th><th>Value</th><th>Found by</th><th></th></tr></thead><tbody>${list
          .map((x) => `<tr><td><code>${esc(x.file)}</code>${x.commit ? ` <small class="muted">@${esc(x.commit.slice(0, 8))}</small>` : ''}</td><td>${x.line}</td><td>${esc(x.title)}${x.verified ? ' <span class="pill" style="--c:var(--bad)">verified</span>' : ''}</td><td><code>${esc(x.masked)}</code></td><td class="muted">${esc(x.source)}</td><td><button class="btn tiny" type="button" data-ignore="${x.index}" title="Not a secret: add it to .neximus-secrets-ignore">Not a secret</button></td></tr>`)
          .join('')}</tbody></table>`
      : '<p class="muted qa-pad">No secrets found.</p>';
  };
  q('[data-scan]').addEventListener('click', async () => {
    if (state.secJob) return;
    try {
      const r = await post('/api/quality/secrets', { folder, history: q('[data-history]').checked, ext: q('[data-ext]').checked });
      q('[data-stop]').hidden = false;
      q('[data-scan]').disabled = true;
      q('[data-status]').textContent = 'Scanning...';
      state.secJob = followJob(r.job, { onProgress: (p) => (q('[data-status]').textContent = p.text) });
      const end = await state.secJob.done;
      if (end.error) q('[data-status]').textContent = end.error;
      else {
        state.sec = end.result;
        const n = end.result.findings.length;
        let text = n ? `${plural(n, 'possible secret')} found: rotate what is real, ignore what is not.` : 'No secrets found.';
        if (end.result.stopped) text = `Stopped. ${text}`;
        if (end.result.ignored) text += `  ·  ${end.result.ignored} allowlist entr${end.result.ignored === 1 ? 'y' : 'ies'}`;
        for (const note of end.result.notes) text += `  ·  ${note}`;
        q('[data-status]').textContent = text;
        draw();
      }
    } catch (err) {
      q('[data-status]').textContent = err.message;
    }
    state.secJob = null;
    q('[data-stop]').hidden = true;
    q('[data-scan]').disabled = false;
  });
  q('[data-stop]').addEventListener('click', () => state.secJob?.stop());
  q('[data-q]').addEventListener('input', draw);
  q('[data-list]').addEventListener('click', async (e) => {
    const i = e.target.closest('[data-ignore]')?.dataset.ignore;
    if (i == null) return;
    try {
      await post('/api/quality/secrets/ignore', { folder, index: Number(i) });
      state.sec.findings = state.sec.findings.filter((x) => x.index !== Number(i));
      draw();
      toast('Added to .neximus-secrets-ignore');
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  pane.querySelector('.qa-hook').addEventListener('click', async (e) => {
    const h = e.target.closest('[data-hook]')?.dataset.hook;
    if (h === 'install' && e.target.dataset.foreign && !(await confirmAction({ title: 'A pre-commit hook is already there', html: '<p>It belongs to another tool (husky, pre-commit, a script...). Keep it and run it after the secret scan?</p>', label: 'Install', kind: 'primary' }))) return;
    if (h === 'remove' && !(await confirmAction({ title: 'Remove the pre-commit hook', html: '<p>Commits are no longer scanned for secrets (a hook that was there before is put back).</p>', label: 'Remove' }))) return;
    if (h) {
      try {
        await post('/api/quality/hook', { folder, action: h });
        toast(h === 'install' ? 'Pre-commit hook installed' : 'Pre-commit hook removed');
      } catch (err) {
        toast(err.message, 'error');
      }
      return hook();
    }
    if (e.target.closest('[data-allow]')) {
      const a = await get(`/api/quality/allowlist?folder=${enc(folder)}`);
      await openDialog({
        title: a.file,
        width: 'mid',
        html: '<p class="muted">What is not a secret: fingerprints, paths (globs) and rules, one per line, shared with the team.</p><textarea name="t" rows="14" class="ac-textarea" spellcheck="false"></textarea>',
        buttons: [{ label: 'Save', value: 'ok', kind: 'primary' }],
        setup: (d) => (d.querySelector('textarea').value = a.text),
        submit: (_v, d) => put(`/api/quality/allowlist?folder=${enc(folder)}`, { text: d.querySelector('textarea').value }),
      });
    }
  });
  hook();
  if (state.sec) draw();
}

// ---------- CI ----------

const RUN_STATE = { success: ['✓', 'good'], failure: ['✗', 'bad'], timed_out: ['✗', 'bad'], startup_failure: ['✗', 'bad'], cancelled: ['⊘', 'muted'], skipped: ['–', 'muted'], neutral: ['–', 'muted'], in_progress: ['◌', 'warn'], queued: ['…', 'muted'], waiting: ['…', 'muted'], pending: ['…', 'muted'] };
const icon = (s) => {
  const [i, c] = RUN_STATE[s] ?? ['•', 'muted'];
  return `<span class="${c}">${i}</span>`;
};

function buildCi(pane) {
  pane.innerHTML = `
    <div data-notes></div>
    <div class="nx-bar"><select data-wf style="width:220px"><option value="">All workflows</option></select><input data-branch placeholder="Branch (all)" spellcheck="false" style="width:130px" /><button class="btn small" type="button" data-refresh title="Refresh">↻</button><button class="btn small" type="button" data-dispatch>▶ Run workflow...</button><button class="btn small" type="button" data-act>Run locally (act)...</button><span class="muted" data-status></span></div>
    <div class="qa-ci"><div class="qa-runs" data-runs></div>
      <div class="qa-run"><div class="nx-row qa-pad"><b data-title>No run selected</b><span class="muted" data-meta></span></div>
        <div class="nx-row qa-pad" data-actions hidden><button class="btn tiny" type="button" data-ra="rerun">↻ Rerun</button><button class="btn tiny" type="button" data-ra="rerun-failed">Rerun failed jobs</button><button class="btn tiny danger" type="button" data-ra="cancel">Cancel</button><button class="btn tiny" type="button" data-full>Full log</button><a class="btn tiny" data-web target="_blank" rel="noopener noreferrer">GitHub</a></div>
        <div class="qa-jobs" data-jobs></div><pre class="nx-pre qa-log" data-log>The log of the run (the failed steps first)</pre></div></div>`;
  const q = (s) => pane.querySelector(s);
  let followTimer = 0;
  const refresh = async () => {
    q('[data-status]').textContent = 'Loading...';
    try {
      state.ci = await get(`/api/quality/ci?folder=${enc(folder)}`);
    } catch (err) {
      q('[data-status]').textContent = err.message;
      return;
    }
    const c = state.ci;
    q('[data-notes]').innerHTML =
      c.gh === 'missing'
        ? '<p class="qa-note bad">The GitHub CLI (gh) is not installed on the server: the runs of GitHub Actions are read with it.</p>'
        : c.gh === 'loggedOut'
          ? `<p class="qa-note bad">gh is not logged in to GitHub (${esc(c.who)}). <button class="btn tiny primary" type="button" data-login>gh auth login</button> (in the terminal below)</p>`
          : c.error
            ? `<p class="qa-note bad">${esc(c.error)}</p>`
            : `<p class="qa-note muted">${esc(c.who)}</p>`;
    const keep = q('[data-wf]').value;
    q('[data-wf]').innerHTML = `<option value="">All workflows</option>${c.workflows.map((w) => `<option value="${w.id}"${String(w.id) === keep ? ' selected' : ''}>${esc(w.name)}${w.state === 'active' ? '' : ` (${esc(w.state.replace(/_/g, ' '))})`}</option>`).join('')}`;
    for (const n of ['[data-wf]', '[data-branch]', '[data-dispatch]']) q(n).disabled = c.gh !== 'ready';
    q('[data-status]').textContent = '';
    if (c.gh === 'ready' && !c.error) loadRuns();
  };
  const loadRuns = async () => {
    try {
      state.runs = await get(`/api/quality/ci/runs?folder=${enc(folder)}&workflow=${enc(q('[data-wf]').value)}&branch=${enc(q('[data-branch]').value)}`);
    } catch (err) {
      q('[data-status]').textContent = err.message;
      return;
    }
    q('[data-runs]').innerHTML = state.runs.length
      ? state.runs.map((r) => `<button type="button" class="nx-item qa-runitem${r.id === state.runSel ? ' active' : ''}" data-run="${r.id}">${icon(r.state)}<span><b>${esc(r.title)}</b><br /><small class="muted">${esc(r.workflow)} #${r.number} · ${esc(r.branch)} · ${esc(r.event)}${r.duration ? ` · ${esc(r.duration)}` : ''}</small></span></button>`).join('')
      : '<p class="muted qa-pad">No runs.</p>';
    if (!state.runSel && state.runs[0]) selectRun(state.runs[0].id);
  };
  const selectRun = async (id, withLog = true) => {
    state.runSel = id;
    clearTimeout(followTimer);
    for (const b of q('[data-runs]').querySelectorAll('[data-run]')) b.classList.toggle('active', Number(b.dataset.run) === id);
    let v;
    try {
      v = await get(`/api/quality/ci/run?folder=${enc(folder)}&id=${id}`);
    } catch (err) {
      q('[data-log]').textContent = `gh: ${err.message}`;
      return;
    }
    if (state.runSel !== id) return;
    const r = v.run;
    q('[data-title]').innerHTML = `${icon(r.state)} ${esc(r.title)}`;
    q('[data-meta]').textContent = `${r.workflow} #${r.number} · ${r.branch} · ${r.state}${r.duration ? ` · ${r.duration}` : ''}`;
    q('[data-actions]').hidden = false;
    q('[data-ra=cancel]').hidden = !r.active;
    q('[data-web]').href = r.url;
    q('[data-jobs]').innerHTML = v.jobs.map((j) => `<div class="qa-job">${icon(j.state)} <b>${esc(j.name)}</b> <small class="muted">${esc(j.duration ?? '')}</small>${j.steps.map((s) => `<div class="qa-step ${s.state === 'failure' ? 'bad' : ''}">${icon(s.state)} ${s.number}. ${esc(s.name)}</div>`).join('')}</div>`).join('');
    if (r.active) {
      q('[data-log]').textContent = 'The run is in progress: its log comes when it ends (the view follows it every few seconds).';
      followTimer = setTimeout(() => shown(pane) && state.runSel === id && selectRun(id), 5000);
    } else if (withLog) loadLog(id, false);
  };
  const loadLog = async (id, full) => {
    q('[data-log]').textContent = 'Loading the log...';
    try {
      const t = (await get(`/api/quality/ci/log?folder=${enc(folder)}&id=${id}&full=${full ? 1 : 0}`)).text;
      if (state.runSel === id) q('[data-log]').textContent = t.trim() ? t : '(empty log)';
    } catch (err) {
      q('[data-log]').textContent = `gh: ${err.message}`;
    }
  };
  q('[data-refresh]').addEventListener('click', refresh);
  q('[data-wf]').addEventListener('change', loadRuns);
  q('[data-branch]').addEventListener('keydown', (e) => e.key === 'Enter' && loadRuns());
  q('[data-runs]').addEventListener('click', (e) => {
    const id = e.target.closest('[data-run]')?.dataset.run;
    if (id) selectRun(Number(id));
  });
  q('[data-full]').addEventListener('click', () => state.runSel && loadLog(state.runSel, true));
  pane.addEventListener('click', async (e) => {
    if (e.target.closest('[data-login]')) return inTerm('/api/quality/ci/login', {});
    const ra = e.target.closest('[data-ra]')?.dataset.ra;
    if (!ra || !state.runSel) return;
    if (ra === 'cancel' && !(await confirmAction({ title: 'Cancel the run', html: '<p>Stop this workflow run on GitHub?</p>', label: 'Cancel the run' }))) return;
    try {
      await post('/api/quality/ci/action', { folder, id: state.runSel, what: ra });
      toast(ra === 'cancel' ? 'Run cancelled' : 'Rerunning');
      setTimeout(loadRuns, 2000);
      setTimeout(() => selectRun(state.runSel, false), 2500);
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  q('[data-dispatch]').addEventListener('click', async () => {
    let d;
    try {
      d = await get(`/api/quality/ci/dispatch?folder=${enc(folder)}`);
    } catch (err) {
      return toast(err.message, 'error');
    }
    if (!d.workflows.length) return toast('No workflow of this repository has a workflow_dispatch trigger (in the files of the folder).', 'warn');
    const ok = await openDialog({
      title: 'Run workflow',
      width: 'mid',
      html: `<label class="field"><span>Workflow</span><select name="wf">${d.workflows.map((w, i) => `<option value="${i}"${String(w.id) === q('[data-wf]').value ? ' selected' : ''}>${esc(w.name)}</option>`).join('')}</select></label><label class="field"><span>Branch or tag</span><input name="ref" value="${esc(d.branch)}" /></label><div data-inputs></div>`,
      buttons: [{ label: '▶ Run', value: 'ok', kind: 'primary' }],
      setup: (dl) => {
        const fill = () => {
          const w = d.workflows[Number(dl.querySelector('[name=wf]').value)];
          dl.querySelector('[data-inputs]').innerHTML = w.inputs
            .map((inp, i) => `<label class="field"><span>${esc(inp.name)}${inp.required ? ' *' : ''}${inp.description ? ` <small class="muted">${esc(inp.description)}</small>` : ''}</span>${inp.kind === 'choice' && inp.options.length ? `<select data-in="${i}">${inp.options.map((o) => `<option${o === inp.default ? ' selected' : ''}>${esc(o)}</option>`).join('')}</select>` : inp.kind === 'boolean' ? `<input type="checkbox" data-in="${i}"${inp.default === 'true' ? ' checked' : ''} />` : `<input data-in="${i}" value="${esc(inp.default)}" />`}</label>`)
            .join('');
        };
        dl.querySelector('[name=wf]').addEventListener('change', fill);
        fill();
      },
      submit: async (_v, dl) => {
        const w = d.workflows[Number(dl.querySelector('[name=wf]').value)];
        const values = {};
        for (const [i, inp] of w.inputs.entries()) {
          const f = dl.querySelector(`[data-in="${i}"]`);
          const v = f.type === 'checkbox' ? String(f.checked) : f.value;
          if (inp.required && !v.trim()) throw new Error(`${inp.name} is required.`);
          if (v || inp.required) values[inp.name] = v;
        }
        await post('/api/quality/ci/dispatch', { folder, workflow: String(w.id), ref: dl.querySelector('[name=ref]').value, values });
        return w.name;
      },
    });
    if (ok) {
      toast(`${ok} started`);
      setTimeout(loadRuns, 3000);
    }
  });
  q('[data-act]').addEventListener('click', async () => {
    const a = await get(`/api/quality/ci/act?folder=${enc(folder)}`);
    if (!a.installed) return toast('act is not installed on the server: it runs GitHub Actions workflows in Docker containers.', 'warn');
    if (!a.files.length) return toast('This folder has no .github/workflows/*.yml.', 'warn');
    const r = await openDialog({
      title: 'Run a workflow locally (act)',
      html: `<p class="muted">act runs the jobs in Docker containers on the server; the first run downloads a runner image.</p><label class="field"><span>Workflow</span><select name="file">${a.files.map((f) => `<option>${esc(f)}</option>`).join('')}</select></label><label class="field"><span>Event</span><select name="event"><option>push</option><option>pull_request</option><option>workflow_dispatch</option><option>schedule</option></select></label><label class="field"><span>Job (empty: all the jobs of the event)</span><input name="job" placeholder="build" /></label>`,
      buttons: [{ label: '▶ Run', value: 'ok', kind: 'primary' }],
      submit: (_v, d) => ({ file: d.querySelector('[name=file]').value, event: d.querySelector('[name=event]').value, job: d.querySelector('[name=job]').value }),
    });
    if (r) inTerm('/api/quality/ci/act', r);
  });
  refresh();
}

// ---------- lint & test ----------

function buildLint(pane) {
  pane.innerHTML = `
    <div class="nx-bar"><button class="btn small primary" type="button" data-run>▶ Run</button><button class="btn small danger" type="button" data-stop hidden>Stop</button><span class="qa-tools" data-tools></span></div>
    <div data-notes></div>
    <p class="muted qa-pad" data-status></p>
    <div class="nx-row qa-pad" data-chips></div>
    <div class="nx-tabs qa-ltabs"><button type="button" class="active" data-lt="problems">Problems</button><button type="button" data-lt="output">Output</button></div>
    <div data-lp="problems" class="qa-lpane"><div class="nx-bar"><select data-filter><option value="ew">Errors and warnings</option><option value="e">Errors</option><option value="w">Warnings</option><option value="all">Everything</option></select><input data-q placeholder="Filter files or messages" spellcheck="false" style="width:200px" /><span class="muted" data-summary></span></div><div class="qa-table" data-list></div></div>
    <div data-lp="output" class="qa-lpane" hidden><div class="nx-bar"><select data-raw></select><code class="muted" data-cmd></code><button class="btn tiny" type="button" data-copy>Copy</button></div><pre class="nx-pre qa-log" data-rawtext></pre></div>`;
  const q = (s) => pane.querySelector(s);
  let plans = [];
  let off = [];
  const load = async () => {
    try {
      const r = await get(`/api/quality/lint?folder=${enc(folder)}`);
      plans = r.plans;
      off = r.off;
      if (r.saved && !state.lint) state.lint = r.saved;
    } catch (err) {
      q('[data-status]').textContent = err.message;
      return;
    }
    q('[data-tools]').innerHTML = plans.map((p) => `<label class="check dt-check" title="${esc(p.missing ? p.missing.hint : p.command)}"><input type="checkbox" data-tool="${esc(p.key)}"${p.missing ? ' disabled' : off.includes(p.key) ? '' : ' checked'} /> ${esc(p.label)}${p.missing ? ' <small class="muted">(not installed)</small>' : ''}</label>`).join('') || '<span class="muted">No linter or test runner found for this folder.</span>';
    q('[data-notes]').innerHTML = plans.filter((p) => p.missing).map((p) => `<p class="qa-note muted">${esc(p.label)} is not installed: <code>${esc(p.missing.hint)}</code></p>`).join('');
    draw();
  };
  const draw = () => {
    const r = state.lint;
    if (!r) {
      q('[data-status]').textContent = 'Check the tools to run and press Run. Rust: clippy, cargo test · JS/TS: eslint, tsc, npm test · Python: ruff, mypy, pytest · Go: go vet, golangci-lint, go test · PHP: phpstan, phpunit.';
      return;
    }
    const failed = r.runs.filter((x) => x.status === 'failed' || x.status === 'error').length;
    if (!state.lintJob) q('[data-status]').textContent = `Last run ${new Date(r.at).toLocaleString()}  ·  ${plural(r.runs.length, 'tool')}${failed ? `, ${failed} failed` : ', all passed'}`;
    q('[data-chips]').innerHTML = r.runs.map((x) => `<span class="pill qa-chip ${x.status}" title="${esc(x.command)}">${esc(x.label)}: ${esc(x.summary || x.status)}</span>`).join('');
    const filt = q('[data-filter]').value;
    const f = q('[data-q]').value.toLowerCase();
    const issues = r.runs.flatMap((x) => x.issues).filter((i) => (filt === 'all' || (filt === 'e' ? i.severity === 'Error' : filt === 'w' ? i.severity === 'Warning' : i.severity !== 'Info')) && (!f || `${i.file} ${i.message} ${i.code}`.toLowerCase().includes(f)));
    q('[data-summary]').textContent = `${issues.length} shown`;
    q('[data-list]').innerHTML = issues.length
      ? `<table class="nx-table"><tbody>${issues
          .slice(0, 2000)
          .map((i) => `<tr><td class="${i.severity === 'Error' ? 'bad' : i.severity === 'Warning' ? 'warn' : 'muted'}">${esc(i.severity.toLowerCase())}</td><td><code>${esc(i.file)}${i.line ? `:${i.line}` : ''}${i.col ? `:${i.col}` : ''}</code></td><td>${esc(i.message)}${i.code ? ` <span class="muted">${esc(i.code)}</span>` : ''}</td><td class="muted">${esc(i.tool)}</td></tr>`)
          .join('')}</tbody></table>`
      : '<p class="muted qa-pad">Nothing to list.</p>';
    const raw = q('[data-raw]');
    const keep = raw.value;
    raw.innerHTML = r.runs.map((x, i) => `<option value="${i}"${String(i) === keep ? ' selected' : ''}>${esc(x.label)}</option>`).join('');
    showRaw();
  };
  const showRaw = () => {
    const x = state.lint?.runs[Number(q('[data-raw]').value) || 0];
    q('[data-cmd]').textContent = x?.command ?? '';
    q('[data-rawtext]').textContent = x?.raw ?? '';
  };
  q('[data-run]').addEventListener('click', async () => {
    if (state.lintJob) return;
    const offNow = plans.filter((p) => !p.missing && !q(`[data-tool="${p.key}"]`)?.checked).map((p) => p.key);
    try {
      const r = await post('/api/quality/lint', { folder, off: offNow });
      q('[data-stop]').hidden = false;
      q('[data-run]').disabled = true;
      state.lintJob = followJob(r.job, {
        every: 700,
        onProgress: (p) => {
          q('[data-status]').textContent = `Running ${p.current}...`;
          if (p.runs.length) {
            state.lint = { folder, at: Date.now(), runs: p.runs };
            draw();
            q('[data-status]').textContent = `Running ${p.current}...`;
          }
        },
      });
      const end = await state.lintJob.done;
      state.lintJob = null;
      if (end.error) q('[data-status]').textContent = end.error;
      else {
        state.lint = end.result;
        const failed = end.result.runs.filter((x) => x.status === 'failed' || x.status === 'error').length;
        toast(failed ? `✗ ${plural(failed, 'tool')} failed` : '✓ Lint & test passed', failed ? 'error' : '');
        draw();
      }
    } catch (err) {
      state.lintJob = null;
      q('[data-status]').textContent = err.message;
    }
    q('[data-stop]').hidden = true;
    q('[data-run]').disabled = false;
  });
  q('[data-stop]').addEventListener('click', () => state.lintJob?.stop());
  q('[data-filter]').addEventListener('change', draw);
  q('[data-q]').addEventListener('input', draw);
  q('[data-raw]').addEventListener('change', showRaw);
  q('[data-copy]').addEventListener('click', () => copyText(q('[data-rawtext]').textContent).then(() => toast('Copied')));
  q('.qa-ltabs').addEventListener('click', (e) => {
    const t = e.target.closest('[data-lt]')?.dataset.lt;
    if (!t) return;
    for (const b of q('.qa-ltabs').querySelectorAll('[data-lt]')) b.classList.toggle('active', b.dataset.lt === t);
    for (const p of pane.querySelectorAll('[data-lp]')) p.hidden = p.dataset.lp !== t;
  });
  load();
}

