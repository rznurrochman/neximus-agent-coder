// Notes: the Notes menu (every note: global ones and those of each agent) and the Notes tab of an agent's window
// (that agent's notes). Both are a NotesPanel: a list with search, tags and pins on the left, and a Markdown editor
// with a live preview on the right that saves by itself. A note can be sent to an agent's running CLI, turn its
// "- [ ]" lines into todos, carry attachments (shown here: images, video, audio, PDF and text), keep earlier
// versions, be written to a file in the agent's folder (e.g. NOTES.md or CLAUDE.md) and be locked (encrypted).
import { createEditor } from './editor/code-editor.js';
import { renderMarkdown, toggleTask } from './markdown.js';
import { escapeHtml, formatBytes, isLive, toast } from './ui.js';
import { createBulk } from './bulk.js';

const SAVE_DELAY = 700;
const MODES = { edit: 'Edit', split: 'Split', preview: 'Preview' };
const REASONS = { edit: 'before editing', manual: 'saved by hand', restore: 'before a restore', pull: 'before reading the file', lock: 'before locking' };

let summaries = [];
const panels = new Set();

// ---------- the server ----------

async function req(method, url, body) {
  const res = await fetch(url, {
    method,
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = res.status === 204 ? null : await res.json().catch(() => null);
  if (!res.ok) throw Object.assign(new Error(data?.error || `${res.status} ${res.statusText}`), { status: res.status });
  return data;
}

const noteUrl = (id, rest = '') => `/api/notes/${encodeURIComponent(id)}${rest}`;
const attUrl = (noteId, attId, download = false) => noteUrl(noteId, `/attachments/${encodeURIComponent(attId)}${download ? '?download=1' : ''}`);

async function upload(noteId, file) {
  const res = await fetch(noteUrl(noteId, `/attachments?name=${encodeURIComponent(file.name || 'pasted.png')}`), {
    method: 'PUT',
    headers: { 'Content-Type': 'application/octet-stream' },
    body: file,
  });
  const data = await res.json().catch(() => null);
  if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
  return data;
}

// ---------- shared state ----------

export function setNotes(list) {
  summaries = Array.isArray(list) ? list : [];
  for (const panel of panels) panel.update();
}

export const notesOf = (agentId) => summaries.filter((n) => n.agentId === agentId);
export const allNotes = () => summaries;

function ago(iso) {
  const s = Math.max(0, (Date.now() - new Date(iso).getTime()) / 1000);
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.round(s / 60)}m ago`;
  if (s < 86400) return `${Math.round(s / 3600)}h ago`;
  if (s < 86400 * 30) return `${Math.round(s / 86400)}d ago`;
  return new Date(iso).toLocaleDateString();
}

const ICON = {
  pin: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 3h6l-1 6 4 4H6l4-4zM12 13v8"/></svg>',
  lock: '<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg>',
  clip: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="m21 11-8.5 8.5a5 5 0 0 1-7-7L14 4a3.5 3.5 0 0 1 5 5l-8.5 8.5a2 2 0 0 1-3-3L15 7"/></svg>',
  file: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z"/><path d="M14 3v6h6"/></svg>',
};

// ---------- a small dialog ----------

function dialog(className, html) {
  const el = document.createElement('dialog');
  el.className = `dialog notes-dialog ${className}`;
  el.innerHTML = html;
  document.body.append(el);
  el.addEventListener('close', () => el.remove());
  el.addEventListener('click', (e) => {
    if (e.target === el || e.target.closest('[data-close]')) el.close();
  });
  el.showModal();
  return el;
}

// ---------- the panel ----------

export class NotesPanel {
  // scope 'all': the Notes menu; 'agent': the notes of one agent (setAgent()).
  constructor(root, { scope = 'all', agents = () => [] } = {}) {
    this.root = root;
    this.scope = scope;
    this.agents = agents;
    this.agent = null;
    this.filter = { q: '', tag: '', owner: scope === 'all' ? (localStorage.getItem('neximus.notes.owner') ?? '') : '' };
    this.hits = null; // search results from the server: Map(id -> snippet)
    this.cur = null; // the open note, as the server sent it
    this.cm = null;
    this.dirty = false;
    this.busy = 0;
    this.chain = Promise.resolve();
    this.loading = false;
    this.listKey = '';
    this.mode = localStorage.getItem(`neximus.notes.mode.${scope}`) ?? (scope === 'agent' ? 'edit' : 'split');
    this.build();
    panels.add(this);
  }

  build() {
    this.root.classList.add('notes', `notes-${this.scope}`);
    this.root.innerHTML = `
      <aside class="notes-side">
        <div class="notes-side-head">
          <input type="search" data-q placeholder="Search notes...  ( / )" spellcheck="false" autocomplete="off" />
          <button class="btn small primary" data-new title="New note (Alt+N)">+ New</button>
        </div>
        ${this.scope === 'all' ? '<select class="notes-owner" data-owner title="Whose notes"></select>' : ''}
        <div class="chips notes-tags" data-tags></div>
        <div class="bulk-bar notes-bulk" data-bulk></div>
        <div class="notes-list" data-list></div>
      </aside>
      <section class="notes-main" data-main>
        <div class="notes-empty" data-empty></div>
        <div class="note" data-note hidden>
          <div class="note-head">
            <input class="note-title" data-title placeholder="Title" maxlength="200" spellcheck="false" />
            <span class="note-state" data-state></span>
          </div>
          <div class="note-bar" data-bar></div>
          <div class="note-banner" data-banner hidden></div>
          <div class="note-sealed" data-sealed hidden>
            ${ICON.lock}
            <b>This note is locked</b>
            <p class="muted">Its text is kept encrypted, and stays out of lists and search.</p>
            <button class="btn primary" data-act="unlock">Show the note</button>
          </div>
          <div class="note-body" data-body>
            <div class="note-editor" data-editor></div>
            <div class="note-preview md" data-preview></div>
          </div>
          <div class="note-atts" data-atts></div>
        </div>
      </section>`;
    const $ = (sel) => this.root.querySelector(sel);
    this.el = { bulk: $('[data-bulk]'), q: $('[data-q]'), owner: $('[data-owner]'), tags: $('[data-tags]'), list: $('[data-list]'), empty: $('[data-empty]'), note: $('[data-note]'), title: $('[data-title]'), state: $('[data-state]'), bar: $('[data-bar]'), banner: $('[data-banner]'), sealed: $('[data-sealed]'), body: $('[data-body]'), editor: $('[data-editor]'), preview: $('[data-preview]'), atts: $('[data-atts]') };

    let searchTimer = null;
    this.el.q.addEventListener('input', () => {
      this.filter.q = this.el.q.value.trim();
      clearTimeout(searchTimer);
      if (!this.filter.q) {
        this.hits = null;
        return this.renderList(true);
      }
      searchTimer = setTimeout(() => this.search(), 200);
    });
    this.el.q.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') this.el.list.querySelector('[data-id]')?.click();
    });
    this.el.owner?.addEventListener('change', () => {
      this.filter.owner = this.el.owner.value;
      localStorage.setItem('neximus.notes.owner', this.filter.owner);
      this.renderList(true);
    });
    this.root.querySelector('[data-new]').addEventListener('click', () => this.create());
    this.el.tags.addEventListener('click', (e) => {
      const tag = e.target.closest('[data-tag]')?.dataset.tag;
      if (tag === undefined) return;
      this.filter.tag = this.filter.tag === tag ? '' : tag;
      this.renderList(true);
    });
    this.bulk = this.makeBulk();
    // (before the list's own click: a click that toggles the selection is taken there and opens nothing)
    this.bulk.attach(this.el.list, this.el.bulk);
    this.el.list.addEventListener('keydown', (e) => {
      if ((e.key === 'Enter' || e.key === ' ') && e.target.matches('.note-item')) {
        e.preventDefault();
        e.target.click();
      }
    });
    this.el.list.addEventListener('click', (e) => {
      if (e.defaultPrevented || e.target.closest('.bulk-check')) return;
      const id = e.target.closest('[data-id]')?.dataset.id;
      if (!id || id === this.cur?.id) return;
      // phones: the note is under the list, so a picked note scrolls into view
      this.open(id).then(() => matchMedia('(max-width: 640px)').matches && this.cur?.id === id && this.el.note.scrollIntoView({ block: 'start', behavior: 'smooth' }));
    });
    this.el.title.addEventListener('input', () => this.changed());
    this.el.title.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        this.cm?.focus();
      }
    });
    this.el.bar.addEventListener('click', (e) => this.onBar(e));
    this.el.bar.addEventListener('change', (e) => {
      if (e.target.matches('[data-tags-input]')) this.saveTags(e.target.value);
      if (e.target.matches('[data-attach-input]')) {
        this.attach([...e.target.files]);
        e.target.value = '';
      }
      if (e.target.matches('[data-send-agent]')) localStorage.setItem('neximus.notes.sendTo', e.target.value);
    });
    this.el.bar.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && e.target.matches('[data-tags-input]')) {
        e.preventDefault();
        e.target.blur();
      }
    });
    this.el.sealed.addEventListener('click', (e) => {
      if (e.target.closest('[data-act="unlock"]')) this.open(this.cur.id, { unlock: true });
    });
    this.el.banner.addEventListener('click', (e) => this.onBar(e));
    this.el.preview.addEventListener('change', (e) => {
      const box = e.target.closest('input[data-line]');
      if (!box || !this.cm) return;
      const line = Number(box.dataset.line);
      const before = this.cm.lineText(line);
      if (before === undefined) return;
      const after = toggleTask(before, 0, box.checked);
      if (after !== before) this.cm.replaceLine(line, after);
    });
    this.el.atts.addEventListener('click', (e) => {
      const id = e.target.closest('[data-att]')?.dataset.att;
      if (id) this.viewAttachment(id);
    });
    // files dropped anywhere on the note become attachments
    this.el.note.addEventListener('dragover', (e) => {
      if (this.cur && !this.cur.sealed && e.dataTransfer?.types.includes('Files')) {
        e.preventDefault();
        this.el.note.classList.add('drop');
      }
    });
    this.el.note.addEventListener('dragleave', (e) => {
      if (!this.el.note.contains(e.relatedTarget)) this.el.note.classList.remove('drop');
    });
    this.el.note.addEventListener('drop', (e) => {
      this.el.note.classList.remove('drop');
      if (!e.dataTransfer?.files.length || !this.cur || this.cur.sealed) return;
      e.preventDefault();
      this.attach([...e.dataTransfer.files]);
    });
    this.root.addEventListener('keydown', (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
        e.preventDefault();
        this.flush().then(() => this.dirty || this.state('Saved'));
      } else if (e.altKey && e.key.toLowerCase() === 'n') {
        e.preventDefault();
        this.create();
      } else if (e.key === '/' && !e.target.closest('input, textarea, .cm-editor, select')) {
        e.preventDefault();
        this.el.q.focus();
      }
    });
    window.addEventListener('beforeunload', () => {
      if (this.dirty) this.flush();
    });
    this.update();
  }

  // ----- bulk actions (web/js/bulk.js): Pin, Unpin, Delete -----

  makeBulk() {
    const note = (id) => summaries.find((n) => n.id === id);
    const call = (action) => (ids) => req('POST', '/api/notes/bulk', { action, ids }).then((r) => r.results);
    // what is typed in the open note is saved first (a later save would bring a deleted note back)
    const flushed = (f) => async (ids, o) => {
      await this.flush();
      return f(ids, o);
    };
    const pin = (on) => ({
      name: on ? 'pin' : 'unpin',
      label: on ? 'Pin' : 'Unpin',
      verb: on ? 'Pinning' : 'Unpinning',
      applies: (id) => (!note(id) ? 'gone' : Boolean(note(id).pinned) === on ? (on ? 'already pinned' : 'not pinned') : true),
      chunk: 5,
      runMany: flushed(call(on ? 'pin' : 'unpin')),
    });
    return createBulk({
      one: 'note',
      many: 'notes',
      redraw: () => this.renderList(true),
      done: () => this.reload(),
      actions: [
        pin(true),
        pin(false),
        {
          name: 'delete',
          label: 'Delete',
          verb: 'Deleting',
          danger: true,
          subtitle: 'Deleted notes cannot be brought back: their earlier versions and attachments go with them.',
          applies: (id) => (note(id) ? true : 'gone'),
          warn: (id) => {
            const n = note(id);
            const w = [];
            if (n?.sync?.file) w.push(`kept as the file ${n.sync.file}: the file stays`);
            if (id === this.cur?.id) w.push('open in the editor');
            return w.join('; ') || null;
          },
          detail: (id) => {
            const n = note(id);
            const d = [];
            if (n?.locked) d.push('locked');
            if (n?.attachments) d.push(`${n.attachments} attachment${n.attachments === 1 ? '' : 's'}`);
            return d.join(', ') || null;
          },
          chunk: 5,
          runMany: flushed(call('delete')),
        },
      ],
    });
  }

  // After a bulk run: the list from the server (the live update may come later), the open note if it went.
  async reload() {
    try {
      const list = await req('GET', '/api/notes');
      setNotes(list);
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  // ----- which notes the list shows -----

  mine() {
    if (this.scope === 'agent') return this.agent ? summaries.filter((n) => n.agentId === this.agent.id) : [];
    if (this.filter.owner === 'global') return summaries.filter((n) => !n.agentId);
    if (this.filter.owner) return summaries.filter((n) => n.agentId === this.filter.owner);
    return summaries;
  }

  async search() {
    const q = this.filter.q;
    try {
      const hits = await req('GET', `/api/notes/search?q=${encodeURIComponent(q)}`);
      if (q !== this.filter.q) return;
      this.hits = new Map(hits.map((h) => [h.id, h.snippet]));
      this.renderList(true);
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  setAgent(agent) {
    const changed = agent?.id !== this.agent?.id;
    this.agent = agent;
    if (!changed) return this.update();
    this.flush();
    this.cur = null;
    this.filter.tag = '';
    this.update();
    const remembered = agent && localStorage.getItem(`neximus.notes.open.${agent.id}`);
    const first = this.mine()[0];
    const pick = (remembered && summaries.some((n) => n.id === remembered && n.agentId === agent.id) && remembered) || first?.id;
    if (pick) this.open(pick);
    else this.showNote();
  }

  // Called when the list from the server changes.
  update() {
    if (this.cur && !summaries.some((n) => n.id === this.cur.id)) {
      this.cur = null;
      this.dirty = false;
      this.showNote();
    }
    const summary = this.cur && summaries.find((n) => n.id === this.cur.id);
    // changed somewhere else (another window, a pull, an append): load it again when nothing here is unsaved
    if (summary && summary.updatedAt !== this.cur.updatedAt && !this.dirty && !this.busy && !this.cur.sealed) this.open(this.cur.id, { quiet: true });
    if (summary && !this.dirty && !this.busy && (summary.sync.conflict !== this.cur.sync?.conflict || summary.attachments !== this.cur.attachments?.length)) this.refresh();
    // the toolbar follows the agents (which of them run), unless something in it is being typed in
    const agentsKey = JSON.stringify(this.agents().map((a) => [a.id, a.name, isLive(a.status)]));
    if (agentsKey !== this.agentsKey) {
      this.agentsKey = agentsKey;
      if (this.cur && !this.el.bar.contains(document.activeElement)) this.renderBar();
    }
    this.renderList();
  }

  renderOwners() {
    if (!this.el.owner) return;
    const agents = this.agents();
    const counts = new Map();
    for (const n of summaries) counts.set(n.agentId, (counts.get(n.agentId) ?? 0) + 1);
    if (this.filter.owner && this.filter.owner !== 'global' && !agents.some((a) => a.id === this.filter.owner)) this.filter.owner = '';
    const opts = [['', `All notes (${summaries.length})`], ['global', `Global notes (${counts.get('') ?? 0})`], ...agents.map((a) => [a.id, `${a.name} (${counts.get(a.id) ?? 0})`])];
    const html = opts.map(([v, label]) => `<option value="${escapeHtml(v)}" ${v === this.filter.owner ? 'selected' : ''}>${escapeHtml(label)}</option>`).join('');
    if (this.el.owner.innerHTML !== html) this.el.owner.innerHTML = html;
  }

  renderList(force = false) {
    this.renderOwners();
    const mine = this.mine();
    const agents = new Map(this.agents().map((a) => [a.id, a]));
    const key = JSON.stringify([mine, this.filter, this.hits && [...this.hits], this.cur?.id, this.agent?.id, [...agents.keys()]]);
    if (!force && key === this.listKey) return;
    this.listKey = key;

    const tagCounts = new Map();
    for (const n of mine) for (const t of n.tags) tagCounts.set(t, (tagCounts.get(t) ?? 0) + 1);
    if (this.filter.tag && !tagCounts.has(this.filter.tag)) this.filter.tag = '';
    this.el.tags.innerHTML = [...tagCounts]
      .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
      .slice(0, 30)
      .map(([t, n]) => `<button class="chip ${t === this.filter.tag ? 'active' : ''}" data-tag="${escapeHtml(t)}">#${escapeHtml(t)} <b>${n}</b></button>`)
      .join('');

    let shown = mine;
    if (this.filter.tag) shown = shown.filter((n) => n.tags.includes(this.filter.tag));
    if (this.hits) shown = shown.filter((n) => this.hits.has(n.id));
    this.bulk.update(
      mine.map((n) => ({ id: n.id, label: n.title })),
      shown.map((n) => n.id),
    );
    this.el.bulk.innerHTML = this.bulk.barHtml();
    // while notes are selected the list shows the selection, else the open note
    const picking = this.bulk.selected().length > 0;

    if (!shown.length) {
      const who = this.scope === 'agent' ? (this.agent ? escapeHtml(this.agent.name) : '') : '';
      this.el.list.innerHTML = `<div class="notes-none">${
        this.filter.q || this.filter.tag ? 'No note matches.' : this.scope === 'agent' && !this.agent ? 'Select an agent.' : `<b>No notes${who ? ` for ${who}` : ''} yet.</b><br />Click <b>+ New</b> to write one.`
      }</div>`;
    } else {
      this.el.list.innerHTML = shown
        .map((n) => {
          const owner = this.scope === 'all' ? (n.agentId ? agents.get(n.agentId) : null) : undefined;
          const snippet = this.hits?.get(n.id) || n.excerpt;
          const tasks = n.checklist.open + n.checklist.done;
          return `
          <div class="note-item ${picking ? this.bulk.rowClass(n.id) : n.id === this.cur?.id ? 'active' : ''}" role="button" tabindex="0" data-id="${escapeHtml(n.id)}" data-bulk-row="${escapeHtml(n.id)}">
            <span class="note-item-title">${this.bulk.checkHtml(n.id)}${n.pinned ? `<i class="ni pin" title="Pinned">${ICON.pin}</i>` : ''}${n.locked ? `<i class="ni lock" title="Locked">${ICON.lock}</i>` : ''}<b>${escapeHtml(n.title)}</b></span>
            ${snippet ? `<span class="note-item-text">${escapeHtml(snippet)}</span>` : n.locked ? '<span class="note-item-text muted">Locked</span>' : ''}
            <span class="note-item-meta">
              ${owner !== undefined ? `<span class="tag ${owner ? 'type' : ''}" ${owner ? '' : 'title="Not tied to an agent"'}>${owner ? escapeHtml(owner.name) : 'Global'}</span>` : ''}
              ${n.tags.slice(0, 3).map((t) => `<span class="note-tag">#${escapeHtml(t)}</span>`).join('')}
              ${tasks ? `<span class="muted" title="Checklist">☑ ${n.checklist.done}/${tasks}</span>` : ''}
              ${n.attachments ? `<span class="muted" title="Attachments">${ICON.clip}${n.attachments}</span>` : ''}
              ${n.sync.file ? `<span class="${n.sync.conflict || n.sync.error ? 'bad' : 'muted'}" title="Written to ${escapeHtml(n.sync.file)}">${ICON.file}</span>` : ''}
              <span class="spacer"></span><span class="muted">${ago(n.updatedAt)}</span>
            </span>
          </div>`;
        })
        .join('');
    }
    if (!this.cur) this.showNote();
  }

  // ----- opening and creating -----

  async create() {
    await this.flush();
    let agentId = '';
    if (this.scope === 'agent') {
      if (!this.agent) return toast('Select an agent first.');
      agentId = this.agent.id;
    } else if (this.filter.owner && this.filter.owner !== 'global') agentId = this.filter.owner;
    try {
      const note = await req('POST', '/api/notes', { agentId, title: 'Untitled', body: '', tags: this.filter.tag ? [this.filter.tag] : [] });
      summaries = [{ ...note, excerpt: '', checklist: { open: 0, done: 0 }, attachments: 0, sync: note.sync }, ...summaries.filter((n) => n.id !== note.id)];
      await this.open(note.id, { view: note });
      this.el.title.select();
      this.el.title.focus();
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  // view: the note already fetched; unlock: show a locked note's text; quiet: keep the cursor (a live update)
  async open(id, { view = null, unlock = false, quiet = false } = {}) {
    if (this.cur?.id !== id) await this.flush();
    let note = view;
    try {
      note ??= await req('GET', noteUrl(id, unlock || (this.cur?.id === id && !this.cur.sealed) ? '?unlock=1' : ''));
    } catch (err) {
      if (!quiet) toast(err.message, 'error');
      return;
    }
    if (this.dirty && this.cur?.id === id) return; // typed meanwhile: what is typed wins, and saves
    const same = this.cur?.id === id;
    this.cur = note;
    this.dirty = false;
    if (this.scope === 'agent' && this.agent) localStorage.setItem(`neximus.notes.open.${this.agent.id}`, id);
    else localStorage.setItem('neximus.notes.open', id);
    await this.showNote({ keepCursor: same && quiet });
    this.renderList(true);
  }

  // Draws the open note (or the empty state).
  async showNote({ keepCursor = false } = {}) {
    const note = this.cur;
    this.el.note.hidden = !note;
    this.el.empty.hidden = Boolean(note);
    if (!note) {
      const agentNote = this.scope === 'agent';
      this.el.empty.innerHTML = `<div><b>${agentNote && this.agent ? `Notes of ${escapeHtml(this.agent.name)}` : 'Notes'}</b>
        <p>Markdown notes${agentNote ? ' for this agent' : ', global or for an agent'}: pin, tag and search them, attach files, send them to a CLI as a prompt, turn their checklists into todos${agentNote ? ', or keep one as a file in the agent folder (e.g. CLAUDE.md)' : ''}.</p>
        <button class="btn primary" data-empty-new>+ New note</button></div>`;
      this.el.empty.querySelector('[data-empty-new]').onclick = () => this.create();
      return;
    }
    if (document.activeElement !== this.el.title) this.el.title.value = note.title === 'Untitled' && !note.body ? '' : note.title;
    this.el.title.placeholder = 'Untitled';
    this.el.title.readOnly = note.sealed;
    this.el.sealed.hidden = !note.sealed;
    this.el.body.hidden = note.sealed;
    this.el.body.dataset.mode = this.mode;
    this.renderBar();
    this.renderBanner();
    this.renderAtts();
    this.state(note.sealed ? '' : `Saved · ${ago(note.updatedAt)}`);
    if (note.sealed) return;
    await this.ensureEditor();
    if (this.cur !== note) return;
    this.loading = true;
    // another note starts its own undo history; the same note, changed elsewhere, keeps the cursor
    this.cm.setValue(note.body, keepCursor ? { keepPosition: true } : { resetHistory: true });
    this.loading = false;
    this.renderPreview();
    requestAnimationFrame(() => this.cm?.refresh());
  }

  // Re-reads the open note's attachments and file state, keeping the text being edited.
  async refresh() {
    if (!this.cur || this.cur.sealed) return;
    try {
      const fresh = await req('GET', noteUrl(this.cur.id, '?unlock=1'));
      if (!this.cur || fresh.id !== this.cur.id) return;
      Object.assign(this.cur, { attachments: fresh.attachments, sync: fresh.sync, file: fresh.file, versions: fresh.versions });
      this.renderBar();
      this.renderBanner();
      this.renderAtts();
    } catch {
      // the next update tries again
    }
  }

  async ensureEditor() {
    if (this.cm) return;
    this.editorLoading ??= createEditor(this.el.editor, {
      value: '',
      language: 'markdown',
      preview: false, // the note has its own preview beside the editor
      toolbar: true,
      lineNumbers: false,
      wrap: true,
      autocomplete: false,
      statusBar: 'mini',
      className: 'note-cm',
      keys: { 'Mod-s': () => this.flush() },
      domEvents: {
        // an image pasted from the clipboard becomes an attachment
        paste: (e) => {
          const files = [...(e.clipboardData?.files ?? [])];
          if (!files.length) return false;
          e.preventDefault();
          this.attach(files);
          return true;
        },
        drop: (e) => {
          if (e.dataTransfer?.files.length) e.preventDefault();
          return false;
        },
      },
      onChange: () => {
        if (!this.loading) this.changed();
      },
    })
      .then((ed) => (this.cm = ed))
      .catch((err) => {
        this.editorLoading = null;
        toast(err.message, 'error');
      });
    await this.editorLoading;
  }

  // ----- saving -----

  state(text, cls = '') {
    this.el.state.textContent = text;
    this.el.state.className = `note-state ${cls}`;
  }

  changed() {
    if (!this.cur || this.cur.sealed) return;
    this.dirty = true;
    this.state('Unsaved…', 'busy');
    clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => this.flush(), SAVE_DELAY);
    clearTimeout(this.previewTimer);
    this.previewTimer = setTimeout(() => this.renderPreview(), 120);
  }

  // Saves what is typed (if anything). Resolves when every save so far is done.
  flush() {
    clearTimeout(this.saveTimer);
    if (this.dirty && this.cur && !this.cur.sealed && this.cm) {
      this.dirty = false;
      const body = this.cm.getValue();
      const title = this.el.title.value;
      this.put({ title, body }, { text: true });
    }
    return this.chain;
  }

  // One change at a time, each on top of the note as the previous one left it.
  put(changes, { text = false, force = false } = {}) {
    const id = this.cur?.id;
    if (!id) return this.chain;
    this.busy++;
    if (text) this.state('Saving…', 'busy');
    this.chain = this.chain.then(async () => {
      try {
        const base = this.cur?.id === id ? this.cur.updatedAt : undefined;
        const view = await req('PUT', noteUrl(id, force ? '?force=1' : ''), { ...changes, ...(base && !force ? { baseUpdatedAt: base } : {}) });
        if (this.cur?.id !== id) return;
        const { body, ...rest } = view;
        Object.assign(this.cur, rest, { sealed: false });
        if (changes.locked !== undefined || changes.tags !== undefined || changes.pinned !== undefined) this.renderBar();
        if (document.activeElement !== this.el.title && view.title !== 'Untitled') this.el.title.value = view.title;
        this.renderBanner();
        if (!this.dirty) this.state(`Saved · ${new Date(view.updatedAt).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`, 'ok');
      } catch (err) {
        if (this.cur?.id !== id) return toast(`A note could not be saved: ${err.message}`, 'error');
        if (err.status === 409 && !force) {
          this.conflict = changes;
          this.renderBanner();
          this.state('Not saved', 'bad');
        } else {
          toast(err.message, 'error');
          this.state('Not saved', 'bad');
          if (text) this.dirty = true;
        }
      } finally {
        this.busy--;
      }
    });
    return this.chain;
  }

  saveTags(value) {
    this.flush();
    this.put({ tags: value });
  }

  // ----- the toolbar -----

  sendAgents() {
    return this.agents();
  }

  renderBar() {
    const n = this.cur;
    if (!n) return;
    const sealed = n.sealed;
    const agentNote = Boolean(n.agentId);
    const agents = this.sendAgents();
    const remembered = localStorage.getItem('neximus.notes.sendTo');
    const target = agentNote ? agents.find((a) => a.id === n.agentId) : agents.find((a) => a.id === remembered) ?? agents.find((a) => isLive(a.status)) ?? agents[0];
    const running = target && isLive(target.status);
    const sync = n.sync ?? {};
    const btn = (act, label, title, extra = '') => `<button class="btn small ${extra}" data-act="${act}" title="${escapeHtml(title)}" ${sealed && !['pin', 'lock', 'delete'].includes(act) ? 'disabled' : ''}>${label}</button>`;
    this.el.bar.innerHTML = `
      <div class="seg" role="group" aria-label="View">${Object.entries(MODES).map(([k, label]) => `<button data-act="mode" data-mode="${k}" class="${k === this.mode ? 'active' : ''}" ${sealed ? 'disabled' : ''}>${label}</button>`).join('')}</div>
      ${btn('pin', `${ICON.pin}`, n.pinned ? 'Unpin' : 'Pin to the top', `icon toggle ${n.pinned ? 'on' : ''}`)}
      ${btn('lock', `${ICON.lock}`, n.locked ? 'Unlock: keep the text unencrypted again' : 'Lock: keep the text encrypted, out of lists and search', `icon toggle ${n.locked ? 'on' : ''}`)}
      <input class="note-tags-input" data-tags-input value="${escapeHtml(n.tags.join(', '))}" placeholder="#tags, comma separated" spellcheck="false" ${sealed ? 'disabled' : ''} />
      <span class="spacer"></span>
      ${agentNote ? '' : `<select class="note-send-agent" data-send-agent title="The agent to send to" ${sealed ? 'disabled' : ''}>${agents.map((a) => `<option value="${escapeHtml(a.id)}" ${a.id === target?.id ? 'selected' : ''}>${escapeHtml(a.name)}${isLive(a.status) ? '' : ' (off)'}</option>`).join('') || '<option value="">No agents</option>'}</select>`}
      ${btn('send', 'Send &#9656;', running ? `Type ${agentNote ? 'the note' : 'it'} (or the selected text) into ${target.name}'s CLI and press Enter` : 'Switch the agent ON to send to it', 'primary')}
      ${btn('paste', 'Paste', 'Type it into the CLI without pressing Enter: add your own words, then send')}
      ${btn('todos', '&#9745; Todos', 'Turn the open "- [ ]" lines into todos of the agent')}
      <label class="btn small ${sealed ? 'disabled' : ''}" title="Attach files (or drop / paste them into the note)">${ICON.clip}<input type="file" multiple hidden data-attach-input ${sealed ? 'disabled' : ''} /></label>
      ${btn('versions', `History${n.versions ? ` <b>${n.versions}</b>` : ''}`, 'Earlier versions of this note')}
      ${agentNote ? btn('sync', `${ICON.file}${sync.file ? escapeHtml(sync.file) : 'File'}`, sync.file ? `Written to ${sync.file} in the agent folder` : 'Keep this note as a file in the agent folder (e.g. NOTES.md or CLAUDE.md)', `${sync.conflict || sync.error ? 'warn' : sync.file ? 'on' : ''}`) : ''}
      ${btn('delete', 'Delete', 'Delete this note', 'danger')}`;
    for (const b of this.el.bar.querySelectorAll('[data-act="send"], [data-act="paste"]')) if (!running && !sealed) b.disabled = true;
  }

  renderBanner() {
    const n = this.cur;
    const b = this.el.banner;
    let html = '';
    if (n && this.conflict) {
      html = `<span><b>This note was changed somewhere else</b> (another window, or the file). What you typed is not saved yet.</span>
        <button class="btn small" data-act="theirs">Load the saved note</button><button class="btn small primary" data-act="mine">Keep mine</button>`;
    } else if (n?.sync?.conflict) {
      html = `<span><b>${escapeHtml(n.sync.file)} has other text</b> than this note. Nothing is written until you choose.</span>
        <button class="btn small" data-act="pull">Use the file</button><button class="btn small primary" data-act="push-force">Overwrite the file</button>`;
    } else if (n?.file?.changed) {
      html = `<span><b>${escapeHtml(n.sync.file)} was changed outside Neximus.</b> Your next edit would ask before writing over it.</span>
        <button class="btn small primary" data-act="pull">Load the file</button><button class="btn small" data-act="push-force">Overwrite the file</button>`;
    } else if (n?.sync?.error) {
      html = `<span class="bad">${escapeHtml(n.sync.error)}</span><button class="btn small" data-act="push">Try again</button>`;
    }
    b.innerHTML = html;
    b.hidden = !html;
  }

  renderPreview() {
    if (!this.cur || this.cur.sealed || this.mode === 'edit' || !this.cm) return;
    const id = this.cur.id;
    this.el.preview.innerHTML = renderMarkdown(this.cm.getValue(), { url: (u) => attUrl(id, u.slice(4)) }) || '<p class="muted">Nothing to preview yet.</p>';
  }

  renderAtts() {
    const n = this.cur;
    const list = n && !n.sealed ? n.attachments ?? [] : [];
    this.el.atts.hidden = !list.length;
    this.el.atts.innerHTML = list
      .map((a) => `<button class="note-att" data-att="${escapeHtml(a.id)}" title="${escapeHtml(a.name)} · ${formatBytes(a.size)}">
          ${a.kind === 'image' ? `<img src="${attUrl(n.id, a.id)}" alt="" loading="lazy" />` : `<span class="note-att-ico">${escapeHtml((a.name.split('.').pop() || 'file').slice(0, 4).toUpperCase())}</span>`}
          <span class="note-att-name">${escapeHtml(a.name)}</span><small>${formatBytes(a.size)}</small></button>`)
      .join('');
  }

  async onBar(e) {
    const b = e.target.closest('[data-act]');
    if (!b || b.disabled || !this.cur) return;
    const n = this.cur;
    const act = b.dataset.act;
    if (act === 'mode') {
      this.mode = b.dataset.mode;
      localStorage.setItem(`neximus.notes.mode.${this.scope}`, this.mode);
      this.el.body.dataset.mode = this.mode;
      this.renderBar();
      this.renderPreview();
      requestAnimationFrame(() => this.cm?.refresh());
    } else if (act === 'pin') {
      await this.flush();
      this.put({ pinned: !n.pinned });
    } else if (act === 'lock') {
      if (n.sealed) return toast('Show the note first, then unlock it.');
      await this.flush();
      await this.put({ locked: !n.locked, body: this.cm?.getValue() ?? '' });
      toast(this.cur?.locked ? 'Locked: the text is kept encrypted. Attachments are not encrypted.' : 'Unlocked', 'ok');
    } else if (act === 'send' || act === 'paste') {
      await this.flush();
      const agentId = n.agentId || this.el.bar.querySelector('[data-send-agent]')?.value;
      const text = this.cm?.getSelection() || undefined;
      try {
        const r = await req('POST', noteUrl(n.id, '/send'), { agentId, text, submit: act === 'send' });
        toast(`${act === 'send' ? 'Sent' : 'Pasted'} ${text ? 'the selection' : 'the note'} to ${r.agentName}`, 'ok');
      } catch (err) {
        toast(err.message, 'error');
      }
    } else if (act === 'todos') {
      await this.flush();
      const agentId = n.agentId || this.el.bar.querySelector('[data-send-agent]')?.value;
      try {
        const r = await req('POST', noteUrl(n.id, '/todos'), { agentId });
        const name = this.agents().find((a) => a.id === r.agentId)?.name ?? 'the agent';
        toast(r.created ? `${r.created} todo${r.created === 1 ? '' : 's'} added for ${name}${r.skipped ? ` (${r.skipped} already there)` : ''}` : `${name} already has these todos`, r.created ? 'ok' : '');
      } catch (err) {
        toast(err.message, 'error');
      }
    } else if (act === 'versions') {
      await this.flush();
      this.openVersions();
    } else if (act === 'sync') {
      await this.flush();
      this.openSync();
    } else if (act === 'delete') {
      if (!b.classList.contains('confirm')) {
        b.classList.add('confirm');
        b.textContent = 'Sure? Delete';
        setTimeout(() => b.isConnected && (b.classList.remove('confirm'), (b.textContent = 'Delete')), 3000);
        return;
      }
      clearTimeout(this.saveTimer);
      this.dirty = false;
      try {
        await req('DELETE', noteUrl(n.id));
        this.cur = null;
        summaries = summaries.filter((x) => x.id !== n.id);
        const next = this.mine()[0];
        if (next) this.open(next.id);
        else this.showNote();
        toast('Note deleted', 'ok');
      } catch (err) {
        toast(err.message, 'error');
      }
    } else if (act === 'theirs') {
      this.conflict = null;
      this.dirty = false;
      this.open(n.id);
    } else if (act === 'mine') {
      const changes = { title: this.el.title.value, body: this.cm?.getValue() ?? '', ...this.conflict };
      this.conflict = null;
      this.put({ ...changes, body: this.cm?.getValue() ?? changes.body }, { text: true, force: true });
    } else if (act === 'pull' || act === 'push' || act === 'push-force') {
      await this.flush();
      try {
        const view = await req('POST', noteUrl(n.id, act === 'pull' ? '/sync/pull' : `/sync/push${act === 'push-force' ? '?force=1' : ''}`));
        this.cur = view;
        await this.showNote({ keepCursor: act !== 'pull' });
        toast(act === 'pull' ? `Loaded ${view.sync.file}` : `Wrote ${view.sync.file}`, 'ok');
      } catch (err) {
        toast(err.message, 'error');
      }
    }
  }

  // ----- attachments -----

  async attach(files) {
    const n = this.cur;
    if (!n || n.sealed || !files.length) return;
    for (const file of files) {
      this.state(`Uploading ${file.name || 'image'}…`, 'busy');
      try {
        const att = await upload(n.id, file);
        if (this.cur?.id !== n.id) continue;
        this.cur.attachments = [...(this.cur.attachments ?? []), att];
        this.renderAtts();
        // a link to it where the cursor is
        if (this.cm) {
          const link = `${att.kind === 'image' ? '!' : ''}[${att.name.replace(/[[\]]/g, '')}](att:${att.id})`;
          // where the cursor is while typing; at the end of the note when the file came from elsewhere
          if (!this.cm.hasFocus()) this.cm.setCursor(this.cm.length);
          const n = this.cm.lineOf(this.cm.cursor);
          const ch = this.cm.cursor - this.cm.lineStart(n);
          this.cm.replaceSelection(`${this.cm.lineText(n).trim() && ch > 0 ? '\n' : ''}${link}\n`);
        }
      } catch (err) {
        toast(`${file.name}: ${err.message}`, 'error');
      }
    }
    if (!this.dirty) this.state('Saved', 'ok');
  }

  viewAttachment(id) {
    const n = this.cur;
    const a = n?.attachments?.find((x) => x.id === id);
    if (!a) return;
    const src = attUrl(n.id, a.id);
    const media = {
      image: `<img src="${src}" alt="${escapeHtml(a.name)}" />`,
      video: `<video src="${src}" controls></video>`,
      audio: `<audio src="${src}" controls></audio>`,
      pdf: `<iframe src="${src}" title="${escapeHtml(a.name)}"></iframe>`,
      text: '<pre class="att-text">Loading…</pre>',
      other: `<div class="att-none">${ICON.file}<p>This kind of file cannot be shown here.</p><a class="btn primary" href="${attUrl(n.id, a.id, true)}">Download ${escapeHtml(a.name)}</a></div>`,
    }[a.kind] ?? '';
    const dlg = dialog('att-dialog', `
      <div class="att-head"><b>${escapeHtml(a.name)}</b><span class="muted">${formatBytes(a.size)} · ${escapeHtml(a.type)}</span><span class="spacer"></span>
        <button class="btn small" data-a="insert" ${n.sealed ? 'disabled' : ''}>Insert link</button>
        <a class="btn small" href="${attUrl(n.id, a.id, true)}">Download</a>
        <a class="btn small" href="${src}" target="_blank" rel="noopener">Open in a tab</a>
        <button class="btn small danger" data-a="delete">Delete</button>
        <button class="btn small" data-close>&#10005;</button></div>
      <div class="att-view att-${a.kind}">${media}</div>`);
    if (a.kind === 'text') {
      fetch(src)
        .then((r) => r.text())
        .then((t) => (dlg.querySelector('.att-text').textContent = t.length > 2_000_000 ? `${t.slice(0, 2_000_000)}\n\n… (cut off: download it to see all)` : t))
        .catch((err) => (dlg.querySelector('.att-text').textContent = err.message));
    }
    dlg.addEventListener('click', async (e) => {
      const act = e.target.closest('[data-a]')?.dataset.a;
      if (act === 'insert' && this.cm) {
        this.cm.replaceSelection(`${a.kind === 'image' ? '!' : ''}[${a.name.replace(/[[\]]/g, '')}](att:${a.id})`);
        dlg.close();
        this.cm.focus();
      } else if (act === 'delete') {
        const b = e.target.closest('[data-a]');
        if (!b.classList.contains('confirm')) {
          b.classList.add('confirm');
          b.textContent = 'Sure? Delete';
          return;
        }
        try {
          await req('DELETE', attUrl(n.id, a.id));
          if (this.cur?.id === n.id) {
            this.cur.attachments = this.cur.attachments.filter((x) => x.id !== a.id);
            this.renderAtts();
          }
          dlg.close();
          toast(`${a.name} deleted. Links to it in the text no longer work.`, 'ok');
        } catch (err) {
          toast(err.message, 'error');
        }
      }
    });
  }

  // ----- versions -----

  async openVersions() {
    const n = this.cur;
    const dlg = dialog('versions-dialog', `
      <h3>History</h3>
      <p class="muted">A version is kept when you start editing after a pause, before a restore or a file is read, and whenever you click <b>Save a version now</b>. The newest 50 are kept.</p>
      <div class="versions">
        <div class="versions-list" data-vlist><p class="muted">Loading…</p></div>
        <div class="versions-view md" data-vview><p class="muted">Pick a version to see it.</p></div>
      </div>
      <div class="dialog-actions">
        <button class="btn" data-v="save">Save a version now</button>
        <span class="spacer"></span>
        <button class="btn" data-close>Close</button>
        <button class="btn primary" data-v="restore" disabled>Restore this version</button>
      </div>`);
    let picked = null;
    const load = async () => {
      try {
        const list = await req('GET', noteUrl(n.id, '/versions'));
        dlg.querySelector('[data-vlist]').innerHTML = list.length
          ? list.map((v) => `<button class="version" data-vid="${v.id}"><b>${new Date(v.at).toLocaleString()}</b><span class="muted">${escapeHtml(REASONS[v.reason] ?? v.reason)}${v.size != null ? ` · ${v.size.toLocaleString()} chars` : ''}${v.locked ? ' · locked' : ''}</span><small>${escapeHtml(v.title)}</small></button>`).join('')
          : '<p class="muted">No earlier versions yet.</p>';
      } catch (err) {
        toast(err.message, 'error');
      }
    };
    await load();
    dlg.addEventListener('click', async (e) => {
      const vid = e.target.closest('[data-vid]')?.dataset.vid;
      if (vid) {
        for (const el of dlg.querySelectorAll('[data-vid]')) el.classList.toggle('active', el.dataset.vid === vid);
        try {
          picked = await req('GET', noteUrl(n.id, `/versions/${vid}`));
          dlg.querySelector('[data-vview]').innerHTML = `<h1>${escapeHtml(picked.title)}</h1>${renderMarkdown(picked.body, { url: (u) => attUrl(n.id, u.slice(4)) })}`;
          dlg.querySelector('[data-v="restore"]').disabled = false;
        } catch (err) {
          toast(err.message, 'error');
        }
      }
      const act = e.target.closest('[data-v]')?.dataset.v;
      if (act === 'save') {
        await this.flush();
        try {
          await req('POST', noteUrl(n.id, '/versions'));
          toast('Version saved', 'ok');
          await load();
          if (this.cur?.id === n.id) this.refresh();
        } catch (err) {
          toast(err.message, 'error');
        }
      } else if (act === 'restore' && picked) {
        await this.flush();
        try {
          const view = await req('POST', noteUrl(n.id, `/versions/${picked.id}/restore`));
          dlg.close();
          this.cur = view;
          await this.showNote();
          toast('Restored. What the note held before is kept in its history.', 'ok');
        } catch (err) {
          toast(err.message, 'error');
        }
      }
    });
  }

  // ----- a file in the agent folder -----

  openSync() {
    const n = this.cur;
    const agent = this.agents().find((a) => a.id === n.agentId);
    const sync = n.sync ?? {};
    const dlg = dialog('sync-dialog', `
      <form method="dialog" autocomplete="off">
        <h3>Keep as a file</h3>
        <p class="muted">Every change of this note is written to a file in <code>${escapeHtml(agent?.folder ?? 'the agent folder')}</code>, so the agent can read it. Use <code>CLAUDE.md</code> (Claude Code), <code>AGENTS.md</code> (Codex) or <code>GEMINI.md</code> (Gemini CLI) to give it to the agent as instructions. A file with other text is never overwritten without asking.</p>
        <label class="field"><span>File in the agent folder</span>
          <input data-file value="${escapeHtml(sync.file || 'NOTES.md')}" placeholder="NOTES.md" spellcheck="false" list="note-sync-names" />
          <datalist id="note-sync-names"><option value="NOTES.md"></option><option value="CLAUDE.md"></option><option value="AGENTS.md"></option><option value="GEMINI.md"></option><option value="docs/notes.md"></option></datalist>
        </label>
        ${sync.file ? `<p class="muted">Now: <code>${escapeHtml(n.file?.path ?? sync.file)}</code>${sync.at ? ` · last written ${ago(sync.at)}` : ''}${n.file && !n.file.exists ? ' · the file does not exist (yet)' : ''}</p>` : ''}
        ${n.locked ? '<p class="form-error">A locked note is not written to a file. Unlock it first.</p>' : ''}
        <div class="dialog-actions">
          ${sync.file ? '<button type="button" class="btn danger" data-s="off">Stop writing the file</button>' : ''}
          <span class="spacer"></span>
          <button type="button" class="btn" data-close>Cancel</button>
          <button type="submit" class="btn primary" data-s="on" ${n.locked ? 'disabled' : ''}>${sync.file ? 'Save' : 'Write the file'}</button>
        </div>
      </form>`);
    dlg.querySelector('form').addEventListener('submit', (e) => e.preventDefault());
    dlg.addEventListener('click', async (e) => {
      const act = e.target.closest('[data-s]')?.dataset.s;
      if (!act) return;
      try {
        const view = await req('PUT', noteUrl(n.id, '/sync'), { file: act === 'off' ? '' : dlg.querySelector('[data-file]').value });
        dlg.close();
        if (this.cur?.id !== n.id) return;
        Object.assign(this.cur, { sync: view.sync, file: view.file, updatedAt: view.updatedAt });
        this.renderBar();
        this.renderBanner();
        toast(act === 'off' ? 'The note is no longer written to a file (the file stays).' : view.sync.conflict ? `${view.sync.file} already has other text: choose which to keep.` : view.sync.error || `Written to ${view.sync.file}`, view.sync.error ? 'error' : 'ok');
      } catch (err) {
        toast(err.message, 'error');
      }
    });
  }

  // The panel is shown again (its editor may have been hidden while it was laid out).
  shown() {
    requestAnimationFrame(() => this.cm?.refresh());
    if (!this.cur) {
      const remembered = this.scope === 'all' ? localStorage.getItem('neximus.notes.open') : null;
      const pick = (remembered && this.mine().some((x) => x.id === remembered) && remembered) || this.mine()[0]?.id;
      if (pick) this.open(pick);
    }
  }

  focusSearch() {
    this.el.q.focus();
  }
}

// ---------- saving terminal output into a note ----------

// agent: whose CLI it came from; text: the selection, or what the terminal holds.
export function saveOutputToNote(agent, text) {
  const own = notesOf(agent.id);
  const global = summaries.filter((n) => !n.agentId);
  const stamp = new Date().toLocaleString();
  const option = (n) => `<option value="${escapeHtml(n.id)}">${escapeHtml(n.title)}${n.locked ? ' (locked)' : ''}</option>`;
  const dlg = dialog('capture-dialog', `
    <form method="dialog" autocomplete="off">
      <h3>Save to a note</h3>
      <label class="field"><span>Output of ${escapeHtml(agent.name)} <small class="muted">(edit before saving if you like)</small></span>
        <textarea data-text rows="12" spellcheck="false"></textarea></label>
      <div class="shell-options">
        <label class="shell-option"><input type="radio" name="capture-to" value="new" checked /><span><b>A new note of ${escapeHtml(agent.name)}</b>
          <input data-title value="${escapeHtml(`Output of ${agent.name} · ${stamp}`)}" maxlength="200" /></span></label>
        <label class="shell-option"><input type="radio" name="capture-to" value="append" ${own.length + global.length ? '' : 'disabled'} /><span><b>Add to the end of</b>
          <select data-note>${own.length ? `<optgroup label="${escapeHtml(agent.name)}">${own.map(option).join('')}</optgroup>` : ''}${global.length ? `<optgroup label="Global notes">${global.map(option).join('')}</optgroup>` : ''}</select></span></label>
      </div>
      <label class="check"><input type="checkbox" data-fence checked /><span>As a code block (keeps spacing and alignment)</span></label>
      <div class="dialog-actions"><span class="spacer"></span><button type="button" class="btn" data-close>Cancel</button><button type="submit" class="btn primary">Save</button></div>
    </form>`);
  dlg.querySelector('[data-text]').value = text;
  dlg.querySelector('[data-note]').addEventListener('focus', () => (dlg.querySelector('input[value="append"]').checked = true));
  dlg.querySelector('[data-title]').addEventListener('focus', () => (dlg.querySelector('input[value="new"]').checked = true));
  dlg.querySelector('form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const raw = dlg.querySelector('[data-text]').value.replace(/\s+$/, '');
    if (!raw) return toast('Nothing to save.');
    const fenced = dlg.querySelector('[data-fence]').checked;
    const longest = Math.max(2, ...(raw.match(/`+/g) ?? []).map((m) => m.length));
    const block = fenced ? `${'`'.repeat(longest + 1)}text\n${raw}\n${'`'.repeat(longest + 1)}` : raw;
    const to = dlg.querySelector('input[name="capture-to"]:checked').value;
    try {
      if (to === 'new') {
        await req('POST', '/api/notes', { agentId: agent.id, title: dlg.querySelector('[data-title]').value, body: `${block}\n`, tags: ['output'] });
        toast(`Saved as a new note of ${agent.name}`, 'ok');
      } else {
        const id = dlg.querySelector('[data-note]').value;
        await req('POST', noteUrl(id, '/append'), { text: block, heading: `### Output of ${agent.name} · ${stamp}` });
        toast('Added to the note', 'ok');
      }
      dlg.close();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
}
