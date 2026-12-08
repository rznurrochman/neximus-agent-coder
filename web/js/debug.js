// The Debug menu (the native app's src/debug/view/, ui/debug.xml) in the web: a debugger on the server speaking the
// Debug Adapter Protocol (gdb, lldb-dap, debugpy, delve, js-debug) with the launch configurations of VS Code
// (.vscode/launch.json), the breakpoints and watches of each project, threads, call stack, variables, a console
// with evaluation, and the terminal of a program the adapter runs there. The session runs on the server
// (/api/debug/*); this page polls its state.
import { confirmAction, el, enc, esc, get, mountTerm, openDialog, pickFolder, post, put, recall, remember, shown, toast } from './devkit.js';

const SIDE = ['Variables', 'Watch', 'Stack', 'Breakpoints'];
const KIND_CLASS = { 0: 'out', 1: 'err', 2: 'info', 3: 'imp', 6: 'nx', 7: 'bad' };

let root = null;
let folder = '';
let proj = null; // { configs, breakpoints, watches, lastConfig, adapters, suggested, templates }
let sess = null;
let seq = 0;
let version = -1;
let side = recall('neximus.debugSide') || 'Variables';
let src = { path: '', text: '', lines: [], current: null };
let timer = 0;
let term = null;
const openVars = new Set();

const $ = (s) => root.querySelector(s);

export function renderDebug(container) {
  if (root !== container) {
    root = container;
    build();
  }
  loadProjects();
  poll();
}

function build() {
  root.classList.add('db-page');
  root.innerHTML = `
    <div class="nx-tabs db-pages" id="db-pages"><button type="button" data-p="dbg" class="active">Debugger</button><button type="button" data-p="logs">Logs</button></div>
    <div class="nx-bar db-top">
      <select id="db-project" class="db-proj" title="The project: the folders of the agents, or one you chose"></select><button class="btn small" type="button" id="db-pick" title="Choose another folder">Folder...</button>
      <select id="db-config" class="db-cfg" title="Launch configuration (.vscode/launch.json of the project)"></select><button class="btn small" type="button" id="db-cfgmenu" title="Configurations: new, edit launch.json">⚙</button>
      <button class="btn small primary" type="button" id="db-start">▶ Start</button>
      <span class="db-controls" id="db-controls">
        <button class="btn small" type="button" data-c="continue" title="Continue">▶</button><button class="btn small" type="button" data-c="pause" title="Pause">❚❚</button>
        <button class="btn small" type="button" data-c="next" title="Step over">Over</button><button class="btn small" type="button" data-c="stepIn" title="Step into">Into</button><button class="btn small" type="button" data-c="stepOut" title="Step out">Out</button>
        <button class="btn small" type="button" data-c="restart" title="Restart">↻</button><button class="btn small danger" type="button" data-c="stop" title="Stop">■</button>
      </span>
      <span class="db-status" id="db-status">Not running</span>
    </div>
    <p class="db-hint warn" id="db-hint" hidden></p>
    <div class="db-main">
      <section class="db-src">
        <div class="nx-row db-srcbar"><input id="db-file" class="ac-grow" placeholder="A file of the project (src/main.c) or a full path" spellcheck="false" /><button class="btn tiny" type="button" id="db-open">Open</button><span class="muted" id="db-srcinfo">Click a line number to set or clear a breakpoint · right click for a condition</span></div>
        <div class="db-lines" id="db-lines"><p class="nx-empty">No file open</p></div>
      </section>
      <aside class="db-side">
        <div class="nx-tabs" id="db-sidetabs">${SIDE.map((t) => `<button type="button" data-s="${t}">${t}</button>`).join('')}</div>
        <div class="db-sidebody" id="db-sidebody"></div>
      </aside>
    </div>
    <div class="db-bottom">
      <div class="nx-tabs" id="db-btabs"><button type="button" data-b="console" class="active">Console</button><button type="button" data-b="term">Terminal</button><span class="spacer"></span><button class="btn tiny" type="button" id="db-copy">Copy</button><button class="btn tiny" type="button" id="db-clear">Clear</button></div>
      <div class="db-console" id="db-console"></div>
      <div class="db-term" id="db-term" hidden></div>
      <input id="db-repl" class="db-repl" placeholder="Evaluate in the selected frame (Enter)" spellcheck="false" />
    </div>
    <div class="db-logs" id="db-logs" hidden></div>`;
  $('#db-pages').addEventListener('click', (e) => {
    const p = e.target.closest('[data-p]')?.dataset.p;
    if (!p) return;
    for (const b of $('#db-pages').children) b.classList.toggle('active', b.dataset.p === p);
    root.dataset.page = p;
    $('#db-logs').hidden = p !== 'logs';
    if (p === 'logs') buildLogs($('#db-logs'));
  });
  $('#db-project').addEventListener('change', (e) => (e.target.value === '\u0000pick' ? choose() : setFolder(e.target.value)));
  $('#db-pick').addEventListener('click', choose);
  $('#db-start').addEventListener('click', () => start());
  $('#db-cfgmenu').addEventListener('click', configMenu);
  $('#db-controls').addEventListener('click', async (e) => {
    const c = e.target.closest('[data-c]')?.dataset.c;
    if (!c) return;
    try {
      await post('/api/debug/control', { cmd: c });
      poll(true);
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  $('#db-sidetabs').addEventListener('click', (e) => {
    const t = e.target.closest('[data-s]')?.dataset.s;
    if (!t) return;
    side = t;
    remember('neximus.debugSide', t);
    drawSide();
  });
  $('#db-btabs').addEventListener('click', async (e) => {
    const b = e.target.closest('[data-b]')?.dataset.b;
    if (!b) return;
    for (const x of $('#db-btabs').querySelectorAll('[data-b]')) x.classList.toggle('active', x.dataset.b === b);
    $('#db-console').hidden = b !== 'console';
    $('#db-repl').hidden = b !== 'console';
    $('#db-term').hidden = b !== 'term';
    if (b === 'term') {
      term ??= await mountTerm($('#db-term'), 'debug');
      term.fit();
      term.focus();
    }
  });
  $('#db-copy').addEventListener('click', () => navigator.clipboard?.writeText($('#db-console').innerText).then(() => toast('Copied')));
  $('#db-clear').addEventListener('click', () => ($('#db-console').innerHTML = ''));
  $('#db-repl').addEventListener('keydown', async (e) => {
    if (e.key !== 'Enter' || !e.target.value.trim()) return;
    const expr = e.target.value.trim();
    e.target.value = '';
    addLine(2, `> ${expr}`);
    try {
      const r = await post('/api/debug/evaluate', { expr, context: 'repl' });
      addLine(r.error ? 7 : 0, r.error ?? String(r.result ?? ''));
    } catch (err) {
      addLine(7, err.message);
    }
  });
  $('#db-file').addEventListener('keydown', (e) => e.key === 'Enter' && openTyped());
  $('#db-open').addEventListener('click', openTyped);
  $('#db-lines').addEventListener('click', (e) => {
    const g = e.target.closest('[data-g]');
    if (g) toggleBp(Number(g.dataset.g));
  });
  $('#db-lines').addEventListener('contextmenu', (e) => {
    const g = e.target.closest('[data-l]');
    if (!g) return;
    e.preventDefault();
    bpDialog(Number(g.dataset.l));
  });
  $('#db-sidebody').addEventListener('click', onSideClick);
  $('#db-sidebody').addEventListener('dblclick', onSideDblClick);
  drawSide();
}

// ---------- projects and configurations ----------

async function loadProjects() {
  let r;
  try {
    r = await get('/api/debug/projects');
  } catch (err) {
    return toast(err.message, 'error');
  }
  if (!folder) folder = r.current || r.projects[0]?.folder || '';
  const list = r.projects.some((p) => p.folder === folder) || !folder ? r.projects : [...r.projects, { folder, label: folder }];
  $('#db-project').innerHTML = `${list.map((p) => `<option value="${esc(p.folder)}"${p.folder === folder ? ' selected' : ''}>${esc(p.label)}</option>`).join('')}<option value="\u0000pick">Choose a folder...</option>`;
  if (folder) loadProject();
}

async function choose() {
  const f = await pickFolder(folder);
  if (f) setFolder(f);
  else $('#db-project').value = folder;
}

async function setFolder(f) {
  try {
    await post('/api/debug/folder', { folder: f });
  } catch (err) {
    return toast(err.message, 'error');
  }
  folder = f;
  src = { path: '', text: '', lines: [], current: null };
  drawSource();
  loadProjects();
}

async function loadProject() {
  try {
    proj = await get(`/api/debug/project?folder=${enc(folder)}&file=${enc(src.path)}`);
  } catch (err) {
    proj = null;
    return toast(err.message, 'error');
  }
  const list = proj.configs.length ? proj.configs : proj.suggested;
  $('#db-config').innerHTML = list.length ? list.map((c, i) => `<option value="${i}"${c.name === proj.lastConfig ? ' selected' : ''}>${esc(c.name)}${proj.configs.length ? '' : ' (suggested)'}</option>`).join('') : '<option value="">No configuration: ⚙ › New</option>';
  const hint = $('#db-hint');
  hint.hidden = !proj.launchError;
  hint.textContent = proj.launchError ? `launch.json: ${proj.launchError}` : '';
  drawSource();
  drawSide();
}

function pickedConfig() {
  const list = proj?.configs.length ? proj.configs : (proj?.suggested ?? []);
  return list[Number($('#db-config').value)] ?? null;
}

async function start(extra = {}) {
  const cfg = pickedConfig();
  if (!cfg) return toast('No launch configuration: make one with ⚙ › New configuration.', 'warn');
  const body = { folder, file: src.path, line: src.current ?? 0, ...(proj.configs.length ? { name: cfg.name } : { config: cfg }), ...extra };
  try {
    const r = await post('/api/debug/start', body);
    if (r.pickProcess) {
      const pid = await pickProcess();
      if (pid) start({ ...extra, pid });
      return;
    }
    $('#db-hint').hidden = true;
    poll(true);
  } catch (err) {
    const hint = $('#db-hint');
    hint.hidden = false;
    hint.textContent = err.message;
  }
}

async function pickProcess() {
  const list = await get('/api/debug/processes');
  return openDialog({
    title: 'Attach to a process',
    width: 'mid',
    html: `<input name="q" placeholder="Filter" spellcheck="false" /><div class="nx-dirlist" data-list>${list.map((p) => `<button type="button" class="nx-item" data-pid="${p.pid}"><span><b>${p.pid}</b> ${esc(p.cmd)}</span></button>`).join('')}</div>`,
    buttons: [],
    setup: (d) => {
      d.querySelector('[name=q]').addEventListener('input', (e) => {
        const q = e.target.value.toLowerCase();
        for (const b of d.querySelectorAll('[data-pid]')) b.hidden = !b.textContent.toLowerCase().includes(q);
      });
      d.querySelector('[data-list]').addEventListener('click', (e) => {
        const b = e.target.closest('[data-pid]');
        if (b) {
          d.dataset.pid = b.dataset.pid;
          d.querySelector('form').requestSubmit();
        }
      });
    },
    submit: (_v, d) => (d.dataset.pid ? Number(d.dataset.pid) : false),
  });
}

function configMenu(e) {
  const r = e.target.getBoundingClientRect();
  import('./devkit.js').then(({ contextMenu }) =>
    contextMenu(r.left, r.bottom, [
      { label: 'New configuration...', run: newConfig },
      { label: 'Edit launch.json...', run: editLaunch },
      { label: 'Attach to a process...', run: () => attach() },
      { label: 'Reload launch.json', run: loadProject },
      '-',
      { label: 'Debuggers on the server...', run: adaptersDialog },
    ]),
  );
}

async function newConfig() {
  const options = [...(proj?.suggested ?? []).map((c) => ({ label: `Suggested: ${c.name}`, config: c })), ...(proj?.templates ?? [])];
  const r = await openDialog({
    title: 'New configuration',
    width: 'mid',
    html: `<label class="field"><span>Start from</span><select name="t">${options.map((o, i) => `<option value="${i}">${esc(o.label)}</option>`).join('')}</select></label><label class="field"><span>The configuration (JSON; \${workspaceFolder}, \${file}... are filled in)</span><textarea name="c" rows="12" class="ac-textarea" spellcheck="false"></textarea></label>`,
    buttons: [{ label: 'Add to launch.json', value: 'ok', kind: 'primary' }],
    setup: (d) => {
      const fill = () => (d.querySelector('[name=c]').value = JSON.stringify(options[Number(d.querySelector('[name=t]').value)]?.config ?? {}, null, 2));
      d.querySelector('[name=t]').addEventListener('change', fill);
      fill();
    },
    submit: async (_v, d) => {
      let cfg;
      try {
        cfg = JSON.parse(d.querySelector('[name=c]').value);
      } catch (err) {
        throw new Error(`Not JSON: ${err.message}`);
      }
      await put('/api/debug/launch', { folder, config: cfg, index: null });
      return cfg.name;
    },
  });
  if (r) {
    await loadProject();
    toast(`Added ${r}`);
  }
}

async function editLaunch() {
  const l = await get(`/api/debug/launch?folder=${enc(folder)}`);
  const ok = await openDialog({
    title: 'launch.json',
    width: 'wide',
    html: `<p class="muted"><code>${esc(l.path)}</code> (comments and trailing commas are fine)</p><textarea name="t" rows="20" class="ac-textarea" spellcheck="false">${esc(l.text || '{\n  "version": "0.2.0",\n  "configurations": []\n}\n')}</textarea>`,
    buttons: [{ label: 'Save', value: 'ok', kind: 'primary' }],
    submit: (_v, d) => put('/api/debug/launch', { folder, text: d.querySelector('textarea').value }),
  });
  if (ok) loadProject();
}

async function attach() {
  const pid = await pickProcess();
  if (!pid) return;
  const adapter = await openDialog({
    title: 'Attach with',
    html: '<select name="a"><option value="cppdbg">gdb</option><option value="lldb">lldb</option><option value="go">delve</option><option value="debugpy">debugpy</option><option value="node">Node</option></select>',
    buttons: [{ label: 'Attach', value: 'ok', kind: 'primary' }],
    submit: (_v, d) => d.querySelector('select').value,
  });
  if (!adapter) return;
  const config = { name: `Attach to ${pid}`, type: adapter, request: 'attach', processId: pid };
  try {
    await post('/api/debug/start', { folder, config, file: src.path });
    poll(true);
  } catch (err) {
    toast(err.message, 'error');
  }
}

function adaptersDialog() {
  openDialog({ title: 'Debuggers', width: 'mid', html: `<table class="nx-table">${(proj?.adapters ?? []).map((a) => `<tr><td>${esc(a.label)}</td><td class="${a.ok ? 'good' : 'muted'}">${esc(a.detail)}</td></tr>`).join('')}</table>`, buttons: [], cancelLabel: 'Close' });
}

// ---------- the source pane ----------

function openTyped() {
  const v = $('#db-file').value.trim();
  if (v) openSource(v.startsWith('/') ? v : `${folder}/${v}`);
}

async function openSource(path, line = null) {
  if (path !== src.path) {
    try {
      const r = await get(`/api/debug/source?path=${enc(path)}`);
      src = { path, text: r.text, lines: r.text.split('\n'), current: null };
    } catch (err) {
      return toast(err.message, 'error');
    }
  }
  src.current = line;
  $('#db-file').value = path.startsWith(`${folder}/`) ? path.slice(folder.length + 1) : path;
  drawSource();
  if (line) $('#db-lines').querySelector(`[data-l="${line}"]`)?.scrollIntoView({ block: 'center' });
}

function drawSource() {
  const box = $('#db-lines');
  if (!src.path) {
    box.innerHTML = '<p class="nx-empty">No file open. Type a file of the project above, or start a session: the file of the frame opens here.</p>';
    return;
  }
  const bps = new Map((proj?.breakpoints ?? []).filter((b) => b.path === src.path).map((b) => [b.line, b]));
  const verified = sess?.verified ?? {};
  const max = Math.min(src.lines.length, 20000);
  let html = '';
  for (let i = 1; i <= max; i++) {
    const b = bps.get(i);
    const v = verified[`${src.path}:${i}`];
    const cls = b ? (!b.enabled ? 'off' : v && !v.ok ? 'unverified' : b.condition || b.log || b.hit ? 'cond' : 'on') : '';
    html += `<div class="db-line${src.current === i ? ' current' : ''}" data-l="${i}"><span class="db-gut" data-g="${i}" title="${esc(v?.message || (b ? 'Breakpoint (click: remove · right click: condition)' : 'Click: breakpoint'))}"><i class="db-bp ${cls}"></i>${i}</span><code>${esc(src.lines[i - 1]) || ' '}</code></div>`;
  }
  if (src.lines.length > max) html += `<p class="muted">... ${src.lines.length - max} more lines not shown</p>`;
  box.innerHTML = html;
}

async function toggleBp(line) {
  try {
    await post('/api/debug/bps', { folder, act: 'toggle', path: src.path, line });
    await refreshBps();
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function refreshBps() {
  const p = await get(`/api/debug/project?folder=${enc(folder)}&file=${enc(src.path)}`);
  if (proj) {
    proj.breakpoints = p.breakpoints;
    proj.watches = p.watches;
  }
  drawSource();
  if (side === 'Breakpoints') drawSide();
}

async function bpDialog(line, path = src.path) {
  const b = proj?.breakpoints.find((x) => x.path === path && x.line === line) ?? { condition: '', hit: '', log: '', enabled: true };
  const r = await openDialog({
    title: `Breakpoint at line ${line}`,
    html: `<label class="field"><span>Condition (stops when true)</span><input name="condition" value="${esc(b.condition)}" spellcheck="false" /></label><label class="field"><span>Hit count (stops at the Nth time)</span><input name="hit" value="${esc(b.hit)}" spellcheck="false" /></label><label class="field"><span>Log message (logs instead of stopping; {expr} is evaluated)</span><input name="log" value="${esc(b.log)}" spellcheck="false" /></label><label class="check"><input type="checkbox" name="enabled"${b.enabled ? ' checked' : ''} /> Enabled</label>`,
    buttons: [{ label: 'Save', value: 'ok', kind: 'primary' }, { label: 'Remove', value: 'remove', kind: 'danger' }],
    submit: (v, d) => (v === 'remove' ? post('/api/debug/bps', { folder, act: 'remove', path, line }) : post('/api/debug/bps', { folder, act: 'set', path, line, condition: d.querySelector('[name=condition]').value, hit: d.querySelector('[name=hit]').value, log: d.querySelector('[name=log]').value, enabled: d.querySelector('[name=enabled]').checked })),
  });
  if (r) refreshBps();
}

// ---------- polling the session ----------

function addLine(kind, text) {
  const box = $('#db-console');
  const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
  box.append(el(`<div class="db-cl ${KIND_CLASS[kind] ?? ''}">${esc(text)}</div>`));
  while (box.childElementCount > 5000) box.firstElementChild.remove();
  if (atEnd) box.scrollTop = box.scrollHeight;
}

async function poll(now = false) {
  clearTimeout(timer);
  if (!root || !shown(root)) {
    timer = setTimeout(poll, 1500);
    return;
  }
  let r;
  try {
    r = await get(`/api/debug/state?since=${seq}`);
  } catch {
    timer = setTimeout(poll, 2000);
    return;
  }
  for (const [, kind, text] of r.console) addLine(kind, text);
  seq = r.seq;
  const was = sess;
  sess = r.session;
  if (r.version !== version) {
    version = r.version;
    onState(was);
  }
  timer = setTimeout(poll, sess ? 400 : 1500);
  if (now) return;
}

function onState(was) {
  const s = sess;
  $('#db-status').textContent = s ? s.status : 'Not running';
  $('#db-status').className = `db-status ${s?.state === 'stopped' ? 'warn' : s ? 'good' : ''}`;
  const stopped = s?.state === 'stopped';
  for (const b of $('#db-controls').querySelectorAll('[data-c]')) {
    const c = b.dataset.c;
    b.disabled = !s || (['continue', 'next', 'stepIn', 'stepOut'].includes(c) && !stopped) || (c === 'pause' && s.state !== 'running') || (c === 'restart' && s.state === 'starting');
  }
  $('#db-start').disabled = !!s;
  if (stopped) {
    const f = s.frames[s.frame];
    if (f?.path) openSource(f.path, f.line);
    else drawSource();
  } else {
    if (src.current != null) {
      src.current = null;
      drawSource();
    } else if (was?.verified !== s?.verified) drawSource();
  }
  if (!s && was) refreshBps();
  drawSide();
}

// ---------- the side: variables, watch, stack, breakpoints ----------

function drawSide() {
  for (const b of $('#db-sidetabs').querySelectorAll('[data-s]')) b.classList.toggle('active', b.dataset.s === side);
  const body = $('#db-sidebody');
  const stopped = sess?.state === 'stopped';
  if (side === 'Variables') {
    if (!stopped) {
      body.innerHTML = `<p class="muted db-pad">${sess ? 'The variables show while the program is paused.' : 'Start a session.'}</p>`;
      return;
    }
    body.innerHTML = '<div class="db-vars" data-vars><p class="muted db-pad">Loading...</p></div><p class="muted db-pad">Click ▸ to expand · double click a value to change it</p>';
    loadScopes(body.querySelector('[data-vars]'));
  }
  if (side === 'Watch') {
    body.innerHTML = `<div class="nx-row db-pad"><input data-watchin class="ac-grow" placeholder="An expression to watch" spellcheck="false" /><button class="btn tiny" type="button" data-addwatch>+</button></div><div data-watches></div>`;
    body.querySelector('[data-watchin]').addEventListener('keydown', (e) => e.key === 'Enter' && addWatch());
    drawWatches();
  }
  if (side === 'Stack') {
    if (!sess) {
      body.innerHTML = '<p class="muted db-pad">Start a session.</p>';
      return;
    }
    body.innerHTML = `<div class="db-pad"><select data-thread>${sess.threads.map(([id, n]) => `<option value="${id}"${id === sess.thread ? ' selected' : ''}>#${id} ${esc(n)}</option>`).join('')}</select></div>${sess.exception ? `<pre class="nx-pre bad db-exc">${esc(sess.exception)}</pre>` : ''}<div class="db-frames">${sess.frames.map((f, i) => `<button type="button" class="nx-item${i === sess.frame ? ' active' : ''}${f.hint === 'subtle' ? ' dim' : ''}" data-frame="${i}"><span>${esc(f.name)}</span><small>${esc(f.path.split('/').pop())}${f.line ? `:${f.line}` : ''}</small></button>`).join('') || '<p class="muted db-pad">No stack (running).</p>'}</div>`;
    body.querySelector('[data-thread]')?.addEventListener('change', async (e) => {
      await post('/api/debug/frame', { thread: Number(e.target.value) });
      poll(true);
    });
  }
  if (side === 'Breakpoints') {
    const bps = proj?.breakpoints ?? [];
    const filters = sess?.excFilters ?? [];
    body.innerHTML = `<div class="nx-row db-pad"><button class="btn tiny" type="button" data-bpall="1">Enable all</button><button class="btn tiny" type="button" data-bpall="0">Disable all</button><button class="btn tiny danger" type="button" data-bpclear>Remove all</button></div>
      ${filters.length ? `<div class="db-pad"><b>Exceptions</b>${filters.map((f, i) => `<label class="check dt-check"><input type="checkbox" data-exc="${i}"${f.on ? ' checked' : ''} /> ${esc(f.label)}</label>`).join('')}</div>` : ''}
      <div>${bps.map((b) => {
        const v = sess?.verified?.[`${b.path}:${b.line}`];
        return `<div class="db-bprow" data-path="${esc(b.path)}" data-line="${b.line}"><input type="checkbox" data-bpon${b.enabled ? ' checked' : ''} /><button type="button" class="nx-item" data-bpgo><span>${esc(b.path.split('/').pop())}:${b.line}</span><small>${esc(b.condition || b.log || b.hit || (v && !v.ok ? v.message || 'not verified' : ''))}</small></button><button class="ac-more" type="button" data-bpedit title="Condition">✎</button><button class="ac-more" type="button" data-bprm title="Remove">✕</button></div>`;
      }).join('') || '<p class="muted db-pad">No breakpoint: click a line number of the source.</p>'}</div>`;
  }
}

async function loadScopes(box) {
  let r;
  try {
    r = await get('/api/debug/variables');
  } catch (err) {
    box.innerHTML = `<p class="bad db-pad">${esc(err.message)}</p>`;
    return;
  }
  box.innerHTML = '';
  for (const [i, sc] of r.scopes.entries()) {
    const key = sc.name;
    const open = openVars.has(key) || (!openVars.has(`-${key}`) && !sc.expensive && i < 2);
    const node = el(`<div class="db-var scope" data-ref="${sc.ref}" data-key="${esc(key)}"><span class="db-vtw">${sc.ref ? (open ? '▾' : '▸') : ''}</span><b>${esc(sc.name)}</b></div>`);
    const kids = el('<div class="db-kids"></div>');
    box.append(node, kids);
    if (open && sc.ref) loadVars(sc.ref, kids, key, 1);
  }
}

async function loadVars(ref, box, key, depth) {
  box.innerHTML = '<p class="muted db-pad">...</p>';
  let r;
  try {
    r = await get(`/api/debug/variables?ref=${ref}`);
  } catch (err) {
    box.innerHTML = `<p class="bad db-pad">${esc(err.message)}</p>`;
    return;
  }
  box.innerHTML = '';
  for (const v of r.vars) {
    const k = `${key}/${v.name}`;
    const open = v.ref > 0 && openVars.has(k);
    const node = el(`<div class="db-var" style="--d:${depth}" data-ref="${v.ref}" data-key="${esc(k)}" data-container="${ref}" data-name="${esc(v.name)}" data-eval="${esc(v.eval ?? '')}"><span class="db-vtw">${v.ref > 0 ? (open ? '▾' : '▸') : ''}</span><span class="db-vname">${esc(v.name)}</span><code class="db-vval" title="${esc(v.type ?? '')}">${esc(v.value)}</code></div>`);
    const kids = el('<div class="db-kids"></div>');
    box.append(node, kids);
    if (open) loadVars(v.ref, kids, k, depth + 1);
  }
}

async function onSideClick(e) {
  const v = e.target.closest('.db-var');
  if (v && Number(v.dataset.ref) > 0 && !e.target.closest('.db-vval')) {
    const key = v.dataset.key;
    const kids = v.nextElementSibling;
    const open = v.querySelector('.db-vtw').textContent === '▾';
    if (open) {
      openVars.delete(key);
      openVars.add(`-${key}`);
      kids.innerHTML = '';
      v.querySelector('.db-vtw').textContent = '▸';
    } else {
      openVars.add(key);
      openVars.delete(`-${key}`);
      v.querySelector('.db-vtw').textContent = '▾';
      loadVars(Number(v.dataset.ref), kids, key, (Number(getComputedStyle(v).getPropertyValue('--d')) || 0) + 1);
    }
    return;
  }
  const fr = e.target.closest('[data-frame]');
  if (fr) {
    await post('/api/debug/frame', { index: Number(fr.dataset.frame) });
    return poll(true);
  }
  if (e.target.closest('[data-addwatch]')) return addWatch();
  const rw = e.target.closest('[data-rmwatch]');
  if (rw) {
    proj.watches.splice(Number(rw.dataset.rmwatch), 1);
    await put('/api/debug/watches', { folder, watches: proj.watches });
    return drawWatches();
  }
  const all = e.target.closest('[data-bpall]');
  if (all) {
    await post('/api/debug/bps', { folder, act: 'all', enabled: all.dataset.bpall === '1' });
    return refreshBps();
  }
  if (e.target.closest('[data-bpclear]')) {
    if (!(await confirmAction({ title: 'Remove all breakpoints', html: '<p>Remove every breakpoint of this project?</p>', label: 'Remove' }))) return;
    await post('/api/debug/bps', { folder, act: 'clear' });
    return refreshBps();
  }
  const exc = e.target.closest('[data-exc]');
  if (exc) {
    await post('/api/debug/exception-filter', { index: Number(exc.dataset.exc) });
    return poll(true);
  }
  const row = e.target.closest('.db-bprow');
  if (row) {
    const path = row.dataset.path;
    const line = Number(row.dataset.line);
    if (e.target.closest('[data-bpon]')) {
      const b = proj.breakpoints.find((x) => x.path === path && x.line === line);
      await post('/api/debug/bps', { folder, act: 'set', path, line, condition: b.condition, hit: b.hit, log: b.log, enabled: e.target.checked });
      return refreshBps();
    }
    if (e.target.closest('[data-bprm]')) {
      await post('/api/debug/bps', { folder, act: 'remove', path, line });
      return refreshBps();
    }
    if (e.target.closest('[data-bpedit]')) return bpDialog(line, path);
    if (e.target.closest('[data-bpgo]')) return openSource(path, line);
  }
}

async function onSideDblClick(e) {
  const v = e.target.closest('.db-var:not(.scope)');
  if (!v || !e.target.closest('.db-vval')) return;
  const cur = v.querySelector('.db-vval').textContent;
  const value = await openDialog({ title: `Set ${v.dataset.name}`, html: `<input name="v" value="${esc(cur)}" spellcheck="false" />`, buttons: [{ label: 'Set', value: 'ok', kind: 'primary' }], submit: (_x, d) => d.querySelector('input').value });
  if (value == null) return;
  try {
    await post('/api/debug/setvar', { container: Number(v.dataset.container), name: v.dataset.name, eval: v.dataset.eval, value });
    poll(true);
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function addWatch() {
  const inp = root.querySelector('[data-watchin]');
  const expr = inp?.value.trim();
  if (!expr || !proj) return;
  proj.watches.push(expr);
  inp.value = '';
  await put('/api/debug/watches', { folder, watches: proj.watches });
  drawWatches();
}

async function drawWatches() {
  const box = root.querySelector('[data-watches]');
  if (!box) return;
  const list = proj?.watches ?? [];
  box.innerHTML = list.map((w, i) => `<div class="db-watch"><code>${esc(w)}</code><span data-wv="${i}" class="muted">${sess?.state === 'stopped' ? '...' : 'not paused'}</span><button class="ac-more" type="button" data-rmwatch="${i}" title="Remove">✕</button></div>`).join('') || '<p class="muted db-pad">No watch.</p>';
  if (sess?.state !== 'stopped') return;
  for (const [i, w] of list.entries()) {
    post('/api/debug/evaluate', { expr: w, context: 'watch' })
      .then((r) => {
        const s = box.querySelector(`[data-wv="${i}"]`);
        if (s) {
          s.textContent = r.error ?? String(r.result ?? '');
          s.className = r.error ? 'bad' : '';
        }
      })
      .catch(() => {});
  }
}

// ---------- the log viewer: files, the journal, containers, agents, commands followed on the server ----------

const LEVELS = ['ERROR', 'WARN', 'INFO', 'DEBUG', 'OTHER'];
let logState = null;

function buildLogs(box) {
  if (logState) return pollLogs();
  logState = { entries: [], next: 0, sources: [], timer: 0, paused: false, levels: new Set(LEVELS), hidden: new Set() };
  box.innerHTML = `
    <div class="nx-bar"><button class="btn small primary" type="button" data-addsrc>+ Source</button>
      ${LEVELS.slice(0, 4).map((l) => `<label class="check dt-check"><input type="checkbox" data-lv="${l}" checked /> ${l[0]}${l.slice(1).toLowerCase()}</label>`).join('')}
      <input data-q placeholder="Filter" spellcheck="false" style="width:160px" /><label class="check dt-check"><input type="checkbox" data-re /> Regex</label><label class="check dt-check"><input type="checkbox" data-follow checked /> Follow</label>
      <button class="btn small" type="button" data-pause>❚❚ Pause</button><button class="btn small" type="button" data-clear title="Clear the lines">Clear</button><button class="btn small" type="button" data-save title="Save the lines shown">Save</button></div>
    <div class="nx-row db-srcs" data-srcs></div>
    <div class="db-logview" data-view><p class="nx-empty">No source yet. Add one with + Source.</p></div>
    <p class="muted db-pad" data-lstatus></p>`;
  const q = (s) => box.querySelector(s);
  const redraw = () => drawLogs(box);
  box.addEventListener('change', (e) => {
    const lv = e.target.dataset.lv;
    if (lv) {
      if (e.target.checked) logState.levels.add(lv);
      else logState.levels.delete(lv);
    }
    redraw();
  });
  q('[data-q]').addEventListener('input', redraw);
  q('[data-pause]').addEventListener('click', () => {
    logState.paused = !logState.paused;
    q('[data-pause]').textContent = logState.paused ? '▶ Resume' : '❚❚ Pause';
    redraw();
  });
  q('[data-clear]').addEventListener('click', async () => {
    await post('/api/debug/logs/clear');
    logState.entries = [];
    redraw();
  });
  q('[data-save]').addEventListener('click', () => {
    const text = box.querySelector('[data-view]').innerText;
    import('./devkit.js').then(({ saveText }) => saveText('logs.txt', text));
  });
  q('[data-srcs]').addEventListener('click', async (e) => {
    const rm = e.target.closest('[data-rmsrc]')?.dataset.rmsrc;
    if (rm) {
      await fetch(`/api/debug/logs/source/${rm}`, { method: 'DELETE' });
      logState.entries = logState.entries.filter((x) => x[2] !== Number(rm));
      return pollLogs(true);
    }
    const t = e.target.closest('[data-togsrc]')?.dataset.togsrc;
    if (t) {
      const id = Number(t);
      if (logState.hidden.has(id)) logState.hidden.delete(id);
      else logState.hidden.add(id);
      redraw();
    }
  });
  q('[data-addsrc]').addEventListener('click', addSource);
  pollLogs(true);
}

async function addSource() {
  const c = await get('/api/debug/logs/choices').catch(() => ({ containers: [], units: [], userUnits: [], agents: [] }));
  const r = await openDialog({
    title: 'Follow a source',
    width: 'mid',
    html: `<label class="field"><span>Kind</span><select name="kind"><option value="file">A file of the server</option><option value="journal">The journal (systemd)</option><option value="docker">A Docker container</option><option value="agent">An agent's output</option><option value="command">A command</option></select></label>
      <div data-k="file"><label class="field"><span>Path</span><input name="path" placeholder="/var/log/app.log" spellcheck="false" /></label></div>
      <div data-k="journal" hidden><label class="check"><input type="checkbox" name="system" checked /> The system's journal (off: the user's)</label><label class="field"><span>Unit (empty: all)</span><input name="unit" list="db-units" spellcheck="false" /></label><datalist id="db-units">${[...c.units, ...c.userUnits].map((u) => `<option value="${esc(u)}"></option>`).join('')}</datalist></div>
      <div data-k="docker" hidden><label class="field"><span>Container</span><input name="container" list="db-ctrs" spellcheck="false" /></label><datalist id="db-ctrs">${c.containers.map((u) => `<option value="${esc(u)}"></option>`).join('')}</datalist></div>
      <div data-k="agent" hidden><label class="field"><span>Agent</span><select name="agent">${c.agents.map((a) => `<option value="${esc(a.id)}">${esc(a.name)}</option>`).join('')}</select></label></div>
      <div data-k="command" hidden><label class="field"><span>Command (its output is followed)</span><input name="command" placeholder="tail -f build.log" spellcheck="false" /></label></div>`,
    buttons: [{ label: 'Follow', value: 'ok', kind: 'primary' }],
    setup: (d) => {
      const sync = () => {
        const k = d.querySelector('[name=kind]').value;
        for (const x of d.querySelectorAll('[data-k]')) x.hidden = x.dataset.k !== k;
      };
      d.querySelector('[name=kind]').addEventListener('change', sync);
      sync();
    },
    submit: (_v, d) => {
      const f = (n) => d.querySelector(`[name=${n}]`);
      const kind = f('kind').value;
      const body = { kind };
      if (kind === 'file') body.path = f('path').value.trim();
      if (kind === 'journal') Object.assign(body, { system: f('system').checked, unit: f('unit').value.trim() });
      if (kind === 'docker') body.container = f('container').value.trim();
      if (kind === 'agent') Object.assign(body, { id: f('agent').value, name: f('agent').selectedOptions[0]?.textContent ?? '' });
      if (kind === 'command') body.command = f('command').value.trim();
      return post('/api/debug/logs/source', body);
    },
  });
  if (r) pollLogs(true);
}

async function pollLogs(now = false) {
  if (!logState) return;
  clearTimeout(logState.timer);
  const box = $('#db-logs');
  if (box.hidden || !shown(root)) return;
  try {
    const r = await get(`/api/debug/logs?since=${logState.next}`);
    logState.sources = r.sources;
    if (r.entries.length) {
      for (const e of r.entries) e[3] ||= 'OTHER';
      logState.entries.push(...r.entries);
      logState.entries.sort((a, b) => a[1] - b[1] || a[0] - b[0]);
      if (logState.entries.length > 50000) logState.entries.splice(0, logState.entries.length - 50000);
    }
    logState.next = r.next;
    logState.dropped = r.dropped;
    if (r.entries.length || now) drawLogs(box);
    else drawSources(box);
  } catch {
    // tried again
  }
  logState.timer = setTimeout(pollLogs, 800);
}

function drawSources(box) {
  box.querySelector('[data-srcs]').innerHTML = logState.sources.map((s, i) => `<span class="pill db-srcpill${logState.hidden.has(s.id) ? ' off' : ''}" style="--c:${SRC_COLORS[i % SRC_COLORS.length]}" title="${esc(s.detail)}"><button type="button" data-togsrc="${s.id}">${esc(s.label)}</button><button type="button" data-rmsrc="${s.id}" title="Stop following">✕</button></span>`).join('');
}

const SRC_COLORS = ['var(--accent)', 'light-dark(#047857, #34d399)', 'light-dark(#b45309, #fbbf24)', 'light-dark(#6d28d9, #c4b5fd)', 'light-dark(#0e7490, #67e8f9)', 'light-dark(#be123c, #fb7185)'];

function drawLogs(box) {
  drawSources(box);
  if (logState.paused) return;
  const view = box.querySelector('[data-view]');
  const text = box.querySelector('[data-q]').value;
  let re = null;
  if (text && box.querySelector('[data-re]').checked) {
    try {
      re = new RegExp(text, 'i');
    } catch {
      re = null;
    }
  }
  const color = new Map(logState.sources.map((s, i) => [s.id, SRC_COLORS[i % SRC_COLORS.length]]));
  const label = new Map(logState.sources.map((s) => [s.id, s.label]));
  const list = logState.entries.filter((e) => logState.levels.has(e[3]) && !logState.hidden.has(e[2]) && (!text || (re ? re.test(e[4]) : e[4].toLowerCase().includes(text.toLowerCase()))));
  const shownList = list.slice(-3000);
  if (!logState.sources.length && !logState.entries.length) view.innerHTML = '<p class="nx-empty">No source yet. Add one with + Source.</p>';
  else
    view.innerHTML = shownList
      .map((e) => {
        const d = new Date(e[1]);
        const t = `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}:${String(d.getSeconds()).padStart(2, '0')}.${String(d.getMilliseconds()).padStart(3, '0')}`;
        return `<div class="db-log lv-${e[3].toLowerCase()}"><span class="muted">${t}</span><b style="color:${color.get(e[2]) ?? 'var(--muted)'}">${esc(label.get(e[2]) ?? '')}</b><span class="db-lv">${e[3] === 'OTHER' ? '' : e[3]}</span><code>${esc(e[4])}</code></div>`;
      })
      .join('');
  if (box.querySelector('[data-follow]').checked) view.scrollTop = view.scrollHeight;
  box.querySelector('[data-lstatus]').textContent = `${list.length} of ${logState.entries.length} lines${list.length > 3000 ? ' (the last 3000 shown)' : ''}${logState.dropped ? ` · ${logState.dropped} dropped (the buffer keeps 50 000)` : ''}`;
}
