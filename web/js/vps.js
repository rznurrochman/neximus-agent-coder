import { api } from './api.js';
import { confirmHostKey } from './files.js';
import { renderMarkdown } from './markdown.js';
import { mountTerminal } from './terminal.js';
import { toast } from './ui.js';
import { apiFull, confirmBox, copyText, esc, every, fail, fetchDownload, formDialog, pickTextFile, preHtml, saveText, tabsHtml } from './wp6a-common.js';

// VPS Setup (the "Setup VPS" tab of the desktop SSH menu, as a page): pick a server (saved, or a new host with its
// root password or a key) and templates, fill in their options, preview every command (secrets masked), run it live
// over SSH step by step in a terminal shown here (sudo can be answered in it), or export it as a bash script, a
// cloud-init user-data file or an Ansible playbook. After a run the server is saved in the SSH menu and Monitor.
// API: /api/vps/... (src/server/pages_access/vps.rs); the run's terminal: /ws/vps/term.

const PAGES = [
  ['setup', 'Setup'],
  ['run', 'Run'],
  ['templates', 'Templates'],
  ['runs', 'Runs'],
];
const STATUS = {
  pending: ['○', 'muted'],
  running: ['◐', 'wp-warnc'],
  done: ['✓', 'wp-good'],
  'already-done': ['✓', 'wp-good'],
  skipped: ['⤼', 'muted'],
  failed: ['✗', 'wp-bad'],
};

export function vpsPage(container) {
  const st = {
    visible: false,
    page: 'setup',
    servers: [],
    target: { serverId: '', host: '', port: '', user: 'root', password: '', identityFile: '' },
    family: '',
    detected: {},
    detecting: false,
    templates: [],
    families: [],
    derived: [],
    chosen: [],
    values: {},
    secrets: {},
    form: null,
    errors: [],
    plan: null,
    live: null,
    term: null,
    openStep: null,
    runs: [],
    report: null,
    revealed: {},
    editing: null,
    editVars: '',
    editNote: '',
  };
  container.classList.add('wp-page', 'vps-page');
  container.innerHTML = `
    <section class="wp-main">
      <div class="files-bar wp-bar">
        <span class="wp-logo" aria-hidden="true"><svg viewBox="0 0 24 24"><rect x="3" y="3" width="18" height="7" rx="1.5"/><rect x="3" y="14" width="18" height="7" rx="1.5"/><path d="M7 6.5h.01M7 17.5h.01M11 6.5h6M11 17.5h6"/></svg></span>
        <b class="wp-title">VPS Setup</b>
        <span class="muted wp-small ellipsis" data-el="subtitle"></span>
      </div>
      <nav class="docker-tabs wp-tabs" data-el="tabs"></nav>
      <div class="wp-body" data-el="body"></div>
    </section>`;
  const $ = (n) => container.querySelector(`[data-el="${n}"]`);
  const body = $('body');

  const targetKey = () => (st.target.serverId ? `srv|${st.target.serverId}` : `new|${st.target.host}|${st.target.port}|${st.target.user}`);
  const detection = () => st.detected[targetKey()] ?? null;
  const formBody = () => ({ target: st.target, templates: st.chosen, values: st.values, secrets: st.secrets, family: st.family });

  // ---------- loading ----------

  async function loadBase() {
    const [t, s] = await Promise.all([api('GET', '/api/vps/templates'), api('GET', '/api/vps/targets')]);
    st.templates = t.templates;
    st.families = t.families;
    st.derived = t.derived;
    st.servers = s.servers;
    if (!st.target.serverId && !st.target.host && st.servers.length) st.target.serverId = st.servers[0].id;
    st.chosen = st.chosen.filter((id) => st.templates.some((x) => x.id === id));
  }

  async function loadForm() {
    st.form = await api('POST', '/api/vps/form', { templates: st.chosen, values: st.values });
  }

  async function loadLive() {
    st.live = await api('GET', '/api/vps/run');
  }

  // ---------- rendering ----------

  function render() {
    const running = st.live?.run && st.live.run.status === 'running';
    $('subtitle').textContent = running ? `running: ${st.live.run.title}` : '';
    $('tabs').innerHTML = tabsHtml(PAGES, ['preview'].includes(st.page) ? 'setup' : st.page === 'report' ? 'runs' : st.page === 'editor' ? 'templates' : st.page);
    if (st.page !== 'run') dropTerm();
    if (st.page === 'setup') renderSetup();
    else if (st.page === 'preview') renderPreview();
    else if (st.page === 'run') renderRun();
    else if (st.page === 'report') renderReport();
    else if (st.page === 'templates') renderTemplates();
    else if (st.page === 'editor') renderEditor();
    else renderRuns();
  }

  function dropTerm() {
    st.term?.view?.dispose?.();
    st.term = null;
  }

  function renderSetup() {
    const d = detection();
    const fams = [['', d?.family ? `Detected: ${d.familyShort}` : 'Detected (detect first)'], ...st.families.map((f) => [f.key, f.label])];
    const t = st.target;
    const distro = st.detecting ? '<span class="wp-warnc">detecting…</span>' : d ? (d.family ? `<span class="wp-good">✓ ${esc(d.os)} · ${esc(d.familyShort)} · as ${esc(d.user)}</span>` : `<span class="wp-bad">✗ ${esc(d.error)}</span>`) : '<span class="muted">distro not detected</span>';
    body.innerHTML = `
      <div class="wp-section"><h4>1. Server</h4>
        <div class="wp-form">
          <label class="field"><span>Saved server or a new host</span><select data-t="serverId"><option value="">New host (IP, user, password or key)…</option>${st.servers.map((s) => `<option value="${esc(s.id)}"${s.id === t.serverId ? ' selected' : ''}>${esc(s.name)} (${esc(s.target)})</option>`).join('')}</select></label>
          <label class="field"><span>Distro family</span><select data-el="family">${fams.map(([k, l]) => `<option value="${esc(k)}"${k === st.family ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select></label>
          <div class="field"><span>&nbsp;</span><div class="wp-row"><button class="btn small" data-act="detect"${st.detecting ? ' disabled' : ''}>Detect distro</button><span class="wp-small">${distro}</span></div></div>
        </div>
        ${
          t.serverId
            ? '<p class="muted wp-small">A saved server of the SSH menu: Neximus logs in with its saved settings.</p>'
            : `<div class="wp-form">
          <label class="field"><span>Host (IP or name)</span><input data-t="host" value="${esc(t.host)}" placeholder="203.0.113.7" spellcheck="false" /></label>
          <label class="field"><span>Port</span><input data-t="port" value="${esc(t.port)}" placeholder="22" inputmode="numeric" /></label>
          <label class="field"><span>User</span><input data-t="user" value="${esc(t.user)}" placeholder="root" spellcheck="false" /></label>
          <label class="field"><span>Password (or use a key)</span><input data-t="password" type="password" value="${esc(t.password)}" placeholder="the provider's root password" autocomplete="off" /></label>
          <label class="field"><span>Private key of the server Neximus runs on (optional)</span><input data-t="identityFile" value="${esc(t.identityFile)}" placeholder="~/.ssh/id_ed25519" spellcheck="false" /></label>
        </div>
        <p class="muted wp-small">A new host: Neximus logs in with this password or key (a fresh VPS usually gives root and a password). It is saved in the SSH menu after a successful run.</p>`
        }
      </div>
      <div class="wp-section"><h4>2. Templates</h4>
        <p class="muted wp-small">Pick one or more: their steps run in a sensible order (hardening's SSH lock-down last).</p>
        <div class="vps-templates">${st.templates
          .map(
            (x) => `<label class="wp-card"><span class="wp-row"><input type="checkbox" data-tpl="${esc(x.id)}"${st.chosen.includes(x.id) ? ' checked' : ''} /><b>${esc(x.name)}</b>${x.builtin ? '' : '<span class="wp-chip">custom</span>'}</span><span class="muted wp-small">${x.steps.length} steps · ${esc(x.description.length > 140 ? `${x.description.slice(0, 140)}…` : x.description)}</span></label>`,
          )
          .join('')}</div>
      </div>
      <div data-el="form">${formHtml()}</div>
      ${st.errors.length ? `<div class="wp-error">${st.errors.map((e) => `⚠ ${esc(e)}`).join('\n')}</div>` : ''}
      <div class="wp-tools"><button class="btn primary" data-act="preview">Preview the commands</button><button class="btn" data-act="export">Export…</button></div>`;
  }

  function formHtml() {
    const f = st.form;
    if (!st.chosen.length || !f) return '<p class="muted">Pick a template above to see its options.</p>';
    return f.templates
      .map((t) => {
        const vars = f.vars.filter((v) => v.template === t.id).map((v) => v.var);
        const row = (v) => {
          const hidden = f.visible[v.key] === false ? ' hidden' : '';
          const value = st.values[v.key] ?? v.default ?? '';
          const help = v.help ? `<small class="muted">${esc(v.help)}</small>` : '';
          const name = `data-v="${esc(v.key)}"`;
          if (v.kind === 'bool') return `<label class="check"${hidden}><input type="checkbox" ${name}${['true', 'yes', '1', 'on'].includes(String(value).toLowerCase()) ? ' checked' : ''} /><span>${esc(v.label)}</span></label>`;
          if (v.kind === 'choice') return `<label class="field"${hidden}><span>${esc(v.label)}</span><select ${name}>${v.options.map((o) => `<option${o === value ? ' selected' : ''}>${esc(o)}</option>`).join('')}</select>${help}</label>`;
          if (v.kind === 'lines') return `<label class="field wide"${hidden}><span>${esc(v.label)}</span><textarea class="wp-code" rows="3" ${name} spellcheck="false">${esc(value)}</textarea>${help}</label>`;
          if (v.kind === 'secret') return `<label class="field"${hidden}><span>${esc(v.label)}</span><input type="password" data-s="${esc(v.key)}" value="${esc(st.secrets[v.key] ?? '')}" placeholder="generated when empty" autocomplete="new-password" />${help}</label>`;
          if (v.kind === 'key')
            return `<label class="field wide"${hidden}><span>${esc(v.label)}</span><select data-keypick="${esc(v.key)}"><option value="">${f.keys.length ? 'Pick one of the keys of the server Neximus runs on…' : 'No public keys in ~/.ssh (make one in SSH Keys)'}</option>${f.keys.map((k, i) => `<option value="${i}">${esc(`${k.name} · ${k.label}${k.comment ? ` · ${k.comment}` : ''}`)}</option>`).join('')}</select><input ${name} value="${esc(value)}" placeholder="ssh-ed25519 AAAA… you@laptop" spellcheck="false" />${help}</label>`;
          if (v.kind === 'file') return `<label class="field wide"${hidden}><span>${esc(v.label)} <small class="muted">(a file of the server Neximus runs on)</small></span><input ${name} value="${esc(value)}" placeholder="~/project/docker-compose.yml" spellcheck="false" />${help}</label>`;
          return `<label class="field"${hidden}><span>${esc(v.label)}</span><input ${name} value="${esc(value)}" placeholder="${esc(v.default ?? '')}" spellcheck="false" />${help}</label>`;
        };
        return `<div class="wp-section"><h4>${esc(t.name)}</h4>${vars.length ? `<div class="wp-form">${vars.map(row).join('')}</div>` : '<p class="muted">No options.</p>'}</div>`;
      })
      .join('');
  }

  function readForm() {
    for (const el of body.querySelectorAll('[data-v]')) st.values[el.dataset.v] = el.type === 'checkbox' ? String(el.checked) : el.tagName === 'TEXTAREA' ? el.value : el.value.trim();
    for (const el of body.querySelectorAll('[data-s]')) if (el.value) st.secrets[el.dataset.s] = el.value;
    for (const el of body.querySelectorAll('[data-t]')) st.target[el.dataset.t] = el.value;
  }

  let formTimer = 0;
  function formChanged() {
    readForm();
    clearTimeout(formTimer);
    formTimer = setTimeout(async () => {
      try {
        await loadForm();
        // only the visibility changes: the inputs keep their focus
        for (const [k, on] of Object.entries(st.form.visible)) {
          const el = body.querySelector(`[data-v="${CSS.escape(k)}"], [data-s="${CSS.escape(k)}"]`)?.closest('label');
          if (el) el.hidden = !on;
        }
      } catch {
        // checked again on Preview
      }
    }, 300);
  }

  async function detect(trust) {
    readForm();
    st.detecting = true;
    renderSetup();
    try {
      const d = await apiFull('POST', '/api/vps/detect', { target: st.target, trustHostKey: trust });
      st.detected[targetKey()] = d;
      if (d.warning) toast(d.warning, 'error');
    } catch (err) {
      st.detecting = false;
      const key = err.data?.hostKey;
      if (key && (await confirmHostKey(null, key))?.button === 'yes') return detect(key.fingerprint);
      fail(err);
    }
    st.detecting = false;
    if (st.page === 'setup') renderSetup();
  }

  // ---------- preview and export ----------

  async function preview() {
    readForm();
    try {
      st.plan = await api('POST', '/api/vps/preview', formBody());
      st.errors = [];
      st.page = 'preview';
      render();
    } catch (err) {
      st.errors = err.message.split('\n');
      renderSetup();
    }
  }

  function renderPreview() {
    const p = st.plan;
    if (!p) return ((st.page = 'setup'), render());
    body.innerHTML = `
      <div class="wp-tools"><button class="btn small" data-act="back">&#8592; Back</button><b>Dry run: ${p.steps.length} steps for ${esc(p.familyLabel ?? '')}</b><span class="spacer"></span>
        <button class="btn small primary" data-act="run"${p.canRun ? '' : ' disabled title="Detect the distro of a server to run this live"'}>Run live over SSH</button>
        <button class="btn small" data-export="bash">bash</button><button class="btn small" data-export="cloud-init">cloud-init</button><button class="btn small" data-export="ansible">Ansible</button></div>
      ${p.canRun ? '' : '<p class="muted">Detect the distro of a server to run this live; exports work without one.</p>'}
      ${p.warnings.map((w) => `<div class="wp-warn">⚠ ${esc(w)}</div>`).join('')}
      <p class="muted wp-small">Commands run as root (with sudo when you log in as another user); a step is skipped when its check says it is done. Passwords show as ${esc(p.mask)}. Firewall ports: ${esc(p.ports.join(', ') || 'none')}.</p>
      ${p.notApplicable.length ? `<p class="muted wp-small">Not needed on this distro: ${esc(p.notApplicable.join(', '))}.</p>` : ''}
      <div class="wp-list">${p.steps
        .map(
          (s, i) => `<div class="wp-card"><div class="wp-card-head"><span class="muted">${i + 1}.</span><b>${esc(s.name)}</b>${s.kind === 'test-login' ? '<span class="wp-chip">safety check</span>' : s.kind === 'lockdown' ? '<span class="wp-chip warn">lock-down</span>' : ''}<span class="muted wp-small">${esc(s.templateName ?? '')}</span></div>
          ${s.note ? `<div class="muted wp-small">${esc(s.note)}</div>` : ''}
          ${
            s.kind === 'test-login'
              ? '<div class="muted wp-small">Neximus opens a new SSH connection with the new user and key (and port). Only when it works does the next step lock SSH down; otherwise the run stops here.</div>'
              : `<span class="muted wp-small">$</span>${preHtml(s.cmd, 'small')}${s.check ? `<span class="muted wp-small">Already done when:</span>${preHtml(s.check, 'small')}` : ''}${s.rollback ? `<span class="muted wp-small">Rollback:</span>${preHtml(s.rollback, 'small')}` : ''}`
          }</div>`,
        )
        .join('')}</div>`;
  }

  async function doExport(kind) {
    readForm();
    const r = await formDialog({
      title: `Export: ${kind}`,
      body: `<p class="wp-dialog-text">Passwords are not written in the file: the script reads them from NX_... variables or generates them on the server (/root/neximus-credentials); the playbook asks for them.</p><label class="check"><input type="checkbox" name="reveal" /><span>Write the passwords in the file in plain text</span></label>`,
      buttons: [
        { label: 'Copy', value: 'copy' },
        { label: 'Download', value: 'save', kind: 'primary' },
      ],
    });
    if (!r) return;
    try {
      const x = await api('POST', '/api/vps/export', { ...formBody(), kind, reveal: r.values.reveal });
      // the passwords made for the file are kept for a later run (as the desktop panel keeps them)
      Object.assign(st.secrets, x.generated ?? {});
      if (r.button === 'copy') {
        const all = x.inventory ? `${x.text}\n# ---- inventory.ini ----\n${x.inventory.split('\n').map((l) => `# ${l}`).join('\n')}` : x.text;
        return copyText(all, `${x.name} copied`);
      }
      saveText(x.name, x.text, kind === 'bash' ? 'text/x-shellscript' : 'text/yaml');
      if (x.inventory) saveText('inventory.ini', x.inventory);
    } catch (err) {
      fail(err);
    }
  }

  // ---------- the live run ----------

  async function startRun() {
    readForm();
    try {
      st.live = await api('POST', '/api/vps/run', formBody());
      st.secrets = {};
      st.openStep = null;
      st.page = 'run';
      render();
    } catch (err) {
      fail(err);
    }
  }

  function renderRun() {
    const l = st.live;
    const r = l?.run;
    if (!r) {
      dropTerm();
      body.innerHTML = '<div class="wp-empty"><b>No run</b><p>Start one from the preview, or resume one in Runs.</p></div>';
      return;
    }
    const c = r.counts;
    const label = { running: l.busy ? 'running' : 'running', paused: 'paused', failed: 'stopped at a failure', done: 'done', ready: 'ready' }[r.status] ?? r.status;
    const cls = { running: 'wp-warnc', failed: 'wp-bad', done: 'wp-good' }[r.status] ?? 'muted';
    const next = r.next;
    const failedNext = next !== null && r.steps[next]?.status === 'failed';
    let actions = '';
    if (r.status === 'running') actions += `<button class="btn small" data-run="pause" title="Stop after the current step">Pause</button><button class="btn small" data-run="stop"${l.busy ? '' : ' disabled'} title="Stop waiting for the current step (it may still run in the terminal)">Stop waiting</button>`;
    else if (r.status !== 'done' && next !== null)
      actions += failedNext ? `<button class="btn small primary" data-run="retry"${l.busy ? ' disabled' : ''}>Retry step</button><button class="btn small" data-run="skip"${l.busy ? ' disabled' : ''}>Skip step</button>` : `<button class="btn small primary" data-run="continue"${l.busy ? ' disabled' : ''}>Continue</button><button class="btn small" data-run="skip"${l.busy ? ' disabled' : ''}>Skip step</button>`;
    actions += `<button class="btn small" data-run="reconnect"${l.busy ? ' disabled' : ''}>${l.live ? 'Reconnect' : 'Connect terminal'}</button>`;
    if (r.hasUserPassword) actions += '<button class="btn small" data-act="sudo" title="The password of the new user (for sudo prompts)">Copy sudo password</button>';
    actions += `<button class="btn small" data-report="${esc(r.id)}">Report</button>`;
    const sudoHint = r.target.user !== 'root' && r.status === 'running' ? `Logged in as ${r.target.user}: if sudo asks, type the password in the terminal. ` : '';
    const steps = r.steps
      .map((s, i) => {
        const status = s.status === 'running' && !l.busy ? 'pending' : s.status;
        const [icon, sc] = STATUS[status] ?? STATUS.pending;
        const open = st.openStep === i;
        let detail = '';
        if (open) {
          if (s.error) detail += `<div class="wp-bad wp-small">${esc(s.error)}</div>`;
          if (s.kind !== 'test-login') detail += preHtml(s.cmd, 'small');
          if (s.log) {
            const tail = s.log.split('\n').slice(-60).join('\n');
            detail += `<span class="muted wp-small">Output (last lines)</span>${preHtml(tail, 'small')}`;
          }
          if (s.rollback && ['done', 'failed'].includes(s.status)) detail += `<div class="wp-actions"><button class="btn small danger" data-rollback="${i}">Roll back</button><button class="btn small" data-copyrb="${i}">Copy rollback</button></div>`;
        }
        return `<div class="wp-card${i === next && r.status !== 'done' ? ' selected' : ''}"><div class="wp-card-head"><span class="vps-step-status ${sc}">${icon}</span><button class="vps-step-name" data-step="${i}" title="Show its command and output">${i + 1}. ${esc(s.name)}</button><span class="${sc} wp-small">${status.replace('-', ' ')}${s.attempts > 1 ? ` · try ${s.attempts}` : ''}</span></div>${detail}</div>`;
      })
      .join('');
    const keepTerm = st.term && body.querySelector('[data-el=vterm]');
    const top = `<div class="wp-tools"><b>${esc(r.title)}</b><span class="${cls}">${esc(label)} · ${c.done} ✓ · ${c.failed} ✗ · ${c.skipped} skipped · ${c.pending} to go</span></div>
      <div class="wp-actions">${actions}</div>
      ${sudoHint || r.message ? `<div class="${r.status === 'failed' ? 'wp-error' : 'muted wp-small'}">${esc(sudoHint + (r.message ?? ''))}</div>` : ''}`;
    if (keepTerm) {
      $('run-top').innerHTML = top;
      $('run-steps').innerHTML = steps;
      return;
    }
    body.innerHTML = `<div data-el="run-top" class="wp-list">${top}</div>
      <div class="vps-term" data-el="vterm"></div>
      <div class="vps-run-steps" data-el="run-steps">${steps}</div>`;
    const view = mountTerminal($('vterm'), 'run', { endpoint: '/ws/vps/term', what: 'terminal of the run' });
    st.term = { view };
  }

  async function runAction(action, step) {
    if (action === 'skip') {
      const r = st.live?.run;
      if (r && r.steps[r.next]?.kind === 'test-login' && !(await confirmBox('Skip the login test?', 'Without a working new login, the lock-down step does not run either: it is skipped too.', { ok: 'Skip' }))) return;
    }
    if (action === 'rollback') {
      const s = st.live.run.steps[step];
      if (!(await confirmBox('Roll back?', `Run the rollback of "${s.name}" on ${st.live.run.targetLabel}?\n\n${s.rollback}`, { ok: 'Roll back', danger: true }))) return;
    }
    try {
      st.live = await api('POST', '/api/vps/run/action', { action, step });
      if (action === 'reconnect') dropTerm();
      renderRun();
    } catch (err) {
      fail(err);
    }
  }

  // ---------- runs and reports ----------

  async function renderRuns() {
    body.innerHTML = '<div class="wp-skel"></div>';
    try {
      st.runs = (await api('GET', '/api/vps/runs')).runs;
    } catch (err) {
      return fail(err);
    }
    if (st.page !== 'runs') return;
    body.innerHTML = `<p class="muted">Every run is saved after each step: resume one after a restart, or read its report.</p>
      <div class="wp-list">${
        st.runs
          .map((r) => {
            const [label, cls] = r.status === 'done' ? ['done', 'wp-good'] : r.status === 'failed' ? ['failed', 'wp-bad'] : ['paused', 'wp-warnc'];
            return `<div class="wp-card${r.current ? ' selected' : ''}"><div class="wp-card-head"><b>${esc(r.title)}</b><span class="${cls}">${label}</span></div><div class="muted wp-small">${esc(`${r.createdAt} · ${r.target} · ${r.distro} · ${r.counts.done} done, ${r.counts.failed} failed, ${r.counts.skipped} skipped, ${r.counts.pending} to go`)}</div>
            <div class="wp-actions">${r.status !== 'done' ? `<button class="btn small primary" data-resume="${esc(r.id)}">Resume</button>` : ''}<button class="btn small" data-openrun="${esc(r.id)}">Open</button><button class="btn small" data-report="${esc(r.id)}">Report</button><button class="btn small danger" data-delrun="${esc(r.id)}">Delete</button></div></div>`;
          })
          .join('') || '<div class="wp-empty">No runs yet. Preview a setup and click Run live over SSH.</div>'
      }</div>`;
  }

  async function renderReport() {
    if (!st.report) return ((st.page = 'runs'), render());
    const r = st.report;
    body.innerHTML = `<div class="wp-tools"><button class="btn small" data-tab="runs">&#8592; Runs</button><b>Setup report</b><span class="spacer"></span><button class="btn small" data-act="md-save">Download Markdown</button><button class="btn small" data-act="md-copy">Copy</button></div>
      <div class="wp-section"><h4>Credentials</h4>${
        r.secrets.length
          ? r.secrets
              .map((x) => {
                const v = st.revealed[`${r.id}:${x.key}`];
                return `<div class="wp-row wp-wrap"><span style="min-width:180px">${esc(x.label)}</span><code>${esc(v ?? '••••••••')}</code><button class="btn tiny" data-reveal="${esc(x.key)}">${v === undefined ? 'Reveal' : 'Hide'}</button><button class="btn tiny" data-copysecret="${esc(x.key)}">Copy</button></div>`;
              })
              .join('')
          : '<span class="muted">No passwords in this run.</span>'
      }</div>
      <div class="wp-md wp-section">${renderMarkdown(r.markdown)}</div>`;
  }

  async function openReport(id) {
    try {
      st.report = await api('GET', `/api/vps/runs/${encodeURIComponent(id)}/report`);
      st.page = 'report';
      render();
    } catch (err) {
      fail(err);
    }
  }

  // ---------- templates and the editor ----------

  function renderTemplates() {
    body.innerHTML = `<div class="wp-tools"><b>Templates</b><span class="spacer"></span><button class="btn small" data-act="tpl-import">Import JSON…</button><button class="btn small" data-act="tpl-paste">Import from text…</button></div>
      <div class="wp-list">${st.templates
        .map(
          (t) => `<div class="wp-card"><div class="wp-card-head"><b>${esc(t.name)}</b><span class="muted wp-small">${t.builtin ? 'built-in' : 'custom'} · ${t.steps.length} steps · ${t.vars.length} variables</span></div><div class="muted wp-small">${esc(t.description)}</div>
          <div class="wp-actions">${
            t.builtin
              ? `<button class="btn small" data-tdup="${esc(t.id)}">Duplicate and edit</button><button class="btn small" data-texport="${esc(t.id)}">Export JSON</button>`
              : `<button class="btn small primary" data-tedit="${esc(t.id)}">Edit</button><button class="btn small" data-tdup="${esc(t.id)}">Duplicate</button><button class="btn small" data-texport="${esc(t.id)}">Export JSON</button><button class="btn small danger" data-tdel="${esc(t.id)}">Delete</button>`
          }</div></div>`,
        )
        .join('')}</div>`;
  }

  function renderEditor() {
    const t = st.editing;
    if (!t) return ((st.page = 'templates'), render());
    body.innerHTML = `<div class="wp-tools"><button class="btn small" data-tab="templates">&#8592; Templates</button><b>Edit template</b><span class="spacer"></span><button class="btn small primary" data-act="ed-save">Save</button></div>
      ${st.editNote ? `<div class="${/^Saved/.test(st.editNote) ? 'wp-warn' : 'wp-error'}">${esc(st.editNote)}</div>` : ''}
      <div class="wp-form"><label class="field"><span>Name</span><input data-ed="name" value="${esc(t.name)}" /></label><label class="field wide"><span>Description</span><input data-ed="description" value="${esc(t.description)}" /></label></div>
      <label class="field"><span>Variables, one per line: key | kind | label | default | options or fields (a,b) | check | help. Kinds: text, number, bool, choice, secret, lines, key, file. Checks: user, domain, port, ports, email, number, timezone, locale, hostname, ident, path.</span><textarea class="wp-code" data-ed="vars" rows="8" spellcheck="false">${esc(st.editVars)}</textarea></label>
      <p class="muted wp-small">Neximus fills in: ${esc(st.derived.map((d) => `{{${d.key}}} (${d.about})`).join(', '))}. A lines variable repeats a step (for each) with its fields as variables; a file variable gives {{name_b64}}.</p>
      <div class="wp-tools"><b>Steps</b><span class="spacer"></span><button class="btn small" data-act="ed-add">+ Add step</button></div>
      <div class="wp-list">${t.steps
        .map((s, i) => `<div class="wp-card"><div class="wp-card-head"><span class="muted">${i + 1}.</span><b>${esc(s.name)}</b><span class="muted wp-small">${esc(s.id)} · ${esc(s.kind ?? 'shell')}${s.when ? ` · when ${esc(s.when)}` : ''}${s.foreach ? ` · for each ${esc(s.foreach)}` : ''}</span><span class="spacer"></span><button class="btn tiny" data-sup="${i}"${i === 0 ? ' disabled' : ''}>&#8593;</button><button class="btn tiny" data-sdown="${i}"${i === t.steps.length - 1 ? ' disabled' : ''}>&#8595;</button><button class="btn tiny" data-sedit="${i}">Edit</button><button class="btn tiny danger" data-sdel="${i}">Remove</button></div></div>`)
        .join('')}</div>`;
  }

  function readEditor() {
    const t = st.editing;
    if (!t) return;
    const q = (k) => body.querySelector(`[data-ed="${k}"]`);
    if (q('name')) {
      t.name = q('name').value;
      t.description = q('description').value;
      st.editVars = q('vars').value;
    }
  }

  async function editStep(i) {
    readEditor();
    const t = st.editing;
    const add = i === undefined;
    const s = add ? { id: `step-${t.steps.length + 1}`, name: 'New step', order: Math.max(0, ...t.steps.map((x) => x.order ?? 0)) + 1, kind: 'shell', when: '', foreach: '', cmd: {}, check: {}, rollback: {}, ports: '', note: '', ansible: '' } : structuredClone(t.steps[i]);
    const fam = (o, k) => esc(o?.[k] ?? '');
    const per = (field, label) =>
      `<div class="wp-section"><h4>${label}</h4><div class="wp-form">${['debian', 'rhel', 'arch'].map((f) => `<label class="field wide"><span>${{ debian: 'Debian / Ubuntu', rhel: 'RHEL family', arch: 'Arch' }[f]}</span><textarea class="wp-code" rows="3" name="${field}_${f}" spellcheck="false">${fam(s[field], f)}</textarea></label>`).join('')}</div></div>`;
    const r = await formDialog({
      title: add ? 'Add step' : `Edit step ${s.name}`,
      wide: true,
      body: `<div class="wp-form">
        <label class="field"><span>Id</span><input name="id" value="${esc(s.id)}" spellcheck="false" /></label>
        <label class="field"><span>Name</span><input name="name" value="${esc(s.name)}" /></label>
        <label class="field"><span>Kind</span><select name="kind">${['shell', 'test-login', 'lockdown'].map((k) => `<option${k === (s.kind ?? 'shell') ? ' selected' : ''}>${k}</option>`).join('')}</select></label>
        <label class="field"><span>Order</span><input name="order" value="${esc(s.order ?? 0)}" inputmode="numeric" /></label>
        <label class="field"><span>When (a condition on the variables)</span><input name="when" value="${esc(s.when ?? '')}" placeholder="docker && !rootless" spellcheck="false" /></label>
        <label class="field"><span>For each line of</span><input name="foreach" value="${esc(s.foreach ?? '')}" placeholder="sites" spellcheck="false" /></label>
        <label class="field"><span>Ports it opens</span><input name="ports" value="${esc(s.ports ?? '')}" placeholder="80/tcp 443/tcp" spellcheck="false" /></label>
        <label class="field wide"><span>Note</span><input name="note" value="${esc(s.note ?? '')}" /></label>
      </div>${per('cmd', 'Commands')}${per('check', 'Already done when (exits 0)')}${per('rollback', 'Rollback')}
      <label class="field"><span>Ansible tasks (YAML, optional)</span><textarea class="wp-code" rows="3" name="ansible" spellcheck="false">${esc(s.ansible ?? '')}</textarea></label>`,
      buttons: [{ label: 'OK', value: 'ok', kind: 'primary' }],
    });
    if (!r) return;
    const v = r.values;
    const pf = (field) => Object.fromEntries(['debian', 'rhel', 'arch'].map((f) => [f, v[`${field}_${f}`]]).filter(([, x]) => x.trim()));
    const next = { ...s, id: v.id.trim(), name: v.name.trim(), kind: v.kind, order: Number(v.order) || 0, when: v.when.trim(), foreach: v.foreach.trim(), ports: v.ports.trim(), note: v.note, ansible: v.ansible, cmd: pf('cmd'), check: pf('check'), rollback: pf('rollback') };
    if (!next.id || t.steps.some((x, j) => j !== i && x.id === next.id)) return toast('The id is empty or used by another step.', 'error');
    if (add) t.steps.push(next);
    else t.steps[i] = next;
    renderEditor();
  }

  async function saveEditor() {
    readEditor();
    try {
      const saved = await api('POST', '/api/vps/templates', { template: st.editing, varsText: st.editVars });
      st.editing = saved;
      st.editVars = saved.varsText;
      st.editNote = saved.note ?? 'Saved.';
      toast(`${saved.name} saved`, 'ok');
      await loadBase();
      renderEditor();
    } catch (err) {
      st.editNote = err.message;
      renderEditor();
    }
  }

  function openEditor(t) {
    st.editing = structuredClone(t);
    st.editVars = t.varsText ?? '';
    st.editNote = '';
    st.page = 'editor';
    render();
  }

  // ---------- events ----------

  container.addEventListener('input', (e) => {
    const d = e.target.dataset;
    if (d.v !== undefined || d.s !== undefined) formChanged();
    if (d.t !== undefined) st.target[d.t] = e.target.value;
  });

  container.addEventListener('change', async (e) => {
    const t = e.target;
    const d = t.dataset;
    if (d.t === 'serverId') {
      st.target.serverId = t.value;
      return renderSetup();
    }
    if (d.el === 'family') st.family = t.value;
    if (d.tpl) {
      readForm();
      st.chosen = t.checked ? [...st.chosen, d.tpl] : st.chosen.filter((x) => x !== d.tpl);
      // in the order of the list (built-in first), as the run takes them
      st.chosen = st.templates.map((x) => x.id).filter((id) => st.chosen.includes(id));
      try {
        await loadForm();
      } catch (err) {
        fail(err);
      }
      return renderSetup();
    }
    if (d.keypick) {
      const k = st.form.keys[Number(t.value)];
      if (k) {
        const input = body.querySelector(`[data-v="${CSS.escape(d.keypick)}"]`);
        input.value = k.publicKey;
        formChanged();
      }
      return;
    }
    if (d.v !== undefined) formChanged();
  });

  container.addEventListener('click', async (e) => {
    const t = e.target.closest('button');
    if (!t || !container.contains(t)) return;
    const d = t.dataset;
    if (d.tab) {
      readForm();
      st.page = d.tab;
      if (d.tab === 'run') await loadLive().catch(fail);
      if (d.tab === 'templates' || d.tab === 'setup') await loadBase().catch(fail);
      return render();
    }
    if (d.export) return doExport(d.export);
    if (d.run) return runAction(d.run);
    if (d.rollback !== undefined) return runAction('rollback', Number(d.rollback));
    if (d.copyrb !== undefined) return copyText(st.live.run.steps[Number(d.copyrb)].rollback, 'Rollback copied');
    if (d.step !== undefined) {
      const i = Number(d.step);
      st.openStep = st.openStep === i ? null : i;
      return renderRun();
    }
    if (d.report) return openReport(d.report);
    if (d.resume || d.openrun) {
      try {
        st.live = await api('POST', `/api/vps/runs/${encodeURIComponent(d.resume || d.openrun)}/open`, { resume: !!d.resume });
        st.page = 'run';
        dropTerm();
        render();
      } catch (err) {
        fail(err);
      }
      return;
    }
    if (d.delrun) {
      if (!(await confirmBox('Delete the run', 'Delete this run and its report? The passwords it made are then gone from Neximus.', { ok: 'Delete', danger: true }))) return;
      try {
        await api('DELETE', `/api/vps/runs/${encodeURIComponent(d.delrun)}`);
        renderRuns();
      } catch (err) {
        fail(err);
      }
      return;
    }
    if (d.reveal) {
      const k = `${st.report.id}:${d.reveal}`;
      if (st.revealed[k] !== undefined) delete st.revealed[k];
      else {
        try {
          st.revealed[k] = (await api('POST', `/api/vps/runs/${encodeURIComponent(st.report.id)}/secret`, { key: d.reveal })).value;
        } catch (err) {
          return fail(err);
        }
      }
      return renderReport();
    }
    if (d.copysecret) {
      try {
        return copyText((await api('POST', `/api/vps/runs/${encodeURIComponent(st.report.id)}/secret`, { key: d.copysecret })).value, 'Password copied');
      } catch (err) {
        return fail(err);
      }
    }
    if (d.tedit) return openEditor(st.templates.find((x) => x.id === d.tedit));
    if (d.tdup) {
      try {
        const copy = await api('POST', `/api/vps/templates/${encodeURIComponent(d.tdup)}/duplicate`);
        toast(`${copy.name} added`, 'ok');
        await loadBase();
        return openEditor(copy);
      } catch (err) {
        return fail(err);
      }
    }
    if (d.texport) return fetchDownload(`/api/vps/templates/${encodeURIComponent(d.texport)}/export`).catch(fail);
    if (d.tdel) {
      const tp = st.templates.find((x) => x.id === d.tdel);
      if (!(await confirmBox('Delete the template', `Delete ${tp.name}?`, { ok: 'Delete', danger: true }))) return;
      try {
        await api('DELETE', `/api/vps/templates/${encodeURIComponent(d.tdel)}`);
        st.chosen = st.chosen.filter((x) => x !== d.tdel);
        await loadBase();
        return renderTemplates();
      } catch (err) {
        return fail(err);
      }
    }
    if (d.sup !== undefined || d.sdown !== undefined) {
      readEditor();
      const i = Number(d.sup ?? d.sdown);
      const j = d.sup !== undefined ? i - 1 : i + 1;
      const s = st.editing.steps;
      if (j < 0 || j >= s.length) return;
      [s[i], s[j]] = [s[j], s[i]];
      [s[i].order, s[j].order] = [s[j].order, s[i].order];
      return renderEditor();
    }
    if (d.sedit !== undefined) return editStep(Number(d.sedit));
    if (d.sdel !== undefined) {
      readEditor();
      if (!(await confirmBox('Remove the step?', 'It is removed from this template when you save.', { ok: 'Remove', danger: true }))) return;
      st.editing.steps.splice(Number(d.sdel), 1);
      return renderEditor();
    }
    const act = d.act;
    if (!act) return;
    try {
      if (act === 'detect') detect();
      else if (act === 'preview') preview();
      else if (act === 'export') {
        readForm();
        const r = await formDialog({ title: 'Export', body: '<p class="wp-dialog-text">A bash script that detects the distro and skips what is done, a cloud-init user-data file for a new server, or an Ansible playbook with its inventory.</p>', buttons: [{ label: 'bash script', value: 'bash', kind: 'primary' }, { label: 'cloud-init', value: 'cloud-init' }, { label: 'Ansible', value: 'ansible' }] });
        if (r) doExport(r.button);
      } else if (act === 'back') {
        st.page = 'setup';
        render();
      } else if (act === 'run') startRun();
      else if (act === 'sudo') {
        const r = await api('POST', '/api/vps/run/sudo');
        copyText(r.password, "The new user's password is copied (paste it in the terminal)");
      } else if (act === 'md-save') saveText(`vps-report-${st.report.id.slice(0, 8)}.md`, st.report.markdown, 'text/markdown');
      else if (act === 'md-copy') copyText(st.report.markdown, 'Report copied');
      else if (act === 'tpl-import' || act === 'tpl-paste') {
        let text = null;
        if (act === 'tpl-import') text = await pickTextFile();
        else {
          const r = await formDialog({ title: 'Import templates', body: '<label class="field"><span>Paste the JSON of one or more templates</span><textarea class="wp-code" name="t" rows="10" spellcheck="false" autofocus></textarea></label>', buttons: [{ label: 'Import', value: 'ok', kind: 'primary' }] });
          text = r?.values.t ?? null;
        }
        if (!text) return;
        const r = await api('POST', '/api/vps/templates/import', { text });
        toast(`${r.imported} template(s) imported`, 'ok');
        await loadBase();
        renderTemplates();
      } else if (act === 'ed-add') editStep();
      else if (act === 'ed-save') saveEditor();
    } catch (err) {
      fail(err);
    }
  });

  // the run is polled while it shows (each step's state, the terminal has its own socket)
  every(1500, async () => {
    await loadLive();
    renderRun();
  }, () => st.visible && st.page === 'run' && !document.querySelector('dialog[open]'));

  return {
    async show() {
      st.visible = true;
      try {
        if (!st.templates.length) {
          body.innerHTML = '<div class="wp-skel"></div><div class="wp-skel"></div>';
          await loadBase();
          await loadLive();
          // a run in progress opens on its page
          if (st.live?.run && st.live.run.status === 'running') st.page = 'run';
        }
        render();
      } catch (err) {
        fail(err);
      }
    },
    hide() {
      st.visible = false;
      dropTerm();
    },
  };
}
