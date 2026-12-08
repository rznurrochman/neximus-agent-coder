// The DevToys menu (the native app's src/views/devtoys.rs, ui/devtoys.xml): the tools by group on the left
// (searchable), the tool on the right. The tools are computed by the server (/api/devtoys/*), the same Rust code
// as the desktop app's; the markdown preview is the Notes renderer. On a narrow screen the list goes behind the
// "Tools" button.
import { renderMarkdown } from './markdown.js';
import { confirmAction, copyText, debounce, downloadUrl, el, enc, esc, followJob, get, hm, openDialog, post, recall, remember, req, saveText, toast } from './devkit.js';

const KEY = 'neximus.devtoysTool';
let page = null;
let catalog = null;
let current = null;
let query = '';
const panes = new Map(); // tool key -> { node, ... }

export function renderDevtoys(container) {
  if (page !== container) {
    page = container;
    build();
  } else if (current === 'timelog') panes.get('timelog')?.refresh();
}

function build() {
  page.classList.add('dt-page');
  page.innerHTML = `
    <aside class="sidebar dt-side">
      <div class="sidebar-head">
        <h2>DevToys <span class="muted" id="dt-count"></span></h2>
        <div class="search"><input type="search" id="dt-q" placeholder="Search tools...  ( / )" spellcheck="false" autocomplete="off" /></div>
      </div>
      <nav class="dt-list" id="dt-list"></nav>
    </aside>
    <section class="dt-main">
      <div class="dt-narrow"><button class="btn small" id="dt-menu" type="button">☰ Tools</button><b id="dt-crumb"></b></div>
      <header class="dt-head"><h2 id="dt-title"></h2><p class="muted" id="dt-about"></p></header>
      <div class="dt-pane" id="dt-pane"><p class="empty">Loading the tools...</p></div>
    </section>`;
  const $ = (id) => page.querySelector(`#${id}`);
  $('dt-q').addEventListener('input', (e) => {
    query = e.target.value.trim().toLowerCase();
    renderList();
  });
  $('dt-q').addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      e.target.value = '';
      query = '';
      renderList();
    }
    if (e.key === 'Enter') {
      const first = page.querySelector('.dt-item');
      if (first) select(first.dataset.key);
    }
  });
  $('dt-menu').addEventListener('click', () => page.toggleAttribute('data-side-open'));
  $('dt-list').addEventListener('click', (e) => {
    const item = e.target.closest('[data-key]');
    if (item) select(item.dataset.key);
  });
  document.addEventListener('keydown', (e) => {
    if (e.key === '/' && page.offsetParent !== null && !e.target.closest('input, textarea, select, [contenteditable]')) {
      e.preventDefault();
      $('dt-q').focus();
    }
  });
  get('/api/devtoys/tools')
    .then((c) => {
      catalog = c;
      $('dt-count').textContent = c.tools.length;
      renderList();
      select(c.tools.some((t) => t.key === recall(KEY)) ? recall(KEY) : 'json');
    })
    .catch((err) => {
      $('dt-pane').innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
    });
}

const matches = (t) => !query || `${t.title} ${t.words} ${t.group}`.toLowerCase().includes(query);

function renderList() {
  const list = page.querySelector('#dt-list');
  const html = catalog.groups
    .map((g) => {
      const tools = catalog.tools.filter((t) => t.group === g && matches(t));
      if (!tools.length) return '';
      return `<h4>${esc(g)}</h4>${tools.map((t) => `<button type="button" class="dt-item${t.key === current ? ' active' : ''}" data-key="${t.key}" title="${esc(t.about)}">${esc(t.title)}</button>`).join('')}`;
    })
    .join('');
  list.innerHTML = html || '<p class="empty">No tool matches.</p>';
}

function select(key) {
  const t = catalog.tools.find((x) => x.key === key);
  if (!t) return;
  current = key;
  remember(KEY, key);
  page.removeAttribute('data-side-open');
  page.querySelector('#dt-title').textContent = t.title;
  page.querySelector('#dt-crumb').textContent = t.title;
  page.querySelector('#dt-about').textContent = t.about;
  for (const b of page.querySelectorAll('.dt-item')) b.classList.toggle('active', b.dataset.key === key);
  const host = page.querySelector('#dt-pane');
  host.querySelector('.empty')?.remove();
  for (const p of panes.values()) p.node.hidden = true;
  let p = panes.get(key);
  if (!p) {
    p = t.run === 'custom' ? CUSTOM[key](t) : toolPane(t);
    panes.set(key, p);
    host.append(p.node);
    p.first?.();
  } else {
    p.node.hidden = false;
    p.shown?.();
  }
}

// ---------- a tool made of fields, an input and a result ----------

function fieldHtml(t, f) {
  const id = `dt-${t.key}-${f.id}`;
  const label = f.label ? `<span>${esc(f.label)}</span>` : '';
  switch (f.kind) {
    case 'combo':
      return `<label class="dt-field">${label}<select data-f="${f.id}" id="${id}">${f.items.map((x, i) => `<option${i === f.selected ? ' selected' : ''}>${esc(x)}</option>`).join('')}</select></label>`;
    case 'check':
      return `<label class="check dt-check"><input type="checkbox" data-f="${f.id}" id="${id}"${f.checked ? ' checked' : ''} /> ${esc(f.label)}</label>`;
    default: {
      const width = f.width > 0 ? Math.max(48, f.width) : 260;
      return `<label class="dt-field">${label}<input data-f="${f.id}" id="${id}" type="${f.kind === 'secret' ? 'password' : 'text'}" value="${esc(f.value ?? '')}" placeholder="${esc(f.placeholder ?? '')}" style="--w:${width}px" spellcheck="false" autocomplete="off" /></label>`;
    }
  }
}

function toolPane(t) {
  const hasInput = t.input != null;
  const node = el(`
    <div class="dt-tool" data-tool="${t.key}">
      <div class="dt-bar">
        ${t.fields.map((f) => fieldHtml(t, f)).join('')}
        ${t.run === 'button' || t.run === 'thread' || t.run === 'stream' ? `<button class="btn small primary" data-act="run" type="button">${esc(t.button || 'Run')}</button>` : ''}
        ${t.run === 'stream' ? '<button class="btn small danger" data-act="stop" type="button" hidden>■ Stop</button>' : ''}
        ${t.file ? `<button class="btn small" data-act="file" type="button">${esc(t.file)}</button><input type="file" data-file hidden />` : ''}
        <span class="dt-tools">
          ${hasInput ? '<button class="btn tiny" data-act="paste" type="button" title="Paste into the input">Paste</button>' : ''}
          ${hasInput && t.run === 'live' ? '<button class="btn tiny" data-act="useout" type="button" title="Use the result as the input">⇅ Use result</button>' : ''}
          ${hasInput ? '<button class="btn tiny" data-act="clear" type="button" title="Clear the input">Clear</button>' : ''}
          <button class="btn tiny" data-act="copy" type="button" title="Copy the result">Copy</button>
          <button class="btn tiny" data-act="save" type="button" title="Save the result to a file">Save</button>
        </span>
      </div>
      <p class="dt-status muted" data-status></p>
      <div class="dt-io${hasInput ? '' : ' single'}">
        ${hasInput ? `<textarea class="dt-in" data-in spellcheck="false" placeholder="${esc(t.input)}"></textarea>` : ''}
        <textarea class="dt-out" data-out readonly spellcheck="false"></textarea>
      </div>
    </div>`);
  const q = (s) => node.querySelector(s);
  const input = q('[data-in]');
  const out = q('[data-out]');
  const status = q('[data-status]');
  let seq = 0;
  let job = null;
  let lastError = null;

  const vals = () => {
    const v = {};
    for (const f of node.querySelectorAll('[data-f]')) v[f.dataset.f] = f.type === 'checkbox' ? f.checked : f.value;
    return v;
  };
  const setStatus = (text, bad = false) => {
    status.textContent = text;
    status.classList.toggle('bad', bad);
    status.classList.toggle('link', bad && !!lastError?.line);
  };
  const show = (r) => {
    lastError = r.error ? r : null;
    if (r.error) {
      out.value = '';
      setStatus(r.error, true);
      return;
    }
    out.value = r.output ?? '';
    const text = out.value;
    const lines = text ? text.split('\n').length - (text.endsWith('\n') ? 1 : 0) : 0;
    setStatus(text ? `${[...text].length} characters · ${lines} line${lines === 1 ? '' : 's'}` : '');
  };
  const compute = async () => {
    const mine = ++seq;
    try {
      const r = await post('/api/devtoys/run', { key: t.key, vals: vals(), input: input?.value ?? '' });
      if (mine === seq) show(r);
    } catch (err) {
      if (mine === seq) show({ error: err.message });
    }
  };
  const runBtn = q('[data-act=run]');
  const stopBtn = q('[data-act=stop]');
  const busy = (on) => {
    if (runBtn) runBtn.disabled = on;
    if (stopBtn) stopBtn.hidden = !on;
    node.classList.toggle('busy', on);
  };
  const run = async () => {
    if (t.run === 'live' || t.run === 'button') return compute();
    if (job) return;
    if (t.run === 'thread') {
      busy(true);
      setStatus('Working...');
      job = true;
      await compute();
      job = null;
      busy(false);
      return;
    }
    // a stream: started on the server, its output polled
    out.value = '';
    busy(true);
    setStatus('Running...');
    try {
      const { job: id } = await post('/api/devtoys/stream', { key: t.key, vals: vals() });
      job = followJob(id, {
        onOut: (text) => {
          const atEnd = out.scrollTop + out.clientHeight >= out.scrollHeight - 4;
          out.value += text;
          if (out.value.length > 2_000_000) out.value = out.value.slice(-1_000_000);
          if (atEnd) out.scrollTop = out.scrollHeight;
        },
      });
      const r = await job.done;
      if (r.error) setStatus(r.error, true);
      else setStatus(r.stopped ? 'Stopped' : 'Done');
    } catch (err) {
      setStatus(err.message, true);
    }
    job = null;
    busy(false);
  };
  const later = debounce(compute, 140);

  for (const f of node.querySelectorAll('[data-f]')) {
    const live = t.run === 'live';
    f.addEventListener(f.tagName === 'INPUT' && f.type !== 'checkbox' ? 'input' : 'change', () => {
      if (live) later();
      else if (t.run === 'button') later();
    });
    if (!live && f.tagName === 'INPUT' && f.type !== 'checkbox')
      f.addEventListener('keydown', (e) => {
        if (e.key === 'Enter') {
          e.preventDefault();
          run();
        }
      });
  }
  input?.addEventListener('input', () => t.run === 'live' && later());
  input?.addEventListener('keydown', (e) => {
    // Tab types two spaces, as the desktop editor (TabSpaces)
    if (e.key === 'Tab' && !e.shiftKey && !e.ctrlKey) {
      e.preventDefault();
      input.setRangeText('  ', input.selectionStart, input.selectionEnd, 'end');
      if (t.run === 'live') later();
    }
  });
  status.addEventListener('click', () => {
    if (!lastError?.line || !input) return;
    const lines = input.value.split('\n');
    let at = 0;
    for (let i = 0; i < lastError.line - 1 && i < lines.length; i++) at += lines[i].length + 1;
    at += Math.max(0, (lastError.col ?? 1) - 1);
    input.focus();
    input.setSelectionRange(at, at + 1);
  });
  node.addEventListener('click', async (e) => {
    const act = e.target.closest('[data-act]')?.dataset.act;
    if (!act) return;
    if (act === 'run') run();
    if (act === 'stop') job?.stop?.();
    if (act === 'paste') {
      try {
        input.value = await navigator.clipboard.readText();
        if (t.run === 'live') compute();
      } catch {
        toast('The browser does not let this page read the clipboard: paste with Ctrl+V.', 'warn');
        input.focus();
      }
    }
    if (act === 'useout') {
      input.value = out.value;
      compute();
    }
    if (act === 'clear') {
      input.value = '';
      if (t.run === 'live') compute();
      input.focus();
    }
    if (act === 'copy') copyText(out.value).then((ok) => toast(ok ? 'Copied' : 'Could not copy', ok ? '' : 'error'));
    if (act === 'save') saveText(`${t.key}.txt`, out.value);
    if (act === 'file') q('[data-file]').click();
  });
  q('[data-file]')?.addEventListener('change', async (e) => {
    const file = e.target.files[0];
    e.target.value = '';
    if (!file) return;
    if (file.size > 64 << 20) return toast('The file is over 64 MB: too big to send.', 'error');
    setStatus(`Reading ${file.name}...`);
    try {
      const res = await fetch(`/api/devtoys/file?key=${enc(t.key)}&name=${enc(file.name)}&vals=${enc(JSON.stringify(vals()))}`, { method: 'POST', body: file });
      const data = await res.json().catch(() => null);
      show(res.ok ? data : { error: data?.error || `${res.status} ${res.statusText}` });
    } catch (err) {
      show({ error: err.message });
    }
  });
  // a file dropped on the input is read into it (a text file; the file button reads any file)
  input?.addEventListener('dragover', (e) => e.preventDefault());
  input?.addEventListener('drop', (e) => {
    const file = e.dataTransfer.files[0];
    if (!file) return;
    e.preventDefault();
    if (file.size > 8 << 20) return toast('Over 8 MB: use the file button.', 'warn');
    file.text().then((text) => {
      input.value = text;
      if (t.run === 'live') compute();
    });
  });
  return { node, first: () => (t.run === 'live' || t.run === 'button' ? compute() : null) };
}

// ---------- the tools with their own screen ----------

const CUSTOM = { regex: regexPane, color: colorPane, diff: diffPane, markdown: markdownPane, timelog: timelogPane };

function regexPane() {
  const node = el(`
    <div class="dt-tool dt-regex">
      <div class="dt-rx-row"><span class="muted">/</span><input data-p value="(\\w+)@(\\w+)\\.com" placeholder="Pattern, e.g. (?P&lt;user&gt;\\w+)@(\\w+)\\.com" spellcheck="false" autocomplete="off" /><span class="muted">/</span></div>
      <div class="dt-bar">
        <label class="check dt-check"><input type="checkbox" data-flag="g" checked /> All matches (g)</label>
        <label class="check dt-check"><input type="checkbox" data-flag="i" /> Ignore case (i)</label>
        <label class="check dt-check"><input type="checkbox" data-flag="m" /> Multi-line ^$ (m)</label>
        <label class="check dt-check"><input type="checkbox" data-flag="s" /> Dot matches new line (s)</label>
        <label class="check dt-check"><input type="checkbox" data-flag="x" /> Verbose (x)</label>
        <label class="check dt-check"><input type="checkbox" data-flag="U" /> Lazy (U)</label>
      </div>
      <div class="dt-rx-row"><span class="muted">Replace with</span><input data-with value="$2: $1" placeholder="$1, \${name}, $0" spellcheck="false" autocomplete="off" /></div>
      <p class="dt-status muted" data-status></p>
      <div class="dt-io">
        <div class="dt-hl-wrap"><pre class="dt-hl" aria-hidden="true"></pre><textarea class="dt-in" data-text spellcheck="false" placeholder="The text to search">ana@example.com, bo@test.com
nobody here, cy@mail.com</textarea></div>
        <div class="dt-rx-results">
          <div class="dt-tabs"><button type="button" class="active" data-tab="m">Matches</button><button type="button" data-tab="r">Replace preview</button></div>
          <div class="dt-rx-table" data-table></div>
          <textarea class="dt-out" data-replaced readonly hidden spellcheck="false"></textarea>
        </div>
      </div>
    </div>`);
  const q = (s) => node.querySelector(s);
  const text = q('[data-text]');
  const hl = q('.dt-hl');
  const status = q('[data-status]');
  let seq = 0;
  const paint = (matches) => {
    const src = text.value;
    let html = '';
    let at = 0;
    for (const m of matches.slice(0, 2000)) {
      html += esc(src.slice(at, m.start)) + `<mark>${esc(src.slice(m.start, Math.max(m.end, m.start)) || ' ')}</mark>`;
      at = Math.max(at, m.end);
    }
    hl.innerHTML = `${html}${esc(src.slice(at))}\n`;
    hl.scrollTop = text.scrollTop;
  };
  const update = async () => {
    const mine = ++seq;
    const flags = [...node.querySelectorAll('[data-flag]')].filter((c) => c.checked && c.dataset.flag !== 'g').map((c) => c.dataset.flag).join('');
    const body = { pattern: q('[data-p]').value, flags, all: q('[data-flag=g]').checked, text: text.value, with: q('[data-with]').value };
    let r;
    try {
      r = await post('/api/devtoys/regex', body);
    } catch (err) {
      r = { error: err.message };
    }
    if (mine !== seq) return;
    status.classList.toggle('bad', !!r.error);
    if (r.error || r.note) {
      status.textContent = r.error || r.note;
      paint([]);
      q('[data-table]').innerHTML = '';
      q('[data-replaced]').value = '';
      return;
    }
    status.textContent = `${r.count} match${r.count === 1 ? '' : 'es'}${r.count >= 5000 ? ' (the first 5000)' : ''}`;
    paint(r.matches);
    q('[data-replaced]').value = r.replaced;
    const groups = r.matches[0]?.groups.slice(0, 9) ?? [];
    q('[data-table]').innerHTML = r.matches.length
      ? `<table class="dt-table"><thead><tr><th>#</th><th>Line:col</th><th>Match</th>${groups.map((g) => `<th>Group ${esc(g[0])}</th>`).join('')}</tr></thead><tbody>${r.matches
          .slice(0, 300)
          .map((m, i) => `<tr><td class="muted">${i + 1}</td><td class="muted">${m.line}:${m.col}</td><td><code>${esc(m.text.replace(/\n/g, '⏎'))}</code></td>${m.groups.slice(0, 9).map((g) => `<td><code>${g[1] == null ? '—' : esc(g[1])}</code></td>`).join('')}</tr>`)
          .join('')}</tbody></table>${r.matches.length > 300 ? `<p class="muted">... ${r.matches.length - 300} more matches not listed</p>` : ''}`
      : '<p class="muted">No match.</p>';
  };
  const later = debounce(update, 150);
  node.addEventListener('input', later);
  node.addEventListener('change', later);
  text.addEventListener('scroll', () => {
    hl.scrollTop = text.scrollTop;
    hl.scrollLeft = text.scrollLeft;
  });
  q('.dt-tabs').addEventListener('click', (e) => {
    const tab = e.target.closest('[data-tab]')?.dataset.tab;
    if (!tab) return;
    for (const b of q('.dt-tabs').children) b.classList.toggle('active', b.dataset.tab === tab);
    q('[data-table]').hidden = tab !== 'm';
    q('[data-replaced]').hidden = tab !== 'r';
  });
  return { node, first: update };
}

function colorPane() {
  const node = el(`
    <div class="dt-tool dt-color">
      <div class="dt-color-grid">
        <div class="dt-color-pick">
          <input type="color" data-picker value="#3b82f6" aria-label="Pick a colour" />
          <label class="dt-field"><span>Opacity</span><input type="range" data-alpha min="0" max="100" value="100" /></label>
        </div>
        <div class="dt-color-info">
          <label class="dt-field wide"><span>Colour</span><input data-fg value="#3b82f6" placeholder="#hex, rgb(), hsl(), oklch()" spellcheck="false" /></label>
          <div class="dt-field wide"><span>Background</span><div class="dt-row"><input data-bg value="#ffffff" placeholder="for the contrast" spellcheck="false" /><button type="button" class="btn small" data-swap title="Swap the colours">⇄</button></div></div>
          <p class="dt-status muted" data-status></p>
          <div class="dt-preview" data-preview><b data-s1>The quick brown fox</b><span data-s2>Normal text at 13 px, as most of the interface.</span></div>
          <div data-formats></div>
          <h4>WCAG 2.1</h4>
          <div data-wcag></div>
          <div class="dt-row"><button type="button" class="btn tiny" data-copyall>Copy all</button></div>
        </div>
      </div>
    </div>`);
  const q = (s) => node.querySelector(s);
  let seq = 0;
  let report = '';
  const update = async (fromPicker = false) => {
    const mine = ++seq;
    let r;
    try {
      r = await post('/api/devtoys/color', { fg: q('[data-fg]').value, bg: q('[data-bg]').value });
    } catch (err) {
      r = { error: err.message };
    }
    if (mine !== seq) return;
    const status = q('[data-status]');
    status.classList.toggle('bad', !!(r.error || r.bgError));
    status.textContent = r.error || r.bgError || '';
    if (r.error) return;
    report = r.report;
    if (!fromPicker) {
      q('[data-picker]').value = r.hex.slice(0, 7);
      q('[data-alpha]').value = Math.round((r.alpha ?? 1) * 100);
    }
    const preview = q('[data-preview]');
    // the colours the user types are data shown as they are: set as properties, never as markup
    preview.style.background = r.bgHex ?? 'transparent';
    for (const s of ['[data-s1]', '[data-s2]']) q(s).style.color = r.hex;
    q('[data-formats]').innerHTML = `<table class="dt-kv">${r.formats.map(([k, v], i) => `<tr><th>${esc(k)}</th><td><code>${esc(v)}</code></td><td><button type="button" class="btn tiny" data-copy="${i}">Copy</button></td></tr>`).join('')}</table><p class="muted">Luminance ${Number(r.luminance).toFixed(4)}</p>`;
    q('[data-formats]').onclick = (e) => {
      const i = e.target.closest('[data-copy]')?.dataset.copy;
      if (i != null) copyText(r.formats[i][1]).then(() => toast('Copied'));
    };
    q('[data-wcag]').innerHTML =
      r.contrast != null
        ? `<p class="dt-contrast">Contrast ${r.contrast.toFixed(2)}:1</p>${r.wcag.map((w) => `<div class="${w.ok ? 'good' : 'bad'}">${w.ok ? '✓' : '✗'} ${esc(w.name)} (needs ${w.need}:1)</div>`).join('')}`
        : '<p class="muted">Give a background colour to see the contrast.</p>';
  };
  const later = debounce(() => update(false), 120);
  q('[data-fg]').addEventListener('input', later);
  q('[data-bg]').addEventListener('input', later);
  const fromPicker = () => {
    const a = Number(q('[data-alpha]').value);
    const hex = q('[data-picker]').value;
    q('[data-fg]').value = a >= 100 ? hex : `${hex}${Math.round((a / 100) * 255).toString(16).padStart(2, '0')}`;
    update(true);
  };
  q('[data-picker]').addEventListener('input', fromPicker);
  q('[data-alpha]').addEventListener('input', fromPicker);
  q('[data-swap]').addEventListener('click', () => {
    const fg = q('[data-fg]');
    const bg = q('[data-bg]');
    [fg.value, bg.value] = [bg.value, fg.value];
    update(false);
  });
  q('[data-copyall]').addEventListener('click', () => copyText(report).then(() => toast('Copied')));
  return { node, first: () => update(false) };
}

function diffPane() {
  const node = el(`
    <div class="dt-tool dt-diff">
      <div class="dt-bar">
        <label class="check dt-check"><input type="checkbox" data-ws /> Ignore whitespace</label>
        <label class="check dt-check"><input type="checkbox" data-case /> Ignore case</label>
        <button type="button" class="btn tiny" data-swap>⇄ Swap</button>
        <button type="button" class="btn tiny" data-copy>Copy diff</button>
        <span class="muted" data-status></span>
      </div>
      <div class="dt-diff-in"><textarea class="dt-in" data-a spellcheck="false" placeholder="Before"></textarea><textarea class="dt-in" data-b spellcheck="false" placeholder="After"></textarea></div>
      <pre class="dt-diff-out" data-out></pre>
    </div>`);
  const q = (s) => node.querySelector(s);
  let seq = 0;
  let unified = '';
  const update = async () => {
    const mine = ++seq;
    const a = q('[data-a]').value;
    const b = q('[data-b]').value;
    let r;
    try {
      r = await post('/api/devtoys/diff', { a, b, ws: q('[data-ws]').checked, case: q('[data-case]').checked });
    } catch (err) {
      q('[data-status]').textContent = err.message;
      return;
    }
    if (mine !== seq) return;
    unified = r.unified;
    q('[data-status]').textContent = !a && !b ? 'Paste the two texts.' : r.added === 0 && r.removed === 0 ? 'Identical' : `+${r.added} added, −${r.removed} removed lines`;
    q('[data-out]').innerHTML = r.unified
      .split('\n')
      .map((l) => `<span class="${l.startsWith('@@') ? 'hunk' : l.startsWith('+') && !l.startsWith('+++') ? 'add' : l.startsWith('-') && !l.startsWith('---') ? 'del' : ''}">${esc(l)}</span>`)
      .join('\n');
  };
  const later = debounce(update, 200);
  node.addEventListener('input', later);
  node.addEventListener('change', later);
  q('[data-swap]').addEventListener('click', () => {
    const a = q('[data-a]');
    const b = q('[data-b]');
    [a.value, b.value] = [b.value, a.value];
    update();
  });
  q('[data-copy]').addEventListener('click', () => copyText(unified).then(() => toast('Copied')));
  return { node, first: update };
}

function markdownPane() {
  const node = el(`
    <div class="dt-tool dt-md">
      <textarea class="dt-in" data-in spellcheck="false" placeholder="Markdown"># Title

Some **bold**, *italic* and \`code\`.

- a list
- [x] a done task

| a | b |
|---|---|
| 1 | 2 |
</textarea>
      <div class="dt-md-out md" data-out></div>
    </div>`);
  const input = node.querySelector('[data-in]');
  const show = () => {
    node.querySelector('[data-out]').innerHTML = renderMarkdown(input.value);
  };
  input.addEventListener('input', debounce(show, 80));
  return { node, first: show };
}

// ---------- time per project ----------

const RANGES = ['Today', 'Yesterday', 'This week', 'Last 7 days', 'This month', 'Last 30 days', 'Date range'];

function timelogPane() {
  const node = el(`
    <div class="dt-tool dt-time">
      <div class="dt-bar">
        <select data-range>${RANGES.map((r) => `<option>${r}</option>`).join('')}</select>
        <span class="dt-row" data-rangebox hidden><input type="date" data-from /><span class="muted">to</span><input type="date" data-to /></span>
        <select data-project><option value="">All projects</option></select>
        <button type="button" class="btn small" data-refresh title="Refresh">↻</button>
        <button type="button" class="btn small" data-add>+ Manual entry</button>
        <button type="button" class="btn small" data-csv>Export CSV</button>
      </div>
      <p class="dt-status muted" data-status></p>
      <div class="dt-cards" data-totals></div>
      <div class="dt-card">
        <div class="dt-row"><b>Per day</b><span class="dt-legend work">■ Working</span><span class="dt-legend open">■ Window open</span></div>
        <div class="dt-chart" data-chart></div>
      </div>
      <h4>Per project</h4><div data-projects></div>
      <h4>Per agent</h4><div data-agents></div>
      <h4>Manual entries</h4><div data-manual></div>
    </div>`);
  const q = (s) => node.querySelector(s);
  let last = null;
  const params = () => {
    const p = new URLSearchParams({ range: q('[data-range]').value, project: q('[data-project]').value });
    if (p.get('range') === 'Date range') {
      p.set('from', q('[data-from]').value);
      p.set('to', q('[data-to]').value);
    }
    return p.toString();
  };
  const card = (label, ms, tip) => `<div class="dt-total" title="${esc(tip)}"><span class="muted">${esc(label)}</span><b>${hm(ms)}</b></div>`;
  const refresh = async () => {
    let r;
    try {
      r = await get(`/api/devtoys/timelog?${params()}`);
    } catch (err) {
      q('[data-status]').textContent = err.message;
      q('[data-status]').classList.add('bad');
      return;
    }
    last = r;
    const status = q('[data-status]');
    status.classList.remove('bad');
    status.textContent = `Recorded every 30 s: what each agent is doing, and the agent window that is open (not counted after 5 minutes without a live agent). ${r.spans} span${r.spans === 1 ? '' : 's'} in this range.`;
    if (!q('[data-from]').value) {
      q('[data-from]').value = r.today;
      q('[data-to]').value = r.today;
    }
    const sel = q('[data-project]');
    const keep = sel.value;
    sel.innerHTML = `<option value="">All projects</option>${r.projectList.map((p) => `<option value="${esc(p.path)}"${p.path === keep ? ' selected' : ''}>${esc(p.short)}</option>`).join('')}`;
    const t = r.total;
    q('[data-totals]').innerHTML = [
      card('Working', t.work, 'The agents working, and manual entries'),
      card('Waiting for you', t.waiting, 'An agent waited for your answer'),
      card('Running, idle', t.running, 'An agent ran without working'),
      card('Window open', t.open, 'An agent window was the one shown'),
      card('Agents live', t.live, 'Working, waiting and idle together'),
    ].join('');
    q('[data-chart]').innerHTML = chart(r.days);
    const max = Math.max(1, ...r.projects.map((p) => Math.max(p.totals.work, p.totals.open)));
    q('[data-projects]').innerHTML = r.projects.length
      ? r.projects
          .map(
            (p) => `<div class="dt-card"><div class="dt-row"><b title="${esc(p.project)}">${esc(p.short)}</b><span class="good">working ${hm(p.totals.work)}</span><span class="muted">open ${hm(p.totals.open)}</span><span class="muted">waiting ${hm(p.totals.waiting)} · idle ${hm(p.totals.running)}</span></div><div class="dt-bar-track" title="Working time, against the busiest project"><i style="width:${((p.totals.work / max) * 100).toFixed(1)}%"></i></div></div>`,
          )
          .join('')
      : '<p class="muted">Nothing in this range.</p>';
    q('[data-agents]').innerHTML = r.agents.length
      ? r.agents
          .map((a) => {
            const ratio = a.totals.open > 0 ? ` · ${Math.min(999, Math.floor((a.totals.work * 100) / a.totals.open))}% of the open time working` : '';
            return `<div class="dt-card"><div class="dt-row"><b>${esc(a.name || '(manual)')}</b><code class="muted">${esc(a.short)}</code><span class="good">working ${hm(a.totals.work)}</span><span class="muted">open ${hm(a.totals.open)}${esc(ratio)}</span><span class="muted">waiting ${hm(a.totals.waiting)} · idle ${hm(a.totals.running)}</span></div></div>`;
          })
          .join('')
      : '<p class="muted">Nothing in this range.</p>';
    q('[data-manual]').innerHTML = r.manual.length
      ? `<table class="dt-table">${r.manual
          .map((m) => {
            const name = m.agentName && m.note ? `${m.agentName} — ${m.note}` : m.agentName || m.note;
            return `<tr><td><code>${esc(m.date)} ${esc(m.time)}</code></td><td class="good">${hm(m.ms)}</td><td>${esc(m.short)}</td><td class="muted">${esc(name)}</td><td><button type="button" class="btn tiny danger" data-del="${esc(m.id)}" title="Delete">Delete</button></td></tr>`;
          })
          .join('')}</table>`
      : '<p class="muted">None. "Manual entry" adds time spent without an agent (a meeting, a review).</p>';
  };
  q('[data-range]').addEventListener('change', () => {
    q('[data-rangebox]').hidden = q('[data-range]').value !== 'Date range';
    refresh();
  });
  q('[data-project]').addEventListener('change', refresh);
  q('[data-from]').addEventListener('change', refresh);
  q('[data-to]').addEventListener('change', refresh);
  q('[data-refresh]').addEventListener('click', refresh);
  q('[data-csv]').addEventListener('click', () => downloadUrl(`/api/devtoys/timelog/csv?${params()}`));
  q('[data-manual]').addEventListener('click', async (e) => {
    const id = e.target.closest('[data-del]')?.dataset.del;
    if (!id) return;
    if (!(await confirmAction({ title: 'Delete the entry?', html: '<p>The manual time entry is removed.</p>', label: 'Delete' }))) return;
    try {
      await req('DELETE', `/api/devtoys/timelog/${enc(id)}`);
      refresh();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  q('[data-add]').addEventListener('click', async () => {
    const agents = last?.agentList ?? [];
    const [date, time] = (last?.hourAgo ?? '').split(' ');
    const r = await openDialog({
      title: 'Manual time entry',
      html: `<p class="muted">Time spent on a project without an agent working (a meeting, a review). It counts as working time.</p>
        <label class="field"><span>Agent</span><select name="agent"><option value="">(no agent)</option>${agents.map((a) => `<option value="${esc(a.id)}">${esc(a.name)}</option>`).join('')}</select></label>
        <label class="field"><span>Project</span><input name="project" placeholder="the folder (empty: the agent's)" spellcheck="false" /></label>
        <div class="dt-row"><label class="field"><span>Date</span><input name="date" type="date" value="${esc(date ?? '')}" /></label><label class="field"><span>Start</span><input name="start" type="time" value="${esc((time ?? '').slice(0, 5))}" /></label><label class="field"><span>Minutes</span><input name="minutes" type="number" min="1" max="1440" value="60" style="width:90px" /></label></div>
        <label class="field"><span>Note</span><input name="note" placeholder="what it was" /></label>`,
      buttons: [{ label: 'Add', value: 'ok', kind: 'primary' }],
      submit: async (_v, d) => {
        const f = (n) => d.querySelector(`[name=${n}]`).value;
        return post('/api/devtoys/timelog', { agentId: f('agent'), project: f('project'), date: f('date'), start: f('start'), minutes: f('minutes'), note: f('note') });
      },
    });
    if (r) {
      toast(`Added ${r.added}`);
      refresh();
    }
  });
  return { node, first: refresh, shown: refresh, refresh };
}

// The bars per day: working inside, window open around it (as the desktop's chart).
function chart(days) {
  if (!days.length || days.every((d) => !d.work && !d.open)) return '<p class="muted dt-chart-empty">No time recorded in this range.</p>';
  const maxMs = Math.max(60000, ...days.map((d) => Math.max(d.work, d.open)));
  const step = maxMs <= 3600000 ? 900000 : 3600000 * (Math.floor(maxMs / 3600000 / 4) + 1);
  const top = Math.ceil(maxMs / step) * step;
  const W = 640;
  const H = 190;
  const left = 40;
  const bottom = 20;
  const plotW = W - left - 4;
  const plotH = H - bottom - 8;
  const y = (v) => 8 + plotH - plotH * (v / top);
  let svg = '';
  for (let v = 0; v <= top; v += step) {
    svg += `<line x1="${left}" x2="${left + plotW}" y1="${y(v)}" y2="${y(v)}" class="grid" /><text x="2" y="${y(v) + 4}">${step < 3600000 ? `${v / 60000}m` : `${v / 3600000}h`}</text>`;
  }
  const slot = plotW / days.length;
  const every = Math.max(1, Math.ceil(34 / slot));
  days.forEach((d, i) => {
    const x = left + slot * i;
    const bw = Math.min(46, Math.max(2, slot * 0.7));
    const bx = x + (slot - bw) / 2;
    if (d.open) svg += `<rect class="open" x="${bx}" y="${y(d.open)}" width="${bw}" height="${8 + plotH - y(d.open)}" rx="2"><title>${esc(d.label)}: open ${hm(d.open)}</title></rect>`;
    if (d.work) {
      const ww = bw * 0.6;
      svg += `<rect class="work" x="${bx + (bw - ww) / 2}" y="${y(d.work)}" width="${ww}" height="${8 + plotH - y(d.work)}" rx="2"><title>${esc(d.label)}: working ${hm(d.work)}</title></rect>`;
    }
    if (i % every === 0) svg += `<text x="${x + slot / 2}" y="${H - 4}" text-anchor="middle">${esc(d.label)}</text>`;
  });
  return `<svg viewBox="0 0 ${W} ${H}" role="img" aria-label="Time per day">${svg}</svg>`;
}
