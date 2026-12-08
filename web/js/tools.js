import { api } from './api.js';
import { mountTerminal } from './terminal.js';
import { toast } from './ui.js';
import { askText, busyButton, confirmBox, copyText, esc, every, fail, fetchDownload, formDialog, infoBox, pickFolder, preHtml, tabsHtml } from './wp6a-common.js';

// Tools menu (new in the native app): for one project folder of the server, the ports that listen there and the
// processes behind them, the project's tasks (test / build...) run in a terminal with their history, an HTTP client
// with saved requests and {{NAME}} values from .env, and the .env files with an encrypted vault.
// API: /api/tools/... (src/server/pages_access/tools.rs). The terminal of a run: /ws/tools/term?id=RUN.

const METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'];
const TABS = [
  ['ports', 'Ports'],
  ['tasks', 'Tasks'],
  ['http', 'HTTP'],
  ['env', '.env'],
];

export function toolsPage(container) {
  const st = {
    visible: false,
    tab: recall('neximus.tools.tab', 'ports'),
    projects: [],
    folder: '',
    home: '',
    ports: null,
    portFilter: '',
    portMine: false,
    portUdp: false,
    tasks: null,
    shownRun: null,
    term: null,
    http: { requests: [], current: null, busy: false, resp: null, envVars: 0, vaultVars: 0, respTab: 'body', reqTab: 'body' },
    env: null,
    envFile: '',
    revealed: new Set(),
    revealAll: false,
    vault: [],
    vaultShown: new Map(),
  };
  container.classList.add('wp-page', 'tools-page');
  container.innerHTML = `
    <section class="wp-main">
      <div class="files-bar wp-bar">
        <span class="wp-logo" aria-hidden="true"><svg viewBox="0 0 24 24"><path d="M14.7 6.3a4 4 0 0 0-5.4 5.2L3 17.8V21h3.2l6.3-6.3a4 4 0 0 0 5.2-5.4l-2.6 2.6-2.4-.6-.6-2.4z"/></svg></span>
        <b class="wp-title">Tools</b>
        <select data-el="project" title="The project: an agent's folder, or a folder you chose"></select>
        <button class="btn small" data-act="choose" title="Choose a folder of the server">Folder…</button>
        <span class="spacer"></span>
        <button class="btn small" data-act="refresh" title="Refresh">&#8635;</button>
      </div>
      <nav class="docker-tabs wp-tabs" data-el="tabs"></nav>
      <div class="wp-body" data-el="body"></div>
    </section>`;
  const $ = (name) => container.querySelector(`[data-el="${name}"]`);
  const body = $('body');

  // ---------- project ----------

  async function loadProjects() {
    const r = await api('GET', '/api/tools/projects');
    st.projects = r.projects;
    st.home = r.home;
    if (!st.folder || !r.projects.some((p) => p.folder === st.folder)) st.folder = r.current || r.projects[0]?.folder || '';
    const sel = $('project');
    sel.innerHTML = r.projects.length ? r.projects.map((p) => `<option value="${esc(p.folder)}"${p.folder === st.folder ? ' selected' : ''}>${esc(p.label)}</option>`).join('') : '<option value="">No project: choose a folder</option>';
  }

  async function setFolder(folder, remember) {
    try {
      const r = await api('POST', '/api/tools/projects', { folder, select: !remember });
      st.projects = r.projects;
      st.folder = r.current;
      st.env = null;
      st.envFile = '';
      st.revealed.clear();
      st.vaultShown.clear();
      st.http.current = null;
      st.http.resp = null;
      await loadProjects();
      await refreshTab(true);
    } catch (err) {
      fail(err);
    }
  }

  // ---------- rendering ----------

  function renderTabs() {
    $('tabs').innerHTML = tabsHtml(TABS, st.tab);
  }

  async function refreshTab(full = false) {
    renderTabs();
    if (!st.folder && st.tab !== 'ports') {
      body.innerHTML = '<div class="wp-empty"><b>Choose a project</b><p>Pick an agent\'s folder above, or a folder of the server with <b>Folder…</b>.</p></div>';
      return;
    }
    try {
      if (st.tab === 'ports') await loadPorts();
      else if (st.tab === 'tasks') await loadTasks(full);
      else if (st.tab === 'http') await loadHttp(full);
      else await loadEnv();
    } catch (err) {
      body.innerHTML = `<div class="wp-empty"><b>Could not load</b><p>${esc(err.message)}</p></div>`;
    }
  }

  // ---------- ports ----------

  async function loadPorts() {
    if (!st.ports) body.innerHTML = '<div class="wp-skel"></div><div class="wp-skel"></div>';
    st.ports = await api('GET', `/api/tools/ports?folder=${encodeURIComponent(st.folder)}`);
    renderPorts();
  }

  function renderPorts() {
    if (st.tab !== 'ports') return;
    const q = st.portFilter.toLowerCase();
    const rows = (st.ports?.ports ?? []).filter((l) => (st.portUdp || l.tcp) && (!st.portMine || l.inProject) && (!q || `${l.port} ${l.addr} ${l.process?.name ?? ''} ${l.process?.cmdline ?? ''} ${l.process?.cwd ?? ''}`.toLowerCase().includes(q)));
    const keep = document.activeElement?.dataset?.el === 'portq';
    body.innerHTML = `
      <div class="wp-tools">
        <input type="search" data-el="portq" placeholder="Filter: port, program, folder…" value="${esc(st.portFilter)}" spellcheck="false" />
        <label class="check small"><input type="checkbox" data-el="portmine"${st.portMine ? ' checked' : ''} /><span>Only this project</span></label>
        <label class="check small"><input type="checkbox" data-el="portudp"${st.portUdp ? ' checked' : ''} /><span>UDP</span></label>
        <span class="muted">${rows.length} shown · ${st.ports?.inProject ?? 0} in this project</span>
      </div>
      <div class="wp-list">${
        rows.length
          ? rows.map(portCard).join('')
          : `<div class="wp-empty"><p>${st.portMine ? 'Nothing of this project listens on a port. Start its dev server (Tasks tab) and it shows here.' : 'No listening port matches.'}</p></div>`
      }</div>`;
    if (keep) {
      const i = body.querySelector('[data-el=portq]');
      i.focus();
      i.setSelectionRange(i.value.length, i.value.length);
    }
  }

  function portCard(l) {
    const p = l.process;
    const own = p && p.pid === st.ports.self;
    return `<div class="wp-card${l.inProject ? ' selected' : ''}">
      <div class="wp-card-head"><b class="wp-port">:${l.port}</b><span class="pill">${esc(l.proto.toUpperCase())}</span><code class="muted">${esc(l.addr)}</code><span class="spacer"></span>${l.inProject ? '<span class="wp-good">● this project</span>' : ''}</div>
      <div class="muted">${p ? `${esc(p.name)} · pid ${p.pid} · ${esc(l.user)}` : `process hidden · ${esc(l.user)}`}</div>
      <code class="wp-cmd">${p ? esc(p.cmdline) : "Another user's process: /proc does not show who holds it."}</code>
      ${p?.cwd ? `<div class="muted wp-small">&#128193; ${esc(p.cwd)}</div>` : ''}
      <div class="wp-actions">
        ${l.tcp ? `<a class="btn small" href="${esc(l.url)}" target="_blank" rel="noopener" title="${esc(l.url)} (as the server sees it)">Open</a><button class="btn small" data-copy-url="${esc(l.url)}">Copy URL</button>` : ''}
        ${p ? `<button class="btn small" data-proc="${p.pid}">Process</button>${own ? '' : `<button class="btn small danger" data-stop="${p.pid}" data-name="${esc(p.name)}" data-port="${l.port}">Stop</button>`}` : ''}
      </div>
    </div>`;
  }

  async function showProcess(pid) {
    try {
      const p = await api('GET', `/api/tools/process/${pid}`);
      const text = `Program   ${p.name}\nPID       ${p.pid}   (parent ${p.ppid})\nUser      ${p.user}\nFolder    ${p.cwd}\nBinary    ${p.exe}\nListens   ${p.listens.join(', ')}\n\nCommand line\n${p.cmdline}\n\nProcess tree (parents, ▶ this one, children)\n${p.tree}`;
      infoBox(`${p.name} · pid ${p.pid}`, `${preHtml(text)}<div class="wp-actions"><button class="btn small" data-copy="${esc(p.cmdline)}" data-copied="Command line copied">Copy command line</button></div>`, { wide: true });
    } catch (err) {
      fail(err);
    }
  }

  async function stopProcess(pid, name, port) {
    if (!(await confirmBox('Stop process', `Send SIGTERM to ${name} (pid ${pid}), which listens on port ${port}?`, { ok: 'Stop', danger: true }))) return;
    try {
      let r = await api('POST', `/api/tools/process/${pid}/signal`, { signal: 'TERM' });
      if (r.alive) {
        await new Promise((ok) => setTimeout(ok, 1500));
        if (await confirmBox('Still running', `${name} (pid ${pid}) is still running after SIGTERM. Kill it with SIGKILL? It cannot clean up.`, { ok: 'Kill', danger: true })) {
          r = await api('POST', `/api/tools/process/${pid}/signal`, { signal: 'KILL' });
          toast(`SIGKILL sent to ${name}`, 'ok');
        }
      } else toast(`${name} stopped`, 'ok');
      loadPorts();
    } catch (err) {
      fail(err);
    }
  }

  // ---------- tasks ----------

  async function loadTasks() {
    if (!st.tasks) body.innerHTML = '<div class="wp-skel"></div>';
    st.tasks = await api('GET', `/api/tools/tasks?folder=${encodeURIComponent(st.folder)}`);
    renderTasks();
  }

  function renderTasks() {
    if (st.tab !== 'tasks') return;
    const t = st.tasks;
    const sources = [...new Set(t.tasks.map((x) => x.source))];
    const shown = t.runs.find((r) => r.id === st.shownRun) ?? null;
    const term = body.querySelector('[data-el=term]');
    // the terminal stays mounted while the same run is shown
    const keepTerm = term && st.term && st.term.id === st.shownRun;
    const head = `<div class="wp-run-head">
        <b>${shown ? esc(shown.task) : 'No task shown'}</b>
        <span class="${shown ? runClass(shown.state) : 'muted'}">${shown ? esc(runLabel(shown)) : ''}</span>
        <span class="spacer"></span>
        ${shown ? `<button class="btn small danger" data-act="run-stop"${shown.state === 'running' ? '' : ' disabled'}>Stop</button><button class="btn small" data-act="run-again">Run again</button><button class="btn small" data-act="run-copy">Copy output</button>` : ''}
      </div>`;
    const top = `
      <div class="wp-tools"><b>Tasks</b><span class="muted">${t.tasks.length}</span><span class="spacer"></span><button class="btn small" data-act="custom">Run a command…</button></div>
      ${
        t.tasks.length
          ? sources
              .map(
                (src) => `<div class="wp-card"><div class="muted wp-small">${esc(src)}</div><div class="wp-actions">${t.tasks
                  .map((x, i) => [x, i])
                  .filter(([x]) => x.source === src)
                  .map(([x, i]) => `<button class="btn small" data-task="${i}" title="${esc(x.command)}">${x.running ? '●' : x.last === true ? '✓' : x.last === false ? '✗' : '▶'} ${esc(x.name)}</button>`)
                  .join('')}</div></div>`,
              )
              .join('')
          : '<p class="muted">No tasks found here (package.json, Cargo.toml, Makefile, justfile, composer.json, deno.json, pyproject.toml / pytest, go.mod, Gradle, Maven, compose.yaml). Run a command instead.</p>'
      }
      <div class="wp-tools"><b>Recent runs</b><span class="spacer"></span><button class="btn small" data-act="runs-clear" title="Forget the runs of this project">Clear</button></div>
      <div class="wp-runs">${runRows(t)}</div>`;
    if (keepTerm) {
      body.querySelector('[data-el=tasks-top]').innerHTML = top;
      body.querySelector('[data-el=run-head]').innerHTML = head;
      return;
    }
    st.term?.view?.dispose?.();
    st.term = null;
    body.innerHTML = `<div class="wp-split">
      <div class="wp-split-top" data-el="tasks-top">${top}</div>
      <div class="wp-split-bottom"><div data-el="run-head">${head}</div><div class="wp-term" data-el="term">${shown ? '' : '<p class="wp-term-empty">Run a task: it runs here, in your login shell, in the project folder.</p>'}</div></div>
    </div>`;
    if (shown) {
      const view = mountTerminal(body.querySelector('[data-el=term]'), shown.id, { endpoint: '/ws/tools/term', what: 'run' });
      st.term = { id: shown.id, view };
    }
  }

  const runClass = (state) => ({ running: 'muted', passed: 'wp-good', failed: 'wp-bad', stopped: 'muted' })[state] ?? 'muted';
  const runLabel = (r) => (r.state === 'running' ? `● running · ${r.duration}` : r.state === 'stopped' ? `■ stopped · ${r.duration}` : `${r.state === 'passed' ? '✓ passed' : '✗ failed'} · ${r.duration} · exit ${r.exitCode ?? '?'}`);

  function runRows(t) {
    const live = t.live.map((r) => `<div class="wp-runrow"><span>●</span><b>${esc(r.task)}</b><span class="muted">running · ${esc(r.duration)}</span><span class="spacer"></span><button class="btn tiny" data-show="${esc(r.id)}">Show</button></div>`);
    const hist = t.history.map((r) => {
      const [mark, cls] = r.stopped ? ['■', 'muted'] : r.passed ? ['✓', 'wp-good'] : ['✗', 'wp-bad'];
      const when = new Date(r.startedMs).toLocaleString();
      return `<div class="wp-runrow"><span class="${cls}">${mark}</span><b title="${esc(r.command)}">${esc(r.task)}</b><span class="muted">${esc(r.duration)} · ${r.stopped ? 'stopped' : r.exitCode === null || r.exitCode === undefined ? 'no exit code' : `exit ${r.exitCode}`} · ${esc(when)}</span><span class="spacer"></span>${r.kept ? `<button class="btn tiny" data-show="${esc(r.id)}">Show</button>` : ''}<button class="btn tiny" data-again="${esc(r.id)}" title="Run again">&#8635;</button></div>`;
    });
    return [...live, ...hist].join('') || '<p class="muted">No runs yet.</p>';
  }

  async function runTask(task) {
    try {
      const r = await api('POST', '/api/tools/tasks/run', { folder: st.folder, ...task });
      st.shownRun = r.id;
      st.tasks = null;
      await loadTasks();
    } catch (err) {
      fail(err);
    }
  }

  // ---------- HTTP ----------

  function emptyRequest() {
    return { id: '', name: '', method: 'GET', url: '', headers: '', body: '', follow: true, insecure: false };
  }

  const headersText = (doc) => (doc.headers ?? []).map((h) => `${h.name}: ${h.value}`).join('\n');

  async function loadHttp(full) {
    const r = await api('GET', `/api/tools/http?folder=${encodeURIComponent(st.folder)}`);
    st.http.requests = r.requests;
    st.http.envVars = r.envVars;
    st.http.vaultVars = r.vaultVars;
    if (full || !st.http.form) st.http.form = st.http.current ? toForm(r.requests.find((d) => d.id === st.http.current) ?? emptyRequest()) : emptyRequest();
    renderHttp();
  }

  const toForm = (doc) => ({ id: doc.id ?? '', name: doc.name ?? '', method: doc.method ?? 'GET', url: doc.url ?? '', headers: typeof doc.headers === 'string' ? doc.headers : headersText(doc), body: doc.body ?? '', follow: doc.follow ?? true, insecure: doc.insecure ?? false });

  function readHttpForm() {
    const f = st.http.form;
    const q = (n) => body.querySelector(`[data-h="${n}"]`);
    if (!q('url')) return f;
    Object.assign(f, { method: q('method').value, url: q('url').value, name: q('name').value, headers: q('headers').value, body: q('body').value, follow: q('follow').checked, insecure: q('insecure').checked });
    return f;
  }

  function renderHttp() {
    if (st.tab !== 'http') return;
    const h = st.http;
    const f = h.form;
    const vars = h.envVars || h.vaultVars ? `${h.envVars} from .env${h.vaultVars ? ` + ${h.vaultVars} from the vault` : ''} for {{NAME}}` : 'No .env variables: {{NAME}} stays as typed';
    const r = h.resp;
    let resp = '<p class="muted">No answer yet.</p>';
    if (r?.error) resp = `<p class="wp-bad">${esc(r.error)}</p>`;
    else if (r) {
      const cls = r.status < 300 ? 'wp-good' : r.status < 400 ? 'muted' : 'wp-bad';
      const head = `HTTP ${r.status} ${r.reason}\n${r.headers.map(([k, v]) => `${k}: ${v}`).join('\n')}${r.redirects.length ? `\n\nRedirects\n${r.redirects.map((x) => `  ${x}`).join('\n')}` : ''}`;
      const text = r.binary ? `(binary body, ${r.size})` : r.pretty ?? r.body ?? '';
      resp = `<div class="wp-tools"><b class="${cls}">${r.status} ${esc(r.reason)}</b><span class="muted">${r.elapsedMs} ms · ${esc(r.size)}${r.contentType ? ` · ${esc(r.contentType)}` : ''}${r.redirects.length ? ` · ${r.redirects.length} redirect(s)` : ''}${r.missing.length ? ` · no value for ${esc(r.missing.map((m) => `{{${m}}}`).join(', '))}` : ''}</span><span class="spacer"></span>${r.binary ? '' : '<button class="btn small" data-act="copy-body">Copy body</button>'}</div>
        <nav class="wp-subtabs">${tabsHtml([['body', 'Response'], ['headers', 'Headers']], h.respTab, 'data-rtab')}</nav>
        ${h.respTab === 'body' ? preHtml(text.length > 2_000_000 ? `${text.slice(0, 2_000_000)}\n\n… (more not shown: Copy body copies all of it)` : text, 'tall') : preHtml(head, 'tall')}`;
    }
    body.innerHTML = `
      <div class="wp-tools wp-wrap">
        <select data-h="saved" title="Saved requests of this project"><option value="">Unsaved request</option>${h.requests.map((d) => `<option value="${esc(d.id)}"${d.id === h.current ? ' selected' : ''}>${esc(`${d.method} ${d.name || d.url}`)}</option>`).join('')}</select>
        <button class="btn small" data-act="http-new">+ New</button>
        <button class="btn small" data-act="http-save">Save</button>
        <button class="btn small danger" data-act="http-delete"${h.current ? '' : ' disabled'}>Delete</button>
        <button class="btn small" data-act="http-curl" title="With the .env values filled in">Copy as curl</button>
      </div>
      <form class="wp-http-line" data-el="http-form">
        <select data-h="method">${METHODS.map((m) => `<option${m === f.method ? ' selected' : ''}>${m}</option>`).join('')}</select>
        <input data-h="url" value="${esc(f.url)}" placeholder="http://localhost:3000/api   ({{NAME}} = a value of .env)" spellcheck="false" />
        <button class="btn small primary" data-act="http-send"${h.busy ? ' disabled' : ''}>${h.busy ? 'Sending…' : 'Send'}</button>
      </form>
      <div class="wp-tools wp-wrap">
        <input data-h="name" value="${esc(f.name)}" placeholder="Name to save it under" />
        <label class="check small"><input type="checkbox" data-h="follow"${f.follow ? ' checked' : ''} /><span>Follow redirects</span></label>
        <label class="check small"><input type="checkbox" data-h="insecure"${f.insecure ? ' checked' : ''} /><span>Accept any certificate</span></label>
        <span class="muted wp-small">${esc(vars)}</span>
      </div>
      <nav class="wp-subtabs">${tabsHtml([['body', 'Body'], ['headers', 'Headers']], h.reqTab, 'data-qtab')}</nav>
      <textarea class="wp-code" data-h="body" rows="6" placeholder="Request body (JSON, form, text)" spellcheck="false"${h.reqTab === 'body' ? '' : ' hidden'}>${esc(f.body)}</textarea>
      <textarea class="wp-code" data-h="headers" rows="6" placeholder="Content-Type: application/json&#10;Authorization: Bearer {{TOKEN}}" spellcheck="false"${h.reqTab === 'headers' ? '' : ' hidden'}>${esc(f.headers)}</textarea>
      <div class="wp-resp">${resp}</div>`;
  }

  async function sendHttp() {
    const f = readHttpForm();
    if (!f.url.trim()) return toast('Type a URL first', 'error');
    st.http.busy = true;
    renderHttp();
    try {
      st.http.resp = await api('POST', '/api/tools/http/send', { folder: st.folder, ...f, id: st.http.current ?? '' });
    } catch (err) {
      st.http.resp = { error: err.message };
    }
    st.http.busy = false;
    st.http.respTab = 'body';
    renderHttp();
  }

  // ---------- .env and the vault ----------

  async function loadEnv() {
    const [env, vault] = await Promise.all([api('GET', `/api/tools/env?folder=${encodeURIComponent(st.folder)}&file=${encodeURIComponent(st.envFile)}`), api('GET', `/api/tools/vault?folder=${encodeURIComponent(st.folder)}`)]);
    st.env = env;
    st.envFile = env.file;
    st.vault = vault.vault;
    renderEnv();
  }

  const mask = (v) => (v ? '•'.repeat(Math.min(16, Math.max(6, [...v].length))) : '(empty)');

  function renderEnv() {
    if (st.tab !== 'env') return;
    const e = st.env;
    const entries = e.entries
      .map((x) => {
        const shown = st.revealAll || st.revealed.has(x.key);
        return `<div class="wp-card wp-kv">
          <div class="wp-card-head"><code class="wp-key">${x.export ? 'export ' : ''}${esc(x.key)}</code><span class="spacer"></span>
            <button class="btn tiny" data-eye="${esc(x.key)}" title="Show / hide the value">${shown ? 'Hide' : 'Show'}</button>
            <button class="btn tiny" data-copyval="${esc(x.key)}" title="Copy the value">Copy</button>
            <button class="btn tiny" data-edit="${esc(x.key)}">Edit</button>
            <button class="btn tiny" data-tovault="${esc(x.key)}" title="Copy into the encrypted vault">&#128274;</button>
            <button class="btn tiny danger" data-del="${esc(x.key)}">Delete</button></div>
          <div class="${shown ? '' : 'muted'} wp-val">${esc(shown ? x.value : mask(x.value))}</div>
          ${x.comment ? `<div class="muted wp-small">${esc(x.comment)}</div>` : ''}
        </div>`;
      })
      .join('');
    const vault = st.vault
      .map((d) => {
        const v = st.vaultShown.get(d.id);
        return `<div class="wp-card wp-kv"><div class="wp-card-head"><code class="wp-key">&#128274; ${esc(d.key)}</code><span class="spacer"></span>
          <button class="btn tiny" data-veye="${esc(d.id)}">${v === undefined ? 'Show' : 'Hide'}</button>
          <button class="btn tiny" data-vcopy="${esc(d.id)}">Copy</button>
          <button class="btn tiny" data-vedit="${esc(d.id)}" data-key="${esc(d.key)}">Edit</button>
          <button class="btn tiny danger" data-vdel="${esc(d.id)}" data-key="${esc(d.key)}">Delete</button></div>
          <div class="${v === undefined ? 'muted' : ''} wp-val">${esc(v ?? '••••••••')}</div></div>`;
      })
      .join('');
    body.innerHTML = `
      <div class="wp-tools wp-wrap">
        <select data-el="envfile">${e.files.length ? e.files.map((f) => `<option${f === e.file ? ' selected' : ''}>${esc(f)}</option>`).join('') : '<option value="">No .env file</option>'}</select>
        <button class="btn small primary" data-act="env-add">+ Add key</button>
        <button class="btn small" data-act="env-reveal">${st.revealAll ? 'Hide all' : 'Show all'}</button>
        <button class="btn small" data-act="env-new">New file…</button>
        ${e.file ? '<button class="btn small" data-act="env-download" title="Download the file">Download</button>' : ''}
      </div>
      ${e.file && !e.ignored ? `<div class="wp-warn">${esc(e.file)} is not in .gitignore: its secrets could be committed. <button class="btn small" data-act="env-ignore">Add to .gitignore</button></div>` : ''}
      ${e.error ? `<p class="wp-bad">${esc(e.error)}</p>` : ''}
      <p class="muted wp-small">${e.file ? `${e.entries.length} key(s)${e.comments ? ` · ${e.comments} comment line(s) kept` : ''} · ${esc(st.folder)}/${esc(e.file)}` : 'No .env file in this project yet: Add key creates .env (readable by you only).'}</p>
      <div class="wp-list">${entries}</div>
      <div class="wp-tools wp-sep"><b>&#128274; Encrypted vault</b><span class="spacer"></span><button class="btn small" data-act="vault-add">+ Add secret</button></div>
      <p class="muted wp-small">Kept encrypted by Neximus, not in the project. These values are given to the tasks run here and to {{NAME}} of the HTTP tab.</p>
      <div class="wp-list">${vault || '<p class="muted">No secrets in the vault for this project.</p>'}</div>`;
  }

  async function kvDialog(title, key, value, hint = '') {
    const r = await formDialog({
      title,
      body: `${hint ? `<p class="hint">${esc(hint)}</p>` : ''}<label class="field"><span>Key</span><input name="key" value="${esc(key)}" placeholder="NAME" spellcheck="false"${key ? '' : ' autofocus'} /></label><label class="field"><span>Value</span><textarea name="value" rows="4" spellcheck="false"${key ? ' autofocus' : ''}>${esc(value)}</textarea></label>`,
      buttons: [{ label: 'Save', value: 'save', kind: 'primary' }],
    });
    return r ? { key: r.values.key.trim(), value: r.values.value.replace(/\n$/, '') } : null;
  }

  async function envSet(key, value, from = '', replace = false) {
    try {
      await api('POST', '/api/tools/env/set', { folder: st.folder, file: st.envFile || '.env', key, value, from, replace });
      if (!st.envFile) st.envFile = '.env';
      toast(`Saved ${key}`, 'ok');
      await loadEnv();
    } catch (err) {
      if (/already set/.test(err.message) && (await confirmBox('Replace', `${key} is already set. Replace its value?`, { ok: 'Replace' }))) return envSet(key, value, from, true);
      fail(err);
    }
  }

  async function vaultReveal(id) {
    const r = await api('POST', `/api/tools/vault/${encodeURIComponent(id)}/reveal`);
    return r.value;
  }

  // ---------- events ----------

  container.addEventListener('change', async (e) => {
    const t = e.target;
    if (t.dataset.el === 'project') return setFolder(t.value, false);
    if (t.dataset.el === 'portmine') return ((st.portMine = t.checked), renderPorts());
    if (t.dataset.el === 'portudp') return ((st.portUdp = t.checked), renderPorts());
    if (t.dataset.el === 'envfile') {
      st.envFile = t.value;
      st.revealed.clear();
      return loadEnv().catch(fail);
    }
    if (t.dataset.h === 'saved') {
      st.http.current = t.value || null;
      st.http.form = t.value ? toForm(st.http.requests.find((d) => d.id === t.value)) : emptyRequest();
      st.http.resp = null;
      return renderHttp();
    }
  });

  container.addEventListener('input', (e) => {
    if (e.target.dataset.el === 'portq') {
      st.portFilter = e.target.value;
      renderPorts();
    }
  });

  container.addEventListener('submit', (e) => {
    if (e.target.dataset.el === 'http-form') {
      e.preventDefault();
      sendHttp();
    }
  });

  container.addEventListener('click', async (e) => {
    const t = e.target.closest('button, a');
    if (!t || !container.contains(t)) return;
    const tab = t.dataset.tab;
    if (tab) {
      st.tab = tab;
      remember('neximus.tools.tab', tab);
      return refreshTab(true);
    }
    if (t.dataset.rtab) return (readHttpForm(), (st.http.respTab = t.dataset.rtab), renderHttp());
    if (t.dataset.qtab) return (readHttpForm(), (st.http.reqTab = t.dataset.qtab), renderHttp());
    if (t.dataset.copyUrl) return copyText(t.dataset.copyUrl, 'URL copied');
    if (t.dataset.proc) return showProcess(t.dataset.proc);
    if (t.dataset.stop) return stopProcess(t.dataset.stop, t.dataset.name, t.dataset.port);
    if (t.dataset.task !== undefined) {
      const x = st.tasks.tasks[Number(t.dataset.task)];
      return runTask({ name: x.name, command: x.command, source: x.source });
    }
    if (t.dataset.show) {
      st.shownRun = t.dataset.show;
      return renderTasks();
    }
    if (t.dataset.again) {
      try {
        const r = await api('POST', `/api/tools/runs/${encodeURIComponent(t.dataset.again)}/again`);
        st.shownRun = r.id;
        return loadTasks();
      } catch (err) {
        return fail(err);
      }
    }
    if (t.dataset.eye) {
      st.revealed.has(t.dataset.eye) ? st.revealed.delete(t.dataset.eye) : st.revealed.add(t.dataset.eye);
      return renderEnv();
    }
    if (t.dataset.copyval) return copyText(st.env.entries.find((x) => x.key === t.dataset.copyval)?.value ?? '', 'Value copied');
    if (t.dataset.edit) {
      const x = st.env.entries.find((y) => y.key === t.dataset.edit);
      const r = await kvDialog(`Edit ${x.key}`, x.key, x.value);
      if (r) envSet(r.key, r.value, x.key, true);
      return;
    }
    if (t.dataset.tovault) {
      const x = st.env.entries.find((y) => y.key === t.dataset.tovault);
      try {
        await api('POST', '/api/tools/vault', { folder: st.folder, key: x.key, value: x.value });
        toast(`${x.key} is in the vault`, 'ok');
        await loadEnv();
      } catch (err) {
        fail(err);
      }
      return;
    }
    if (t.dataset.del) {
      if (!(await confirmBox('Delete the key', `Delete ${t.dataset.del} from ${st.envFile}?`, { ok: 'Delete', danger: true }))) return;
      try {
        await api('POST', '/api/tools/env/delete', { folder: st.folder, file: st.envFile, key: t.dataset.del });
        await loadEnv();
      } catch (err) {
        fail(err);
      }
      return;
    }
    if (t.dataset.veye) {
      const id = t.dataset.veye;
      if (st.vaultShown.has(id)) st.vaultShown.delete(id);
      else {
        try {
          st.vaultShown.set(id, await vaultReveal(id));
        } catch (err) {
          return fail(err);
        }
      }
      return renderEnv();
    }
    if (t.dataset.vcopy) {
      try {
        return copyText(await vaultReveal(t.dataset.vcopy), 'Value copied');
      } catch (err) {
        return fail(err);
      }
    }
    if (t.dataset.vedit) {
      try {
        const value = await vaultReveal(t.dataset.vedit);
        const r = await kvDialog(`Edit ${t.dataset.key}`, t.dataset.key, value);
        if (!r) return;
        await api('POST', '/api/tools/vault', { folder: st.folder, key: r.key, value: r.value, id: t.dataset.vedit });
        st.vaultShown.delete(t.dataset.vedit);
        await loadEnv();
      } catch (err) {
        fail(err);
      }
      return;
    }
    if (t.dataset.vdel) {
      if (!(await confirmBox('Delete the secret', `Delete ${t.dataset.key} from the vault?`, { ok: 'Delete', danger: true }))) return;
      try {
        await api('DELETE', `/api/tools/vault/${encodeURIComponent(t.dataset.vdel)}`);
        await loadEnv();
      } catch (err) {
        fail(err);
      }
      return;
    }
    const act = t.dataset.act;
    if (!act) return;
    e.preventDefault();
    try {
      if (act === 'refresh') {
        await busyButton(t, '…', async () => {
          await loadProjects();
          st.tasks = null;
          await refreshTab(true);
        });
      } else if (act === 'choose') {
        const f = await pickFolder(st.folder || st.home, 'Choose a project folder');
        if (f) setFolder(f, true);
      } else if (act === 'custom') {
        const cmd = await askText('Run a command', `In ${st.folder}, in your login shell`, '', { placeholder: 'npm run dev' });
        if (cmd?.trim()) runTask({ command: cmd.trim() });
      } else if (act === 'runs-clear') {
        if (await confirmBox('Clear the runs', 'Forget the runs of this project?', { ok: 'Clear' })) {
          await api('POST', '/api/tools/runs/clear', { folder: st.folder });
          await loadTasks();
        }
      } else if (act === 'run-stop') {
        await api('POST', `/api/tools/runs/${encodeURIComponent(st.shownRun)}/stop`);
        setTimeout(() => loadTasks().catch(() => {}), 500);
      } else if (act === 'run-again') {
        const r = await api('POST', `/api/tools/runs/${encodeURIComponent(st.shownRun)}/again`);
        st.shownRun = r.id;
        await loadTasks();
      } else if (act === 'run-copy') {
        const r = await api('GET', `/api/tools/runs/${encodeURIComponent(st.shownRun)}/output`);
        copyText(r.text, 'Output copied');
      } else if (act === 'http-new') {
        st.http.current = null;
        st.http.form = emptyRequest();
        st.http.resp = null;
        renderHttp();
      } else if (act === 'http-save') {
        const f = readHttpForm();
        const doc = await api('POST', '/api/tools/http', { folder: st.folder, ...f, id: st.http.current ?? '' });
        st.http.current = doc.id;
        toast(`Saved ${doc.name}`, 'ok');
        await loadHttp(true);
      } else if (act === 'http-delete') {
        const name = st.http.requests.find((d) => d.id === st.http.current)?.name ?? '';
        if (!(await confirmBox('Delete the request', `Delete the saved request ${name}?`, { ok: 'Delete', danger: true }))) return;
        await api('DELETE', `/api/tools/http/${encodeURIComponent(st.http.current)}`);
        st.http.current = null;
        st.http.form = emptyRequest();
        await loadHttp(true);
      } else if (act === 'http-curl') {
        const r = await api('POST', '/api/tools/http/curl', { folder: st.folder, ...readHttpForm() });
        copyText(r.curl, r.missing.length ? `Copied (no value for ${r.missing.join(', ')})` : 'curl command copied');
      } else if (act === 'http-send') {
        await sendHttp();
      } else if (act === 'copy-body') {
        copyText(st.http.resp?.body ?? '', 'Body copied');
      } else if (act === 'env-add') {
        const r = await kvDialog('Add a key', '', '', 'Saved in the .env file shown; comments and order stay.');
        if (r) envSet(r.key, r.value);
      } else if (act === 'env-reveal') {
        st.revealAll = !st.revealAll;
        renderEnv();
      } else if (act === 'env-new') {
        const files = st.env?.files ?? [];
        const suggest = !files.includes('.env') ? '.env' : !files.includes('.env.local') ? '.env.local' : '.env.development';
        const name = await askText('New .env file', `In ${st.folder}`, suggest);
        if (!name) return;
        const r = await api('POST', '/api/tools/env/new-file', { folder: st.folder, name });
        st.envFile = r.file;
        await loadEnv();
      } else if (act === 'env-ignore') {
        if (await confirmBox('.gitignore', `Add ${st.envFile} to ${st.folder}/.gitignore?`, { ok: 'Add' })) {
          await api('POST', '/api/tools/env/gitignore', { folder: st.folder, file: st.envFile });
          toast(`${st.envFile} added to .gitignore`, 'ok');
          await loadEnv();
        }
      } else if (act === 'env-download') {
        await fetchDownload(`/api/tools/env/download?folder=${encodeURIComponent(st.folder)}&file=${encodeURIComponent(st.envFile)}`);
      } else if (act === 'vault-add') {
        const r = await kvDialog('Add a secret', '', '', 'Kept encrypted by Neximus (not in the project).');
        if (!r) return;
        await api('POST', '/api/tools/vault', { folder: st.folder, key: r.key, value: r.value });
        await loadEnv();
      }
    } catch (err) {
      fail(err);
    }
  });

  // ports every 10 s, the runs every 2 s while one runs (the desktop view's timers)
  every(10000, () => loadPorts(), () => st.visible && st.tab === 'ports' && !container.querySelector('dialog[open]'));
  every(2000, () => loadTasks(), () => st.visible && st.tab === 'tasks' && (st.tasks?.live?.length ?? 0) > 0);

  return {
    async show() {
      st.visible = true;
      try {
        await loadProjects();
        await refreshTab(true);
      } catch (err) {
        fail(err);
      }
    },
    hide() {
      st.visible = false;
    },
  };
}

function recall(key, fallback) {
  try {
    return localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
}

function remember(key, value) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // not remembered
  }
}
