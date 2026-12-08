// The Code menu (the native app's src/views/code.rs, ui/code.xml) in the web: a project's files in CodeMirror
// with the language servers of the server (src/code/lsp.rs: errors and warnings in the text, hover, completion,
// go to definition), and the tabs Search (and replace), Diff, Snippets and Problems.
//
// The language servers run on the server: each file open here is a document of theirs (/api/code/doc/*), its text
// sent as it changes. Ctrl+Space completes, resting the pointer on a name shows what it is, F12 or Ctrl+click goes
// to its definition, Ctrl+S saves.
import { createEditor } from './editor/code-editor.js';
import { renderMarkdown } from './markdown.js';
import { confirmAction, copyText, debounce, downloadUrl, el, enc, esc, followJob, get, openDialog, pickFolder, plural, post, put, recall, remember, req, shown, toast } from './devkit.js';

const TABS = ['Files', 'Search', 'Diff', 'Snippets', 'Problems'];

let root = null;
let folder = '';
let tab = recall('neximus.codeTab') || 'Files';
const expanded = new Set();
const dirCache = new Map(); // rel -> entries
const files = []; // open files: { rel, text, saved, editor, doc, node, diags, server, pollAt }
let activeRel = null;
let searchState = null; // { query, result }

const $ = (s) => root.querySelector(s);

export function renderCode(container) {
  if (root !== container) {
    root = container;
    build();
  }
  loadProjects();
}

function build() {
  root.classList.add('cd-page');
  root.innerHTML = `
    <div class="nx-bar cd-top"><span class="muted">Project</span><select id="cd-project" class="ac-grow"></select><button class="btn small" type="button" id="cd-pick" title="Choose a folder of the server">Folder...</button></div>
    <div class="nx-tabs" id="cd-tabs">${TABS.map((t) => `<button type="button" data-t="${t}">${t}<i data-badge="${t}"></i></button>`).join('')}</div>
    <div class="cd-body" id="cd-body">
      <div class="cd-pane cd-files" data-pane="Files">
        <aside class="cd-tree" id="cd-tree"></aside>
        <section class="cd-editor-wrap">
          <div class="cd-ftabs" id="cd-ftabs"><button class="btn tiny cd-treebtn" type="button" id="cd-treebtn" title="The files">☰ Files</button></div>
          <div class="cd-lspbar" id="cd-lspbar"></div>
          <div class="cd-editors" id="cd-editors"><p class="nx-empty" id="cd-noedit"><b>No file open</b>Pick a file on the left. Its language server checks it as you type: Ctrl+Space completes, resting the pointer on a name shows what it is, F12 or Ctrl+click goes to its definition, Ctrl+S saves.</p></div>
        </section>
      </div>
      <div class="cd-pane" data-pane="Search" hidden></div>
      <div class="cd-pane" data-pane="Diff" hidden></div>
      <div class="cd-pane" data-pane="Snippets" hidden></div>
      <div class="cd-pane" data-pane="Problems" hidden></div>
    </div>`;
  $('#cd-project').addEventListener('change', (e) => (e.target.value === '\u0000pick' ? choose() : setFolder(e.target.value)));
  $('#cd-pick').addEventListener('click', choose);
  $('#cd-tabs').addEventListener('click', (e) => {
    const t = e.target.closest('[data-t]')?.dataset.t;
    if (t) showTab(t);
  });
  $('#cd-treebtn').addEventListener('click', () => root.toggleAttribute('data-tree-open'));
  $('#cd-tree').addEventListener('click', (e) => {
    const row = e.target.closest('[data-rel]');
    if (!row) return;
    if (row.dataset.dir) {
      if (expanded.has(row.dataset.rel)) expanded.delete(row.dataset.rel);
      else expanded.add(row.dataset.rel);
      drawTree();
    } else {
      root.removeAttribute('data-tree-open');
      openFile(row.dataset.rel);
    }
  });
  $('#cd-ftabs').addEventListener('click', (e) => {
    const x = e.target.closest('[data-close]');
    if (x) return closeFile(x.dataset.close);
    const t = e.target.closest('[data-ftab]');
    if (t) activate(t.dataset.ftab);
  });
  // the documents of the language servers end with the page
  window.addEventListener('pagehide', () => {
    for (const f of files) if (f.doc) navigator.sendBeacon(`/api/code/doc/${enc(f.doc)}/close`);
  });
  window.addEventListener('beforeunload', (e) => {
    if (files.some((f) => f.editor && f.editor.getValue() !== f.saved)) e.preventDefault();
  });
  showTab(tab);
  setInterval(pollDiags, 1500);
}

async function loadProjects() {
  let r;
  try {
    r = await get('/api/code/projects');
  } catch (err) {
    return toast(err.message, 'error');
  }
  const sel = $('#cd-project');
  if (!folder) folder = r.current || r.projects[0]?.folder || '';
  const list = r.projects.some((p) => p.folder === folder) || !folder ? r.projects : [...r.projects, { folder, label: folder }];
  sel.innerHTML = `${list.map((p) => `<option value="${esc(p.folder)}"${p.folder === folder ? ' selected' : ''}>${esc(p.label)}</option>`).join('')}<option value="\u0000pick">Choose a folder...</option>`;
  if (!dirCache.size && folder) refreshTree();
}

async function choose() {
  const f = await pickFolder(folder);
  if (f) setFolder(f);
  else $('#cd-project').value = folder;
}

async function setFolder(f) {
  if (f === folder) return;
  if (files.some((x) => x.editor && x.editor.getValue() !== x.saved) && !(await confirmAction({ title: 'Unsaved changes', html: '<p>Some files have changes that are not saved. Close them anyway?</p>', label: 'Close them' }))) {
    $('#cd-project').value = folder;
    return;
  }
  try {
    await post('/api/code/folder', { folder: f });
  } catch (err) {
    return toast(err.message, 'error');
  }
  for (const x of [...files]) await closeFile(x.rel, true);
  folder = f;
  dirCache.clear();
  expanded.clear();
  searchState = null;
  loadProjects();
  refreshTree();
  for (const p of root.querySelectorAll('.cd-pane[data-pane]:not([data-pane=Files])')) p.innerHTML = '';
  showTab(tab);
}

function showTab(t) {
  tab = TABS.includes(t) ? t : 'Files';
  remember('neximus.codeTab', tab);
  for (const b of $('#cd-tabs').querySelectorAll('[data-t]')) b.classList.toggle('active', b.dataset.t === tab);
  for (const p of $('#cd-body').children) p.hidden = p.dataset.pane !== tab;
  const pane = $(`.cd-pane[data-pane="${tab}"]`);
  if (tab === 'Search' && !pane.childElementCount) buildSearch(pane);
  if (tab === 'Diff' && !pane.childElementCount) buildDiff(pane);
  if (tab === 'Snippets' && !pane.childElementCount) buildSnippets(pane);
  if (tab === 'Problems') buildProblems(pane);
  if (tab === 'Files') active()?.editor?.refresh();
}

// ---------- the file tree ----------

async function loadDir(rel) {
  try {
    dirCache.set(rel, await get(`/api/code/ls?folder=${enc(folder)}&dir=${enc(rel)}`));
  } catch (err) {
    dirCache.set(rel, []);
    toast(err.message, 'error');
  }
}

async function refreshTree() {
  if (!folder) {
    $('#cd-tree').innerHTML = '<p class="muted cd-pad">Choose a project folder.</p>';
    return;
  }
  await loadDir('');
  drawTree();
}

async function drawTree() {
  const rows = [];
  const walk = async (rel, depth) => {
    if (!dirCache.has(rel)) await loadDir(rel);
    for (const e of dirCache.get(rel) ?? []) {
      const open = expanded.has(e.rel);
      rows.push(`<div class="cd-node${e.rel === activeRel ? ' active' : ''}${e.name.startsWith('.') ? ' dim' : ''}" style="--d:${depth}" data-rel="${esc(e.rel)}"${e.dir ? ' data-dir="1"' : ''} title="${esc(e.rel)}"><span class="cd-tw">${e.dir ? (open ? '▾' : '▸') : ''}</span><span class="cd-ico">${e.dir ? '▤' : '·'}</span><span>${esc(e.name)}</span></div>`);
      if (e.dir && open) await walk(e.rel, depth + 1);
    }
  };
  await walk('', 0);
  $('#cd-tree').innerHTML = `<div class="nx-row cd-treehead"><b title="${esc(folder)}">${esc(folder.split('/').pop() || folder)}</b><span class="spacer"></span><button class="btn tiny" type="button" id="cd-reload" title="Read the folders again">↻</button></div>${rows.join('') || '<p class="muted cd-pad">Empty folder.</p>'}`;
  $('#cd-reload').onclick = () => {
    dirCache.clear();
    drawTree();
  };
}

// ---------- open files, with their language server ----------

const active = () => files.find((f) => f.rel === activeRel) ?? null;

// LSP positions (line from 0, UTF-16 character) and CodeMirror offsets
function toOffset(state, line, ch) {
  const n = Math.min(state.doc.lines, Math.max(1, line + 1));
  const l = state.doc.line(n);
  return Math.min(l.to, l.from + Math.max(0, ch));
}
function toPos(state, offset) {
  const l = state.doc.lineAt(offset);
  return { line: l.number - 1, ch: offset - l.from };
}

let cmExtras = null;
async function extras() {
  cmExtras ??= Promise.all([import('@codemirror/lint'), import('@codemirror/view')]).then(([lint, view]) => ({ ...lint, hoverTooltip: view.hoverTooltip }));
  return cmExtras;
}

async function openFile(rel, line = null, ch = 0) {
  showTab('Files');
  let f = files.find((x) => x.rel === rel);
  if (!f) {
    let text;
    try {
      text = (await get(`/api/code/file?folder=${enc(folder)}&rel=${enc(rel)}`)).text;
    } catch (err) {
      return toast(err.message, 'error');
    }
    f = { rel, text, saved: text, editor: null, doc: null, diags: [], server: null };
    files.push(f);
    f.node = el('<div class="cd-ed"></div>');
    $('#cd-editors').append(f.node);
    const x = await extras();
    const hover = x.hoverTooltip(async (view, pos) => {
      if (!f.doc) return null;
      const p = toPos(view.state, pos);
      try {
        const r = await post(`/api/code/doc/${enc(f.doc)}/hover`, p);
        if (!r.markdown?.trim()) return null;
        return { pos, above: true, create: () => ({ dom: el(`<div class="cd-hover md">${renderMarkdown(r.markdown)}</div>`) }) };
      } catch {
        return null;
      }
    }, { hoverTime: 450 });
    const complete = async (context) => {
      if (!f.doc) return null;
      const word = context.matchBefore(/[\w$]*/);
      if (!context.explicit && (!word || word.from === word.to) && !/[.:>]$/.test(context.state.sliceDoc(Math.max(0, context.pos - 1), context.pos))) return null;
      await sendChange(f, true);
      let r;
      try {
        r = await post(`/api/code/doc/${enc(f.doc)}/complete`, toPos(context.state, context.pos));
      } catch {
        return null;
      }
      if (!r.items.length) return null;
      const from = word ? word.from : context.pos;
      const KINDS = { 2: 'method', 3: 'function', 4: 'function', 5: 'property', 6: 'variable', 7: 'class', 8: 'interface', 9: 'namespace', 10: 'property', 13: 'enum', 14: 'keyword', 15: 'text', 21: 'constant', 22: 'type' };
      return {
        from,
        options: r.items.map((it) => {
          const text = it.snippet ? it.insert.replace(/\$\{\d+:([^}]*)\}/g, '$1').replace(/\$\{\d+\}|\$\d+/g, '') : it.insert;
          return { label: String(it.label).trim(), detail: it.detail ?? undefined, type: KINDS[it.kind] ?? 'text', info: it.doc ?? undefined, apply: text, boost: 0 };
        }),
        validFor: r.incomplete ? undefined : /^[\w$]*$/,
      };
    };
    f.editor = await createEditor(f.node, {
      value: text,
      filename: rel,
      statusBar: 'full',
      completion: complete,
      extensions: [x.lintGutter(), hover],
      keys: { F12: () => (definition(f), true) },
      domEvents: {
        mousedown: (e, ed) => {
          if (!(e.ctrlKey || e.metaKey) || e.button !== 0) return false;
          const pos = ed.view.posAtCoords({ x: e.clientX, y: e.clientY });
          if (pos == null) return false;
          e.preventDefault();
          definition(f, pos);
          return true;
        },
      },
      onChange: () => {
        drawTabs();
        f.changed();
      },
      onSave: () => save(f),
    });
    f.changed = debounce(() => sendChange(f), 300);
    try {
      const r = await post('/api/code/doc/open', { folder, rel, text });
      f.doc = r.doc;
      f.server = r.server;
      f.ready = r.ready;
      f.missing = r.missing;
    } catch (err) {
      f.note = err.message;
    }
    f.pollAt = Date.now();
  }
  activate(rel);
  if (line != null) {
    const off = toOffset(f.editor.view.state, line, ch);
    f.editor.select(off);
    f.editor.scrollIntoView(off);
    f.editor.focus();
  }
}

async function sendChange(f, now = false) {
  if (!f.doc || !f.editor) return;
  const text = f.editor.getValue();
  if (text === f.sentText) return;
  f.sentText = text;
  try {
    await post(`/api/code/doc/${enc(f.doc)}/change`, { text });
    f.pollAt = Date.now();
  } catch (err) {
    if (!now) toast(err.message, 'error');
  }
}

function activate(rel) {
  activeRel = rel;
  for (const x of files) x.node.hidden = x.rel !== rel;
  $('#cd-noedit').hidden = !!files.length;
  drawTabs();
  drawLspBar();
  drawTree();
  active()?.editor?.refresh();
}

function drawTabs() {
  const strip = $('#cd-ftabs');
  const btn = $('#cd-treebtn');
  strip.innerHTML = files.map((f) => `<div class="ac-tab${f.rel === activeRel ? ' active' : ''}" data-ftab="${esc(f.rel)}" title="${esc(f.rel)}"><span>${esc(f.rel.split('/').pop())}</span>${f.editor && f.editor.getValue() !== f.saved ? '<i class="ac-dirty" title="Not saved">●</i>' : ''}${f.diags.some((d) => d.severity === 1) ? '<i class="bad">✗</i>' : ''}<button type="button" class="ac-x" data-close="${esc(f.rel)}" title="Close">×</button></div>`).join('');
  strip.prepend(btn);
}

function drawLspBar() {
  const f = active();
  const bar = $('#cd-lspbar');
  if (!f) {
    bar.innerHTML = '';
    return;
  }
  const errs = f.diags.filter((d) => d.severity === 1).length;
  const warns = f.diags.filter((d) => d.severity === 2).length;
  bar.innerHTML = `<code class="muted">${esc(f.rel)}</code><span class="spacer"></span>${f.server ? `<span class="${f.ready ? 'good' : 'muted'}">${esc(f.server)}${f.ready ? '' : ' (starting...)'}</span><span class="${errs ? 'bad' : 'muted'}">${plural(errs, 'error')}</span><span class="${warns ? 'warn' : 'muted'}">${plural(warns, 'warning')}</span>` : f.missing ? `<span class="muted" title="${esc(f.missing.install)}">${esc(f.missing.name)} is not installed on the server: <code>${esc(f.missing.install)}</code></span>` : '<span class="muted">No language server for this kind of file.</span>'}<button class="btn tiny primary" type="button" data-save>Save</button>`;
  bar.querySelector('[data-save]').onclick = () => save(f);
}

async function pollDiags() {
  if (!root || !shown(root) || tab !== 'Files') return;
  const f = active();
  if (!f?.doc || !f.server || Date.now() - (f.pollAt ?? 0) > 60000) return;
  let r;
  try {
    r = await get(`/api/code/doc/${enc(f.doc)}/diags`);
  } catch {
    return;
  }
  f.ready = r.ready;
  const key = JSON.stringify(r.diags);
  if (key === f.diagKey) return drawLspBar();
  f.diagKey = key;
  f.diags = r.diags;
  const x = await extras();
  const state = f.editor.view.state;
  const list = r.diags.map((d) => {
    let from = toOffset(state, d.from[0], d.from[1]);
    let to = toOffset(state, d.to[0], d.to[1]);
    if (to <= from) {
      const w = state.wordAt(from);
      to = w && w.to > from ? w.to : Math.min(state.doc.length, from + 1);
      if (to <= from) from = Math.max(0, from - 1);
    }
    return { from, to, severity: d.severity === 1 ? 'error' : d.severity === 2 ? 'warning' : 'info', message: d.message, source: d.source || undefined };
  });
  f.editor.view.dispatch(x.setDiagnostics(state, list));
  drawLspBar();
  drawTabs();
  const badge = root.querySelector('[data-badge="Problems"]');
  const n = files.reduce((a, y) => a + y.diags.filter((d) => d.severity === 1).length, 0);
  badge.textContent = n ? String(n) : '';
}

async function definition(f, pos) {
  if (!f.doc) return toast('No language server for this file.', 'warn');
  const state = f.editor.view.state;
  await sendChange(f, true);
  let r;
  try {
    r = await post(`/api/code/doc/${enc(f.doc)}/definition`, toPos(state, pos ?? state.selection.main.head));
  } catch (err) {
    return toast(err.message, 'error');
  }
  const loc = r.locations[0];
  if (!loc) return toast('No definition found.', 'warn');
  if (loc.rel) return openFile(loc.rel, loc.line, loc.ch);
  toast(`Defined outside the project: ${loc.path}:${loc.line + 1}`, 'warn');
}

async function save(f) {
  const text = f.editor.getValue();
  try {
    await put('/api/code/file', { folder, rel: f.rel, text, doc: f.doc });
    f.saved = text;
    drawTabs();
    toast(`Saved ${f.rel}`);
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function closeFile(rel, force = false) {
  const f = files.find((x) => x.rel === rel);
  if (!f) return;
  if (!force && f.editor && f.editor.getValue() !== f.saved && !(await confirmAction({ title: 'Close the file?', html: `<p>${esc(rel)} has changes that are not saved.</p>`, label: 'Close without saving' }))) return;
  files.splice(files.indexOf(f), 1);
  if (f.doc) post(`/api/code/doc/${enc(f.doc)}/close`).catch(() => {});
  f.editor?.destroy();
  f.node.remove();
  if (activeRel === rel) activeRel = files.at(-1)?.rel ?? null;
  activate(activeRel);
}

// ---------- search and replace ----------

function buildSearch(pane) {
  pane.innerHTML = `
    <div class="nx-bar"><input data-q class="ac-grow" placeholder="Search the project..." spellcheck="false" /><button class="btn small primary" type="button" data-go>Search</button><button class="btn small danger" type="button" data-stop hidden>Stop</button>
      <label class="check dt-check"><input type="checkbox" data-regex /> Regex</label><label class="check dt-check"><input type="checkbox" data-case /> Match case</label><label class="check dt-check"><input type="checkbox" data-word /> Whole word</label></div>
    <div class="nx-bar"><input data-include placeholder="Files to include: *.rs, src/**" spellcheck="false" style="flex:1 1 160px" /><input data-exclude placeholder="Files to exclude" spellcheck="false" style="flex:1 1 160px" /><input data-with placeholder="Replace with ($1 with Regex)" spellcheck="false" style="flex:1 1 160px" /><button class="btn small" type="button" data-replace>Replace all...</button></div>
    <p class="muted cd-pad" data-status>Search the files of the project (what .gitignore hides is left out).</p>
    <div class="cd-results" data-results></div>`;
  const q = (s) => pane.querySelector(s);
  let job = null;
  const query = () => ({ folder, text: q('[data-q]').value, regex: q('[data-regex]').checked, case: q('[data-case]').checked, word: q('[data-word]').checked, include: q('[data-include]').value, exclude: q('[data-exclude]').value });
  const run = async () => {
    if (job) return;
    const body = query();
    if (!body.text) return;
    q('[data-status]').textContent = 'Searching...';
    q('[data-stop]').hidden = false;
    try {
      const r = await post('/api/code/search', body);
      job = followJob(r.job);
      const end = await job.done;
      if (end.error) throw new Error(end.error);
      searchState = { query: body, result: end.result };
      draw();
    } catch (err) {
      q('[data-status]').textContent = err.message;
    }
    job = null;
    q('[data-stop]').hidden = true;
  };
  const draw = () => {
    const r = searchState?.result;
    if (!r) return;
    q('[data-status]').textContent = `${plural(r.matches, 'match')} in ${plural(r.files.length, 'file')} (${r.scanned} files read)${r.truncated ? ' · stopped at 5000 matches' : ''}${r.stopped ? ' · stopped' : ''}`;
    q('[data-results]').innerHTML = r.files
      .map(
        (f) =>
          `<div class="cd-hitfile"><b>${esc(f.rel)}</b> <span class="muted">${f.hits.length}</span></div>${f.hits
            .slice(0, 200)
            .map((h) => {
              let html = '';
              let at = 0;
              const bytes = new TextEncoder().encode(h.text);
              const dec = new TextDecoder();
              for (const [a, b] of h.spans) {
                html += esc(dec.decode(bytes.slice(at, a))) + `<mark>${esc(dec.decode(bytes.slice(a, b)))}</mark>`;
                at = b;
              }
              html += esc(dec.decode(bytes.slice(at)));
              return `<div class="cd-hit" data-rel="${esc(f.rel)}" data-line="${h.line}"><span class="muted">${h.line}</span><code>${html}</code></div>`;
            })
            .join('')}`,
      )
      .join('');
  };
  q('[data-go]').addEventListener('click', run);
  q('[data-q]').addEventListener('keydown', (e) => e.key === 'Enter' && run());
  q('[data-stop]').addEventListener('click', () => job?.stop());
  q('[data-results]').addEventListener('click', (e) => {
    const h = e.target.closest('[data-line]');
    if (h) openFile(h.dataset.rel, Number(h.dataset.line) - 1, 0);
  });
  q('[data-replace]').addEventListener('click', async () => {
    const r = searchState?.result;
    if (!r?.files.length) return toast('Search first.', 'warn');
    const texts = Object.fromEntries(files.filter((f) => f.editor && r.files.some((x) => x.rel === f.rel)).map((f) => [f.rel, f.editor.getValue()]));
    const body = { ...searchState.query, with: q('[data-with]').value, files: r.files.map((f) => f.rel), texts };
    let p;
    try {
      p = await post('/api/code/replace', { ...body, preview: true });
    } catch (err) {
      return toast(err.message, 'error');
    }
    if (!p.total) return toast('Nothing to replace (the files changed?): search again.', 'warn');
    const preview = p.files.map((f) => `${f.rel}  (${f.count})\n${f.changes.map((c) => `${String(c.line).padStart(6)} − ${c.before}\n${String(c.line).padStart(6)} + ${c.after}`).join('\n')}${f.more ? `\n       ... ${f.more} more lines` : ''}`).join('\n\n');
    const open = Object.keys(texts).length;
    if (!(await confirmAction({ title: `Replace ${plural(p.total, 'match')} in ${plural(p.files.length, 'file')}?`, html: `<p class="muted">${open ? `${open} of these files are open here: they change in the editor (unsaved). ` : ''}The other files are written now.</p><pre class="nx-pre cd-preview">${esc(preview)}</pre>`, label: 'Replace' }))) return;
    try {
      const done = await post('/api/code/replace', { ...body, preview: false });
      for (const [rel, text] of Object.entries(done.texts)) files.find((f) => f.rel === rel)?.editor.setValue(text, { keepPosition: true, resetHistory: false });
      if (done.errors.length) toast(done.errors.join('\n'), 'error');
      else toast(`Replaced ${plural(done.total, 'match')}`);
      for (const f of files.filter((x) => !(x.rel in done.texts) && done.files.some((y) => y.rel === x.rel))) {
        // a file written on disk that is open unchanged here shows its new text
        if (f.editor.getValue() === f.saved) {
          const t = (await get(`/api/code/file?folder=${enc(folder)}&rel=${enc(f.rel)}`)).text;
          f.saved = t;
          f.editor.setValue(t, { keepPosition: true });
        }
      }
      run();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
}

// ---------- diff ----------

function buildDiff(pane) {
  pane.innerHTML = `
    <div class="nx-bar"><select data-mode><option value="git">A file and a git revision</option><option value="files">Two files</option></select>
      <span data-gitbox class="nx-row ac-grow"><input data-file class="ac-grow" placeholder="File (path in the project)" spellcheck="false" /><input data-rev value="HEAD" style="width:110px" spellcheck="false" /></span>
      <span data-filesbox class="nx-row ac-grow" hidden><input data-left class="ac-grow" placeholder="Left: a path of the server" spellcheck="false" /><input data-right class="ac-grow" placeholder="Right: a path of the server" spellcheck="false" /></span>
      <button class="btn small primary" type="button" data-go>Compare</button><label class="check dt-check"><input type="checkbox" data-fold checked /> Hide unchanged lines</label></div>
    <p class="muted cd-pad" data-sum>Compare a file with a git revision (HEAD, a branch, a commit), or two files.</p>
    <div class="cd-diff" data-out></div>`;
  const q = (s) => pane.querySelector(s);
  let last = null;
  const sync = () => {
    q('[data-gitbox]').hidden = q('[data-mode]').value !== 'git';
    q('[data-filesbox]').hidden = q('[data-mode]').value === 'git';
  };
  q('[data-mode]').addEventListener('change', sync);
  if (activeRel) q('[data-file]').value = activeRel;
  const abs = (p) => (p.startsWith('/') ? p : `${folder}/${p}`);
  const draw = () => {
    if (!last) return;
    const fold = q('[data-fold]').checked;
    const rows = last.rows;
    const keep = rows.map((r, i) => !fold || r.sign !== ' ' || rows.slice(Math.max(0, i - 3), i + 4).some((x) => x.sign !== ' '));
    let html = '';
    let hidden = 0;
    rows.forEach((r, i) => {
      if (!keep[i]) {
        hidden++;
        return;
      }
      if (hidden) html += `<div class="cd-dfold">⋯ ${hidden} unchanged lines</div>`;
      hidden = 0;
      html += `<div class="cd-drow ${r.sign === '+' ? 'add' : r.sign === '-' ? 'del' : ''}"><span>${r.old ?? ''}</span><span>${r.new ?? ''}</span><b>${esc(r.sign)}</b><code>${esc(r.text)}</code></div>`;
    });
    if (hidden) html += `<div class="cd-dfold">⋯ ${hidden} unchanged lines</div>`;
    q('[data-out]').innerHTML = html || '<p class="muted cd-pad">Identical.</p>';
  };
  q('[data-fold]').addEventListener('change', draw);
  q('[data-go]').addEventListener('click', async () => {
    const mode = q('[data-mode]').value;
    try {
      last = await post('/api/code/diff', mode === 'git' ? { mode, file: abs(q('[data-file]').value), rev: q('[data-rev]').value } : { mode, left: abs(q('[data-left]').value), right: abs(q('[data-right]').value) });
    } catch (err) {
      return toast(err.message, 'error');
    }
    q('[data-sum]').textContent = `${last.left}  ↔  ${last.right}  ·  +${last.added} −${last.removed} lines in ${plural(last.hunks, 'change')}`;
    draw();
  });
}

// ---------- snippets ----------

function buildSnippets(pane) {
  pane.innerHTML = `
    <div class="nx-bar"><input data-q class="ac-grow" placeholder="Filter snippets" spellcheck="false" /><label class="check dt-check"><input type="checkbox" data-mine /> This project only</label><button class="btn small primary" type="button" data-new>+ New</button><button class="btn small" type="button" data-import>Import...</button><input type="file" data-file hidden accept=".json,.code-snippets" /><button class="btn small" type="button" data-export>Export</button></div>
    <div class="cd-snip"><div class="cd-sniplist" data-list></div><div class="cd-snipform" data-form><p class="nx-empty">Pick a snippet, or make a new one. Placeholders: $1, \${1:name}, \${2|a,b|}, $0 (the cursor), \${CURRENT_YEAR}, \${TM_FILENAME}.</p></div></div>`;
  const q = (s) => pane.querySelector(s);
  let list = [];
  let picked = null;
  const load = async () => {
    list = await get('/api/code/snippets');
    draw();
  };
  const draw = () => {
    const f = q('[data-q]').value.toLowerCase();
    const mine = q('[data-mine]').checked;
    const shownList = list.filter((s) => (!f || `${s.title} ${s.prefix} ${s.language} ${(s.tags ?? []).join(' ')} ${s.body}`.toLowerCase().includes(f)) && (!mine || s.scope === folder));
    q('[data-list]').innerHTML = shownList.length ? shownList.map((s) => `<button type="button" class="nx-item${s.id === picked?.id ? ' active' : ''}" data-id="${esc(s.id)}"><span>${esc(s.title)}</span><small>${esc(s.language || '')}</small></button>`).join('') : '<p class="muted cd-pad">No snippets.</p>';
  };
  const form = (s) => {
    picked = s;
    draw();
    q('[data-form]').innerHTML = `
      <div class="dt-row"><label class="field ac-grow"><span>Title</span><input name="title" value="${esc(s.title)}" /></label><label class="field"><span>Language</span><input name="language" value="${esc(s.language)}" style="width:120px" /></label><label class="field"><span>Prefix</span><input name="prefix" value="${esc(s.prefix ?? '')}" style="width:110px" /></label></div>
      <div class="dt-row"><label class="field ac-grow"><span>Tags (commas)</span><input name="tags" value="${esc((s.tags ?? []).join(', '))}" /></label><label class="check"><input type="checkbox" name="scope"${s.scope ? ' checked' : ''} /> Only for this project</label></div>
      <label class="field"><span>Description</span><input name="description" value="${esc(s.description ?? '')}" /></label>
      <label class="field cd-snipbody"><span>Body</span><textarea name="body" class="ac-textarea" spellcheck="false">${esc(s.body)}</textarea></label>
      <div class="nx-row"><button class="btn small primary" type="button" data-a="save">Save</button><button class="btn small" type="button" data-a="copy">Copy</button><button class="btn small" type="button" data-a="insert">Insert into the editor</button><span class="spacer"></span><button class="btn small danger" type="button" data-a="delete">Delete</button></div>`;
  };
  q('[data-q]').addEventListener('input', draw);
  q('[data-mine]').addEventListener('change', draw);
  q('[data-list]').addEventListener('click', (e) => {
    const id = e.target.closest('[data-id]')?.dataset.id;
    if (id) form(list.find((s) => s.id === id));
  });
  q('[data-new]').addEventListener('click', () => form({ id: crypto.randomUUID?.() ?? String(Date.now()), title: 'New snippet', language: active()?.rel.split('.').pop() ?? '', prefix: '', tags: [], body: '', description: '', scope: '' }));
  q('[data-form]').addEventListener('click', async (e) => {
    const a = e.target.closest('[data-a]')?.dataset.a;
    if (!a || !picked) return;
    const f = (n) => q(`[data-form] [name=${n}]`);
    const body = f('body').value;
    if (a === 'copy') return copyText(body).then(() => toast('Copied'));
    if (a === 'insert') {
      const ed = active()?.editor;
      if (!ed) return toast('Open a file in the Files tab first.', 'warn');
      ed.replaceSelection(body.replace(/\$\{\d+:([^}]*)\}/g, '$1').replace(/\$\{\d+\|([^,|]*)[^}]*\}/g, '$1').replace(/\$\{\d+\}|\$\d+/g, ''));
      return showTab('Files');
    }
    if (a === 'delete') {
      if (!(await confirmAction({ title: 'Delete snippet', html: `<p>Delete “${esc(picked.title)}”?</p>`, label: 'Delete' }))) return;
      await req('DELETE', `/api/code/snippets/${enc(picked.id)}`);
      picked = null;
      q('[data-form]').innerHTML = '';
      return load();
    }
    try {
      const saved = await put(`/api/code/snippets/${enc(picked.id)}`, { ...picked, title: f('title').value, language: f('language').value, prefix: f('prefix').value, tags: f('tags').value.split(',').map((t) => t.trim()).filter(Boolean), description: f('description').value, scope: f('scope').checked ? folder : '', body });
      picked = saved;
      toast('Saved');
      load();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  q('[data-import]').addEventListener('click', () => q('[data-file]').click());
  q('[data-file]').addEventListener('change', async (e) => {
    const file = e.target.files[0];
    e.target.value = '';
    if (!file) return;
    try {
      const r = await post('/api/code/snippets/import', { text: await file.text(), language: '' });
      toast(`Imported ${plural(r.imported, 'snippet')}`);
      load();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  q('[data-export]').addEventListener('click', async () => {
    const fmt = await openDialog({ title: 'Export snippets', html: '<select name="f"><option value="ours">Neximus (snippets.json)</option><option value="vscode">VS Code (.code-snippets)</option></select>', buttons: [{ label: 'Export', value: 'ok', kind: 'primary' }], submit: (_v, d) => d.querySelector('select').value });
    if (fmt) downloadUrl(`/api/code/snippets/export?format=${fmt}`);
  });
  load();
}

// ---------- problems ----------

async function buildProblems(pane) {
  if (!pane.childElementCount) {
    pane.innerHTML = `
      <div class="nx-bar"><select data-filter><option value="2">Errors and warnings</option><option value="1">Errors</option><option value="3">Everything</option></select><label class="check dt-check"><input type="checkbox" data-open /> Open files only</label><span class="muted" data-sum></span><span class="spacer"></span><button class="btn small" type="button" data-restart>↻ Restart servers</button><button class="btn small" type="button" data-servers>Language servers...</button></div>
      <p class="muted cd-pad" data-state></p>
      <div class="cd-problems" data-list></div>`;
    pane.querySelector('[data-filter]').addEventListener('change', () => buildProblems(pane));
    pane.querySelector('[data-open]').addEventListener('change', () => buildProblems(pane));
    pane.querySelector('[data-restart]').addEventListener('click', async () => {
      await post('/api/code/restart');
      toast('The language servers start again');
      buildProblems(pane);
    });
    pane.querySelector('[data-servers]').addEventListener('click', async () => {
      const r = await get('/api/code/problems');
      openDialog({ title: 'Language servers', width: 'mid', html: `<table class="nx-table"><thead><tr><th>Server</th><th>On the server</th><th>Install</th></tr></thead><tbody>${r.installed.map((s) => `<tr><td>${esc(s.name)}</td><td class="${s.path ? 'good' : 'muted'}">${s.path ? esc(s.path) : 'not installed'}</td><td><code>${esc(s.install)}</code></td></tr>`).join('')}</tbody></table>`, buttons: [], cancelLabel: 'Close' });
    });
    pane.querySelector('[data-list]').addEventListener('click', (e) => {
      const p = e.target.closest('[data-rel]');
      if (!p) return;
      if (p.dataset.folder !== folder) return toast(`In another project: ${p.dataset.folder}`, 'warn');
      openFile(p.dataset.rel, Number(p.dataset.line) - 1, Number(p.dataset.col) - 1);
    });
  }
  let r;
  try {
    r = await get('/api/code/problems');
  } catch (err) {
    return toast(err.message, 'error');
  }
  const max = Number(pane.querySelector('[data-filter]').value);
  const onlyOpen = pane.querySelector('[data-open]').checked;
  const list = r.problems.filter((p) => p.severity <= max && (!onlyOpen || p.open));
  const errs = r.problems.filter((p) => p.severity === 1).length;
  const warns = r.problems.filter((p) => p.severity === 2).length;
  pane.querySelector('[data-sum]').textContent = errs || warns ? `${plural(errs, 'error')}, ${plural(warns, 'warning')}` : 'No problems';
  pane.querySelector('[data-state]').textContent = r.servers.length ? r.servers.map((s) => `${s.name} · ${s.root} · ${s.state}`).join('   |   ') : 'Open a file in the Files tab: its language server starts, and what it finds is listed here.';
  pane.querySelector('[data-list]').innerHTML = list.length
    ? `<table class="nx-table"><tbody>${list.map((p) => `<tr data-rel="${esc(p.rel)}" data-folder="${esc(p.folder)}" data-line="${p.line}" data-col="${p.col}"><td class="${p.severity === 1 ? 'bad' : p.severity === 2 ? 'warn' : 'muted'}">${p.severity === 1 ? 'error' : p.severity === 2 ? 'warning' : 'info'}</td><td><code>${esc(p.rel)}:${p.line}:${p.col}</code></td><td>${esc(p.message)}${p.source ? ` <span class="muted">(${esc(p.source)})</span>` : ''}</td></tr>`).join('')}</tbody></table>`
    : '<p class="muted cd-pad">Nothing to list.</p>';
}
