// The file manager beside an agent's CLI (its CLI tab): a folder tree of the agent's folder on the left of the
// terminal (resizable, Ctrl+B hides it), files opened in the CodeMirror editor above the terminal, git badges, a
// fuzzy file finder (Ctrl+P), a text search, and live marks on what the agent just changed. Everything is relative to
// the agent's folder; the server refuses paths outside it (server/agent-files.js).
//
//   agentFiles.init({ meta, term, openFilesMenu })   term(): the window's live terminal or null
//   agentFiles.show(agent) / agentFiles.hide()       the CLI tab is shown / left
import { api } from './api.js';
import { createEditor, fileWarning } from './editor/code-editor.js';
import { ask } from './files.js';
import { openGit } from './git.js';
import { closeMenu, contextMenu, copyText } from './sql-api.js';
import { apiSudo } from './sudo.js';
import { escapeHtml, formatBytes, toast } from './ui.js';

const $ = (id) => document.getElementById(id);
const DRAG_TYPE = 'application/x-neximus-agent-file';
const FLASH_MS = 4000;
const NARROW = 720; // below this width (of the CLI tab) the tree is a drawer over the terminal

const pref = {
  get(key, fallback) {
    try {
      const v = localStorage.getItem(`neximus.afm.${key}`);
      return v === null ? fallback : JSON.parse(v);
    } catch {
      return fallback;
    }
  },
  set(key, value) {
    try {
      localStorage.setItem(`neximus.afm.${key}`, JSON.stringify(value));
    } catch {
      // not remembered
    }
  },
};

let deps = { meta: () => ({}), term: () => null, openFilesMenu: () => {} };
let agent = null; // the agent shown
let state = null; // the state of that agent, see stateOf()
const states = new Map(); // agent id -> state (open files survive switching agents)
let narrow = false;
let wired = false;

const url = (sub, params = {}) => {
  const q = new URLSearchParams(params).toString();
  return `/api/agents/${encodeURIComponent(agent.id)}/files/${sub}${q ? `?${q}` : ''}`;
};
const join = (dir, name) => (dir ? `${dir}/${name}` : name);
const parentOf = (rel) => (rel.includes('/') ? rel.slice(0, rel.lastIndexOf('/')) : '');
const baseName = (rel) => rel.slice(rel.lastIndexOf('/') + 1);

function stateOf(a) {
  let s = states.get(a.id);
  if (!s) {
    s = {
      id: a.id,
      root: '', // the real agent folder (from the server)
      dirs: new Map(), // rel -> { entries, loading, error }
      open: new Set(pref.get(`open.${a.id}`, [])), // expanded folders
      selected: '',
      flash: new Map(), // rel -> until (ms)
      git: null, // { repoRel: Map(rel -> letter), prefix, root }
      tabs: [], // { rel, ed, host, original, mtime, saving, stale }
      active: null,
      restore: pref.get(`tabs.${a.id}`, null), // { files: [rel], active } the tabs that were open last time
      side: 'tree', // 'tree' | 'search'
      search: { q: '', caseSensitive: false, regex: false, results: null, busy: false, engine: '' },
      error: '',
      source: null, // EventSource of the watcher
      poll: null,
    };
    states.set(a.id, s);
  }
  return s;
}

// ---------- showing ----------

export const agentFiles = {
  init(options) {
    deps = { ...deps, ...options };
    wire();
  },

  show(a) {
    if (!a) return;
    wire();
    const changed = agent?.id !== a.id;
    if (changed) stopWatch();
    agent = a;
    state = stateOf(a);
    $('afm-split').dataset.agent = a.id;
    applyLayout();
    if (changed || !state.dirs.has('')) {
      renderPanel();
      renderTabs();
      loadDir('');
      for (const dir of state.open) if (dir) loadDir(dir, { quiet: true });
      refreshGit();
    } else {
      renderTree();
      renderTabs();
    }
    startWatch();
    if (state.restore) restoreTabs(state);
  },

  // the folder picked in the tree of agent `id` (relative; '' for the agent folder), for "Open terminal"
  selectedDir(id) {
    const s = states.get(id);
    if (!s?.selected) return '';
    const entry = s.dirs.get(parentOf(s.selected))?.entries?.find((e) => e.name === baseName(s.selected));
    return entry?.dir ? s.selected : parentOf(s.selected);
  },

  hide() {
    stopWatch();
    closeMenu();
    closeQuickOpen();
  },

  // How much room the terminal takes in the Workspace: 'full', 'min' (only its title bar) or 'none' (not started).
  setTerminalMode(mode) {
    const split = $('afm-split');
    for (const m of ['full', 'min', 'none']) split.classList.toggle(`term-${m}`, m === mode);
    if (mode !== 'full' && state) state.editorHidden = false;
    layoutEditor();
  },

  // the agent's settings changed (folder, type): start over when the folder moved
  update(a) {
    if (!agent || a.id !== agent.id) return;
    const moved = a.folder !== agent.folder;
    agent = a;
    if (moved) {
      states.delete(a.id);
      this.show(a);
    }
  },
};

function wire() {
  if (wired) return;
  wired = true;
  const split = $('afm-split');
  const panel = $('afm');

  // the tree's width, and the editor / terminal split
  dragSash($('afm-sash'), (dx, start) => {
    const width = Math.max(160, Math.min(start + dx, split.clientWidth - 260));
    split.style.setProperty('--afm-w', `${width}px`);
    return width;
  }, () => parseFloat(getComputedStyle(split).getPropertyValue('--afm-w')) || 260, (w) => pref.set('width', w));
  dragSash($('afm-hsash'), (dy, start) => {
    const main = $('afm-main');
    const h = Math.max(120, Math.min(start + dy, main.clientHeight - 90));
    main.style.setProperty('--afm-ed-h', `${h}px`);
    return h;
  }, () => $('afm-editor').getBoundingClientRect().height, (h) => pref.set('editorHeight', h), 'y');

  const width = pref.get('width', 260);
  split.style.setProperty('--afm-w', `${width}px`);
  const edH = pref.get('editorHeight', 0);
  if (edH) $('afm-main').style.setProperty('--afm-ed-h', `${edH}px`);

  new ResizeObserver(() => {
    const was = narrow;
    narrow = split.clientWidth > 0 && split.clientWidth < NARROW;
    if (was !== narrow) applyLayout();
  }).observe(split);

  $('afm-toggle').addEventListener('click', () => togglePanel());
  $('afm-scrim').addEventListener('click', () => togglePanel(false));

  panel.addEventListener('click', onPanelClick);
  panel.addEventListener('dblclick', (e) => {
    if (e.target.closest('[data-row-act]')) return;
    const row = e.target.closest('.afm-row');
    if (row && row.dataset.dir !== '1') openFile(row.dataset.path, { pin: true });
  });
  panel.addEventListener('contextmenu', onContextMenu);
  panel.addEventListener('keydown', onTreeKey);
  panel.addEventListener('input', onPanelInput);
  panel.addEventListener('change', onPanelInput);
  panel.addEventListener('submit', (e) => {
    e.preventDefault();
    runSearch();
  });

  // drag a row: onto a folder (move), into the terminal (mention); files from the desktop: upload
  panel.addEventListener('dragstart', (e) => {
    const row = e.target.closest('.afm-row');
    if (!row) return;
    e.dataTransfer.setData(DRAG_TYPE, row.dataset.path);
    e.dataTransfer.setData('text/plain', row.dataset.path);
    e.dataTransfer.effectAllowed = 'copyMove';
  });
  panel.addEventListener('dragover', (e) => {
    const types = [...e.dataTransfer.types];
    if (!types.includes(DRAG_TYPE) && !types.includes('Files')) return;
    e.preventDefault();
    const target = dropDir(e.target);
    for (const r of panel.querySelectorAll('.afm-row.drop')) r.classList.remove('drop');
    panel.querySelector(`.afm-row[data-path="${CSS.escape(target)}"]`)?.classList.add('drop');
    panel.classList.toggle('drop-root', target === '');
    e.dataTransfer.dropEffect = types.includes('Files') ? 'copy' : 'move';
  });
  panel.addEventListener('dragleave', (e) => {
    if (!panel.contains(e.relatedTarget)) clearDrop();
  });
  panel.addEventListener('drop', async (e) => {
    const target = dropDir(e.target);
    clearDrop();
    if (e.dataTransfer.files?.length) {
      e.preventDefault();
      return uploadFiles([...e.dataTransfer.files], target);
    }
    const from = e.dataTransfer.getData(DRAG_TYPE);
    if (!from) return;
    e.preventDefault();
    if (parentOf(from) === target || from === target) return;
    await move(from, join(target, baseName(from)));
  });

  const term = $('drawer-term');
  term.addEventListener('dragover', (e) => {
    if (![...e.dataTransfer.types].includes(DRAG_TYPE)) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'copy';
    term.classList.add('afm-drop-term');
  });
  term.addEventListener('dragleave', () => term.classList.remove('afm-drop-term'));
  term.addEventListener('drop', (e) => {
    term.classList.remove('afm-drop-term');
    const rel = e.dataTransfer.getData(DRAG_TYPE);
    if (!rel) return;
    e.preventDefault();
    e.stopPropagation();
    mention(rel);
  });

  $('afm-tabs').addEventListener('click', onTabsClick);
  $('afm-welcome').addEventListener('click', (e) => {
    const act = e.target.closest('[data-welcome]')?.dataset.welcome;
    if (!agent || !act) return;
    if (act === 'find') openQuickOpen();
    else if (act === 'new') create(selectedDir(), 'file');
    else if (act === 'tree') togglePanel(true);
  });
  $('afm-tabs').addEventListener('auxclick', (e) => {
    const tab = e.target.closest('[data-tab]');
    if (tab && e.button === 1) closeTab(tab.dataset.tab);
  });
  $('afm-tabs').addEventListener('contextmenu', onTabMenu);
  // double-clicking a preview tab keeps it
  $('afm-tabs').addEventListener('dblclick', (e) => {
    const tab = tabOf(e.target.closest('[data-tab]')?.dataset.tab);
    if (tab?.preview) {
      tab.preview = false;
      renderTabs();
    }
  });
  wireTabDrag();
  // tabs: close and switch. Alt+W / Alt+PageUp / Alt+PageDown everywhere; in the app window also Ctrl+W, Ctrl+Tab and
  // Ctrl+PageUp / PageDown (a browser does not let a page have those)
  document.addEventListener('keydown', (e) => {
    if (!agent || !state?.tabs.length || !visible() || e.defaultPrevented) return;
    if (e.target.closest?.('.xterm') || document.querySelector('dialog[open]')) return;
    const ctrl = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();
    let act = null;
    if (e.altKey && !ctrl && key === 'w') act = 'close';
    else if (e.altKey && !ctrl && e.key === 'PageDown') act = 'next';
    else if (e.altKey && !ctrl && e.key === 'PageUp') act = 'prev';
    else if (IN_APP && ctrl && !e.altKey && key === 'w') act = 'close';
    else if (IN_APP && ctrl && !e.altKey && e.key === 'Tab') act = e.shiftKey ? 'prev' : 'next';
    else if (IN_APP && ctrl && !e.altKey && e.key === 'PageDown') act = 'next';
    else if (IN_APP && ctrl && !e.altKey && e.key === 'PageUp') act = 'prev';
    if (!act) return;
    e.preventDefault();
    e.stopPropagation();
    if (act === 'close') closeTab(state.active);
    else cycleTab(act === 'next' ? 1 : -1);
  }, true);
  $('afm-upload-input').addEventListener('change', (e) => {
    const files = [...e.target.files];
    e.target.value = '';
    if (files.length) uploadFiles(files, $('afm-upload-input').dataset.dir ?? '');
  });

  document.addEventListener('keydown', (e) => {
    if (!agent || !visible() || e.defaultPrevented) return;
    const ctrl = e.ctrlKey || e.metaKey;
    if (!ctrl || e.altKey || e.shiftKey) return;
    // inside the terminal these keys belong to the program (readline, vim, ...)
    if (e.target.closest?.('.xterm') || document.querySelector('dialog[open]')) return;
    const key = e.key.toLowerCase();
    if (key === 'b') {
      e.preventDefault();
      togglePanel();
    } else if (key === 'p') {
      e.preventDefault();
      openQuickOpen();
    }
  });
}

const visible = () => !$('agent-window').hidden && !$('afm-split').closest('[data-pane]')?.hidden;

function applyLayout() {
  const split = $('afm-split');
  split.classList.toggle('narrow', narrow);
  const shown = narrow ? split.classList.contains('drawer-open') : pref.get('shown', true);
  split.classList.toggle('panel-hidden', !shown);
  $('afm-toggle').classList.toggle('active', shown);
  $('afm-toggle').setAttribute('aria-pressed', String(shown));
  $('afm-scrim').hidden = !(narrow && shown);
  layoutEditor();
}

function togglePanel(force) {
  const split = $('afm-split');
  if (narrow) {
    const open = force ?? !split.classList.contains('drawer-open');
    split.classList.toggle('drawer-open', open);
  } else pref.set('shown', force ?? split.classList.contains('panel-hidden'));
  applyLayout();
  if (!split.classList.contains('panel-hidden')) $('afm').querySelector('.afm-tree')?.focus({ preventScroll: true });
}

function dragSash(sash, apply, start, done, axis = 'x') {
  sash.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    sash.setPointerCapture(e.pointerId);
    const origin = axis === 'x' ? e.clientX : e.clientY;
    const from = start();
    let last = from;
    sash.classList.add('dragging');
    const onMove = (m) => (last = apply((axis === 'x' ? m.clientX : m.clientY) - origin, from));
    const onUp = () => {
      sash.classList.remove('dragging');
      sash.removeEventListener('pointermove', onMove);
      sash.removeEventListener('pointerup', onUp);
      done(last);
    };
    sash.addEventListener('pointermove', onMove);
    sash.addEventListener('pointerup', onUp);
  });
}

// ---------- the panel ----------

function renderPanel() {
  const name = agent.folder.split(/[\\/]/).filter(Boolean).pop() || agent.folder;
  $('afm').innerHTML = `
    <div class="afm-head">
      <div class="afm-sides" role="tablist">
        <button type="button" data-side="tree" class="${state.side === 'tree' ? 'active' : ''}" title="Files of ${escapeHtml(agent.name)}">Files</button>
        <button type="button" data-side="search" class="${state.side === 'search' ? 'active' : ''}" title="Search the text of the files">Search</button>
      </div>
      <span class="spacer"></span>
      <button type="button" class="afm-ico" data-act="find" title="Go to file (Ctrl+P)" aria-label="Go to file">${ICONS.find}</button>
      <button type="button" class="afm-ico" data-act="more" title="More" aria-label="More actions">${ICONS.more}</button>
    </div>
    <div class="afm-body" data-side-pane="tree" ${state.side === 'tree' ? '' : 'hidden'}>
      <div class="afm-rootbar" title="${escapeHtml(agent.folder)}">
        <span class="afm-rootname ellipsis">${escapeHtml(name)}</span>
        <span class="spacer"></span>
        <button type="button" class="afm-ico" data-act="new-file" title="New file" aria-label="New file">${ICONS.newFile}</button>
        <button type="button" class="afm-ico" data-act="new-folder" title="New folder" aria-label="New folder">${ICONS.newFolder}</button>
        <button type="button" class="afm-ico" data-act="upload" title="Upload files" aria-label="Upload files">${ICONS.upload}</button>
        <button type="button" class="afm-ico" data-act="refresh" title="Refresh" aria-label="Refresh">${ICONS.refresh}</button>
        <button type="button" class="afm-ico" data-act="collapse" title="Collapse all folders" aria-label="Collapse all">${ICONS.collapse}</button>
      </div>
      <div class="afm-tree" tabindex="0" role="tree" aria-label="Files of ${escapeHtml(agent.name)}"></div>
    </div>
    <form class="afm-body afm-search" data-side-pane="search" ${state.side === 'search' ? '' : 'hidden'}>
      <div class="afm-search-box">
        <input type="search" name="q" placeholder="Search in files..." spellcheck="false" autocomplete="off" value="${escapeHtml(state.search.q)}" />
        <button type="button" class="afm-opt ${state.search.caseSensitive ? 'on' : ''}" data-opt="caseSensitive" title="Match case" aria-pressed="${state.search.caseSensitive}">Aa</button>
        <button type="button" class="afm-opt ${state.search.regex ? 'on' : ''}" data-opt="regex" title="Regular expression" aria-pressed="${state.search.regex}">.*</button>
      </div>
      <div class="afm-results" data-results></div>
    </form>`;
  renderTree();
  renderResults();
}

const ICONS = {
  rename: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M11 2.5 13.5 5 6 12.5l-3 .5.5-3z"/></svg>',
  trash: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2.5 4.5h11M6 4.5V3h4v1.5M4 4.5l.7 9h6.6l.7-9M6.7 7v4M9.3 7v4"/></svg>',
  find: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="7" cy="7" r="4.5"/><path d="m10.5 10.5 3.5 3.5"/></svg>',
  more: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="3.5" cy="8" r="1.2" class="f"/><circle cx="8" cy="8" r="1.2" class="f"/><circle cx="12.5" cy="8" r="1.2" class="f"/></svg>',
  newFile: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M9 1.5H4a1 1 0 0 0-1 1v11a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1V5.5z"/><path d="M9 1.5v4h4M8 8v4M6 10h4"/></svg>',
  newFolder: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M1.5 4a1 1 0 0 1 1-1h3.5l1.5 1.5h6a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1z"/><path d="M8 7v4M6 9h4"/></svg>',
  upload: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 11V2.5M4.5 6 8 2.5 11.5 6M2.5 11v2.5h11V11"/></svg>',
  refresh: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M13.5 8A5.5 5.5 0 1 1 11.8 4"/><path d="M12 1.5V4.5H9"/></svg>',
  collapse: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 6.5 8 3l4 3.5M4 13l4-3.5 4 3.5"/></svg>',
};

// One row per entry of the open folders, depth-first.
function renderTree() {
  const tree = $('afm')?.querySelector('.afm-tree');
  if (!tree || !state) return;
  const root = state.dirs.get('');
  if (state.error && !root?.entries) {
    tree.innerHTML = `<div class="afm-msg"><b>The folder can't be shown</b><p>${escapeHtml(state.error)}</p><button type="button" class="btn small" data-act="files-menu">Open in the Files menu</button></div>`;
    return;
  }
  if (!root?.entries) {
    tree.innerHTML = '<div class="afm-msg muted">Loading...</div>';
    return;
  }
  const now = Date.now();
  const rows = [];
  const walk = (dir, depth) => {
    const d = state.dirs.get(dir);
    if (!d?.entries) {
      if (d?.error) rows.push(`<div class="afm-row afm-note" style="--d:${depth}">${escapeHtml(d.error)}</div>`);
      else rows.push(`<div class="afm-row afm-note" style="--d:${depth}">Loading...</div>`);
      return;
    }
    if (!d.entries.length) rows.push(`<div class="afm-row afm-note" style="--d:${depth}">(empty)</div>`);
    for (const e of d.entries) {
      const rel = join(dir, e.name);
      const open = e.dir && state.open.has(rel);
      const g = gitOf(rel, e.dir);
      const flash = (state.flash.get(rel) ?? 0) > now;
      const cls = ['afm-row', e.dir ? 'is-dir' : 'is-file', rel === state.selected && 'selected', flash && 'flash', g && `git-${g.cls}`, e.outside && 'outside', e.name.startsWith('.') && 'dot', isOpenTab(rel) && 'opened'].filter(Boolean).join(' ');
      const title = `${rel}${e.link ? (e.outside ? ' → a link to outside the agent folder' : ' → a link') : ''}${e.size != null ? ` · ${formatBytes(e.size)}` : ''}${g ? ` · ${g.title}` : ''}`;
      rows.push(`<div class="${cls}" role="treeitem" ${e.dir ? `aria-expanded="${open}"` : ''} data-path="${escapeHtml(rel)}" data-dir="${e.dir ? 1 : 0}" style="--d:${depth}" draggable="true" title="${escapeHtml(title)}">
        <span class="afm-tw">${e.dir ? (open ? '▾' : '▸') : ''}</span>
        <span class="afm-icon ${iconClass(e)}" aria-hidden="true"></span>
        <span class="afm-name">${escapeHtml(e.name)}</span>
        ${e.outside ? '' : rowActions(rel, e.dir)}
        ${g ? `<span class="afm-badge" data-git="${escapeHtml(rel)}">${g.letter}</span>` : ''}
      </div>`);
      if (open) walk(rel, depth + 1);
    }
  };
  walk('', 0);
  const scroll = tree.scrollTop;
  tree.innerHTML = rows.join('');
  tree.scrollTop = scroll;
}

// The buttons on a row (shown on hover, on the selected row, and always on touch screens): a folder can take a new
// file or folder; anything can be renamed or deleted (to the Trash / Recycle Bin).
function rowActions(rel, isDir) {
  const name = escapeHtml(baseName(rel));
  const b = (act, icon, label) => `<button type="button" class="afm-rowbtn" data-row-act="${act}" title="${label}" aria-label="${label}">${ICONS[icon]}</button>`;
  return `<span class="afm-row-acts">${isDir ? b('new-file', 'newFile', `New file in ${name}`) + b('new-folder', 'newFolder', `New folder in ${name}`) : ''}${b('rename', 'rename', `Rename ${name} (F2)`)}${b('delete', 'trash', `Delete ${name} (Del)`)}</span>`;
}

function iconClass(e) {
  if (e.dir) return e.heavy ? 'dir heavy' : 'dir';
  const ext = e.name.includes('.') ? e.name.slice(e.name.lastIndexOf('.') + 1).toLowerCase() : '';
  if (['js', 'mjs', 'cjs', 'ts', 'tsx', 'jsx'].includes(ext)) return 'f-js';
  if (['md', 'markdown', 'txt'].includes(ext)) return 'f-md';
  if (['json', 'yml', 'yaml', 'toml', 'ini', 'env', 'conf', 'xml'].includes(ext) || e.name.startsWith('.env')) return 'f-conf';
  if (['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'ico'].includes(ext)) return 'f-img';
  if (['php', 'py', 'rb', 'go', 'rs', 'java', 'c', 'cpp', 'h', 'cs', 'sh', 'sql', 'html', 'css', 'scss', 'vue', 'svelte'].includes(ext)) return 'f-code';
  return 'f';
}

async function loadDir(dir, { quiet = false } = {}) {
  if (!agent) return;
  const s = state;
  const id = agent.id;
  const cur = s.dirs.get(dir);
  s.dirs.set(dir, { ...(cur ?? {}), loading: true });
  if (!quiet && !cur?.entries) renderTree();
  try {
    const data = await api('GET', url('list', { path: dir }));
    if (states.get(id) !== s) return;
    if (dir === '') {
      s.root = data.root;
      s.error = '';
    }
    s.dirs.set(dir, { entries: data.entries, loading: false });
  } catch (err) {
    if (states.get(id) !== s) return;
    if (dir === '') s.error = err.message;
    // a folder that went away is closed
    if (/not there|not found/i.test(err.message) && dir) {
      s.open.delete(dir);
      s.dirs.delete(dir);
      saveOpen();
    } else s.dirs.set(dir, { entries: cur?.entries ?? null, loading: false, error: err.message });
  }
  if (agent?.id === id) renderTree();
}

function saveOpen() {
  pref.set(`open.${state.id}`, [...state.open].slice(0, 200));
}

function toggleDir(rel, open = !state.open.has(rel)) {
  if (open) {
    state.open.add(rel);
    loadDir(rel);
  } else {
    state.open.delete(rel);
    for (const d of [...state.open]) if (d.startsWith(`${rel}/`)) state.open.delete(d);
  }
  saveOpen();
  renderTree();
}

// shows `rel` in the tree: its folders opened, the row selected and scrolled to
async function reveal(rel) {
  const parts = rel.split('/');
  for (let i = 1; i < parts.length; i++) {
    const dir = parts.slice(0, i).join('/');
    if (!state.open.has(dir)) {
      state.open.add(dir);
      await loadDir(dir, { quiet: true });
    }
  }
  saveOpen();
  state.selected = rel;
  renderTree();
  $('afm').querySelector(`.afm-row[data-path="${CSS.escape(rel)}"]`)?.scrollIntoView({ block: 'nearest' });
}

function onPanelClick(e) {
  const side = e.target.closest('[data-side]')?.dataset.side;
  if (side) {
    state.side = side;
    for (const b of $('afm').querySelectorAll('[data-side]')) b.classList.toggle('active', b.dataset.side === side);
    for (const p of $('afm').querySelectorAll('[data-side-pane]')) p.hidden = p.dataset.sidePane !== side;
    if (side === 'search') $('afm').querySelector('.afm-search input[name=q]').focus();
    return;
  }
  const opt = e.target.closest('[data-opt]')?.dataset.opt;
  if (opt) {
    state.search[opt] = !state.search[opt];
    e.target.closest('[data-opt]').classList.toggle('on', state.search[opt]);
    if (state.search.q) runSearch();
    return;
  }
  const hit = e.target.closest('[data-hit]');
  if (hit) return openFile(hit.dataset.hit, { line: Number(hit.dataset.line) || 0, pin: true });
  const rowAct = e.target.closest('[data-row-act]');
  if (rowAct) {
    const rel = rowAct.closest('.afm-row[data-path]')?.dataset.path;
    if (!rel) return undefined;
    state.selected = rel;
    const which = rowAct.dataset.rowAct;
    if (which === 'new-file' || which === 'new-folder') {
      if (!state.open.has(rel)) toggleDir(rel, true);
      return create(rel, which === 'new-file' ? 'file' : 'folder');
    }
    if (which === 'rename') return rename(rel);
    if (which === 'delete') return remove(rel);
    return undefined;
  }
  const act = e.target.closest('[data-act]')?.dataset.act;
  if (act) return action(act, e);
  const badge = e.target.closest('[data-git]');
  if (badge) return showDiff(badge.dataset.git);
  const row = e.target.closest('.afm-row[data-path]');
  if (!row) return;
  state.selected = row.dataset.path;
  if (row.dataset.dir === '1') toggleDir(row.dataset.path);
  else {
    renderTree();
    openFile(row.dataset.path);
    if (narrow) togglePanel(false);
  }
}

function action(act, e) {
  const dir = selectedDir();
  if (act === 'new-file') return create(dir, 'file');
  if (act === 'new-folder') return create(dir, 'folder');
  if (act === 'upload') {
    $('afm-upload-input').dataset.dir = dir;
    return $('afm-upload-input').click();
  }
  if (act === 'refresh') return refreshAll();
  if (act === 'collapse') {
    state.open.clear();
    saveOpen();
    return renderTree();
  }
  if (act === 'find') return openQuickOpen();
  if (act === 'files-menu') return deps.openFilesMenu(agent.folder);
  if (act === 'more') {
    const r = e.target.closest('[data-act]').getBoundingClientRect();
    return contextMenu(r.left, r.bottom + 4, [
      { label: 'Go to file…', hint: 'Ctrl+P', run: openQuickOpen },
      { label: 'Search in files', run: () => onPanelClick({ target: $('afm').querySelector('[data-side=search]') }) },
      '-',
      { label: 'Refresh', run: refreshAll },
      { label: 'Git changes…', run: () => openGit(agent) },
      { label: 'Open in the Files menu', run: () => deps.openFilesMenu(agent.folder) },
      { label: 'Copy folder path', run: () => copyText(agent.folder).then(() => toast('Copied', 'ok')) },
      '-',
      {
        label: `${previewTabs() ? '✓ ' : ''}Preview tabs (a single click replaces the last preview)`,
        run: () => {
          pref.set('previewTabs', !previewTabs());
          if (!previewTabs()) for (const t of state.tabs) t.preview = false;
          renderTabs();
          toast(previewTabs() ? 'A single click now previews a file; double-click or edit to keep it.' : 'Every file now opens in a tab of its own.', 'ok');
        },
      },
      { label: 'Close all tabs', disabled: !state.tabs.length, run: () => closeTabs([...state.tabs]) },
      '-',
      { label: narrow ? 'Close the panel' : 'Hide the panel', hint: 'Ctrl+B', run: () => togglePanel(false) },
    ]);
  }
  return undefined;
}

// the folder new things go into: the selected folder, or the folder of the selected file
function selectedDir() {
  const sel = state.selected;
  if (!sel) return '';
  const entry = entryOf(sel);
  return entry?.dir ? sel : parentOf(sel);
}

function entryOf(rel) {
  return state.dirs.get(parentOf(rel))?.entries?.find((e) => e.name === baseName(rel)) ?? null;
}

function dropDir(target) {
  const row = target.closest?.('.afm-row[data-path]');
  if (!row) return '';
  return row.dataset.dir === '1' ? row.dataset.path : parentOf(row.dataset.path);
}

function clearDrop() {
  for (const r of $('afm').querySelectorAll('.afm-row.drop')) r.classList.remove('drop');
  $('afm').classList.remove('drop-root');
}

function onTreeKey(e) {
  if (!e.target.closest('.afm-tree')) return;
  const rows = [...$('afm').querySelectorAll('.afm-row[data-path]')];
  const i = rows.findIndex((r) => r.dataset.path === state.selected);
  const row = rows[i];
  const select = (r) => {
    if (!r) return;
    e.preventDefault();
    state.selected = r.dataset.path;
    renderTree();
    $('afm').querySelector(`.afm-row[data-path="${CSS.escape(state.selected)}"]`)?.scrollIntoView({ block: 'nearest' });
  };
  if (e.key === 'ArrowDown') return select(rows[i + 1] ?? rows[0]);
  if (e.key === 'ArrowUp') return select(rows[i - 1] ?? rows.at(-1));
  if (!row) return undefined;
  const isDir = row.dataset.dir === '1';
  if (e.key === 'ArrowRight' && isDir) {
    e.preventDefault();
    if (!state.open.has(row.dataset.path)) toggleDir(row.dataset.path, true);
    else select(rows[i + 1]);
  } else if (e.key === 'ArrowLeft') {
    e.preventDefault();
    if (isDir && state.open.has(row.dataset.path)) toggleDir(row.dataset.path, false);
    else select(rows.find((r) => r.dataset.path === parentOf(row.dataset.path)));
  } else if (e.key === 'Enter') {
    e.preventDefault();
    if (isDir) toggleDir(row.dataset.path);
    else openFile(row.dataset.path, { pin: true });
  } else if (e.key === 'F2') {
    e.preventDefault();
    rename(row.dataset.path);
  } else if (e.key === 'Delete') {
    e.preventDefault();
    remove(row.dataset.path);
  }
  return undefined;
}

function onContextMenu(e) {
  const row = e.target.closest('.afm-row[data-path]');
  if (!row && !e.target.closest('.afm-tree')) return;
  e.preventDefault();
  const rel = row?.dataset.path ?? '';
  const isDir = row ? row.dataset.dir === '1' : true;
  if (row) {
    state.selected = rel;
    renderTree();
  }
  const dir = isDir ? rel : parentOf(rel);
  const g = row ? gitOf(rel, isDir) : null;
  const live = Boolean(deps.term());
  const entry = row ? entryOf(rel) : null;
  contextMenu(e.clientX, e.clientY, [
    row && !isDir && { label: 'Open', run: () => openFile(rel, { pin: true }) },
    row && { label: 'Mention in CLI', hint: agent.type === 'claude' ? '@' : '', disabled: !live, run: () => mention(rel) },
    g && !isDir && { label: 'Show changes (git diff)', run: () => showDiff(rel) },
    row && '-',
    { label: 'New file…', run: () => create(dir, 'file') },
    { label: 'New folder…', run: () => create(dir, 'folder') },
    { label: 'Upload here…', run: () => ($('afm-upload-input').dataset.dir = dir, $('afm-upload-input').click()) },
    row && !isDir && { label: 'Download', run: () => download(rel) },
    '-',
    ...systemItems(rel, isDir, Boolean(row)),
    row && '-',
    row && { label: 'Rename…', hint: 'F2', run: () => rename(rel) },
    row && { label: 'Duplicate', run: () => duplicate(rel) },
    row && { label: 'Delete', hint: 'Del', danger: true, run: () => remove(rel) },
    '-',
    { label: 'Copy path', run: () => copyText(absPath(rel)).then(() => toast('Copied', 'ok')) },
    row && { label: 'Copy relative path', run: () => copyText(rel).then(() => toast('Copied', 'ok')) },
    { label: 'Open in the Files menu', run: () => deps.openFilesMenu(absPath(isDir ? rel : parentOf(rel))) },
    entry?.outside && { label: 'A link to outside the agent folder: it cannot be opened here', disabled: true },
  ]);
}

// ---------- programs of this machine's desktop: open with, show in the file manager, a terminal ----------

// The menu items for `rel` (a file or a folder; `row`: false for the tree's empty space, the agent folder itself).
function systemItems(rel, isDir, row) {
  const m = deps.meta();
  const terms = m.desktopTerminals;
  const windows = m.platform === 'windows';
  return [
    row && !isDir && { label: 'Open with default app', run: () => openOutside(rel) },
    row && !isDir && m.openWith && { label: 'Open with…', run: () => openOutside(rel, { pick: true }) },
    row && { label: windows ? 'Show in File Explorer' : 'Show in file manager', run: () => revealOutside(rel) },
    { label: 'Open terminal here', disabled: !terms?.installed?.length, run: () => terminalHere(isDir ? rel : parentOf(rel)) },
  ];
}

// unsaved changes in the editor: saved first, or the version on disk opened (true: go on)
async function saveBeforeOutside(rel) {
  const tab = tabOf(rel);
  if (!tab || !dirtyOf(tab)) return true;
  const r = await ask({ title: 'Unsaved changes', html: `<p><b>${escapeHtml(rel)}</b> has changes that are not saved. The other program opens what is on disk.</p>`, buttons: [{ label: 'Save and open', value: 'save', kind: 'primary' }, { label: 'Open without saving', value: 'skip' }] });
  if (!r) return false;
  if (r.button === 'save') {
    await saveTab(tab);
    return !dirtyOf(tab);
  }
  return true;
}

async function openOutside(rel, { pick = false } = {}) {
  const a = agent;
  try {
    let app = '';
    if (pick && deps.meta().openWith === 'system') app = 'system';
    else if (pick) {
      const { apps, mime } = await api('GET', `/api/agents/${encodeURIComponent(a.id)}/files/open-with?${new URLSearchParams({ path: rel })}`);
      if (!apps.length) return toast(`No program says it opens ${mime || 'this type of file'}.`, 'error');
      const r = await ask({
        title: `Open ${baseName(rel)} with`,
        html: `<p class="muted small">${escapeHtml(mime)}</p><div class="shell-options afm-apps">${apps
          .map((x, i) => `<label class="shell-option"><input type="radio" name="afm-app" value="${escapeHtml(x.id)}" ${i ? '' : 'checked'} /><span><b>${escapeHtml(x.name)}</b><small>${x.default ? 'Default · ' : ''}${x.terminal ? 'Runs in a terminal · ' : ''}${escapeHtml(x.id)}</small></span></label>`)
          .join('')}</div>`,
        buttons: [{ label: 'Open', value: 'ok', kind: 'primary' }],
      });
      if (!r) return undefined;
      app = $('files-dialog-body').querySelector('input[name=afm-app]:checked')?.value ?? '';
      if (!app) return undefined;
    }
    if (!(await saveBeforeOutside(rel))) return undefined;
    const res = await api('POST', `/api/agents/${encodeURIComponent(a.id)}/files/open-system`, { path: rel, app });
    toast(app === 'system' ? `Choose a program for ${baseName(rel)}` : `Opening ${baseName(rel)}${res.app ? ` in ${res.app}` : ''}`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
  return undefined;
}

async function revealOutside(rel) {
  try {
    await api('POST', `/api/agents/${encodeURIComponent(agent.id)}/files/reveal`, { path: rel });
    toast(`Showing ${baseName(rel)}`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function terminalHere(dir) {
  try {
    const r = await api('POST', `/api/agents/${encodeURIComponent(agent.id)}/open-terminal`, { dir });
    toast(`Opening ${r.terminal} in ${dir || agent.name}`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

const sep = () => (agent.folder.includes('\\') && !agent.folder.includes('/') ? '\\' : '/');
const absPath = (rel) => (rel ? `${agent.folder.replace(/[\\/]+$/, '')}${sep()}${rel.split('/').join(sep())}` : agent.folder);

// ---------- operations ----------

async function create(dir, kind) {
  const r = await ask({ title: kind === 'folder' ? 'New folder' : 'New file', html: `<p class="muted">In <code>${escapeHtml(dir || '.')}</code></p>`, input: { label: 'Name', value: '' }, buttons: [{ label: 'Create', value: 'ok', kind: 'primary' }] });
  const name = r?.value.trim();
  if (!name) return;
  try {
    // "a/b/c.txt": the folders on the way are made too
    const parts = name.split('/').filter(Boolean);
    let at = dir;
    for (const [i, part] of parts.entries()) {
      const last = i === parts.length - 1;
      const exists = state.dirs.get(at)?.entries?.some((e) => e.name === part);
      if (!last && exists) {
        at = join(at, part);
        continue;
      }
      await api('POST', url('create'), { dir: at, name: part, kind: last ? kind : 'folder' });
      at = join(at, part);
    }
    if (dir) state.open.add(dir);
    await refreshDirs([dir, ...parts.slice(0, -1).map((_, i) => join(dir, parts.slice(0, i + 1).join('/')))]);
    await reveal(at);
    if (kind === 'file') openFile(at, { pin: true });
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function rename(rel) {
  const name = baseName(rel);
  const dot = name.lastIndexOf('.');
  const r = await ask({ title: 'Rename', input: { label: 'New name', value: name, select: [0, dot > 0 ? dot : name.length] }, buttons: [{ label: 'Rename', value: 'ok', kind: 'primary' }] });
  const next = r?.value.trim();
  if (!next || next === name) return;
  await move(rel, join(parentOf(rel), next));
}

async function move(from, to) {
  try {
    const res = await api('POST', url('move'), { from, to });
    // open tabs follow the file
    for (const t of state.tabs) {
      if (t.rel === from || t.rel.startsWith(`${from}/`)) t.rel = res.path + t.rel.slice(from.length);
    }
    for (const d of [...state.open]) {
      if (d === from || d.startsWith(`${from}/`)) {
        state.open.delete(d);
        state.open.add(res.path + d.slice(from.length));
      }
    }
    saveOpen();
    await refreshDirs([parentOf(from), parentOf(res.path)]);
    renderTabs();
    await reveal(res.path);
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function duplicate(rel) {
  try {
    const res = await api('POST', url('duplicate'), { path: rel });
    await refreshDirs([parentOf(rel)]);
    await reveal(res.path);
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function remove(rel) {
  const isDir = entryOf(rel)?.dir;
  const r = await ask({ title: 'Delete', html: `<p>Move <b>${escapeHtml(rel)}</b>${isDir ? ' and everything in it' : ''} to the ${deps.meta().platform === 'windows' ? 'Recycle Bin' : 'Trash'}?</p>`, buttons: [{ label: 'Delete', value: 'ok', kind: 'danger' }] });
  if (!r) return;
  try {
    await api('POST', url('delete'), { paths: [rel] });
    for (const t of [...state.tabs]) if (t.rel === rel || t.rel.startsWith(`${rel}/`)) dropTab(t);
    state.open.delete(rel);
    saveOpen();
    await refreshDirs([parentOf(rel)]);
    toast(`${baseName(rel)} moved to the ${deps.meta().platform === 'windows' ? 'Recycle Bin' : 'Trash'}`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

function download(rel) {
  const a = document.createElement('a');
  a.href = url('download', { path: rel });
  a.download = baseName(rel);
  document.body.append(a);
  a.click();
  a.remove();
}

async function uploadFiles(list, dir) {
  let done = 0;
  for (const file of list) {
    const rel = join(dir, file.name);
    try {
      let res = await fetch(url('upload', { path: rel }), { method: 'PUT', body: file, headers: { 'Content-Type': 'application/octet-stream' } });
      if (res.status === 409) {
        const r = await ask({ title: 'Replace?', html: `<p><b>${escapeHtml(rel)}</b> already exists. Replace it?</p>`, buttons: [{ label: 'Replace', value: 'ok', kind: 'danger' }] });
        if (!r) continue;
        res = await fetch(url('upload', { path: rel, overwrite: '1' }), { method: 'PUT', body: file, headers: { 'Content-Type': 'application/octet-stream' } });
      }
      if (!res.ok) throw new Error((await res.json().catch(() => null))?.error ?? `${res.status} ${res.statusText}`);
      done++;
      flash([rel]);
    } catch (err) {
      toast(`${file.name}: ${err.message}`, 'error');
    }
  }
  if (dir) state.open.add(dir);
  saveOpen();
  await refreshDirs([dir]);
  if (done) toast(`Uploaded ${done} file${done === 1 ? '' : 's'}`, 'ok');
}

async function refreshDirs(dirs) {
  await Promise.all([...new Set(dirs)].filter((d) => d === '' || state.open.has(d)).map((d) => loadDir(d, { quiet: true })));
  refreshGit();
}

function refreshAll() {
  return refreshDirs(['', ...state.open]);
}

// ---------- the CLI ----------

// Types the file's path into the agent's prompt (as a paste, without Enter): "@path" for Claude Code.
function mention(rel) {
  const term = deps.term();
  if (!term) return toast(`Start ${agent.name} to mention files in its CLI.`);
  const spaced = /\s/.test(rel);
  // Claude Code and OpenCode take @path as a file reference; the others get the plain path
  const text = agent.type === 'claude' || agent.type === 'opencode' || agent.startedAs === 'opencode' || agent.startedAs === 'claude' ? (spaced ? `@"${rel}" ` : `@${rel} `) : spaced ? `"${rel}" ` : `${rel} `;
  term.paste(text);
  term.focus();
  if (narrow) togglePanel(false);
  return undefined;
}

// ---------- git ----------

let gitTimer = null;
function refreshGit(delay = 0) {
  clearTimeout(gitTimer);
  gitTimer = setTimeout(async () => {
    if (!agent || !deps.meta().git) return;
    const s = state;
    try {
      const status = await apiSudo('GET', `/api/agents/${encodeURIComponent(agent.id)}/git`);
      if (s !== state) return;
      s.git = status.repo ? gitMap(status, s.root) : null;
    } catch {
      if (s === state) s.git = null;
    }
    if (s === state) renderTree();
  }, delay);
}

const SEVERITY = { conflict: 4, deleted: 3, modified: 2, added: 1, untracked: 1 };

// git paths (relative to the repository's top) to paths of the agent folder, with a letter and a roll-up per folder
function gitMap(status, root) {
  const top = (status.root ?? '').replace(/\\/g, '/').replace(/\/+$/, '');
  const mine = (root || agent.folder).replace(/\\/g, '/').replace(/\/+$/, '');
  const same = (a, b) => (deps.meta().platform === 'windows' ? a.toLowerCase() === b.toLowerCase() : a === b);
  let prefix = '';
  if (!same(top, mine)) {
    if (!mine.toLowerCase().startsWith(`${top.toLowerCase()}/`)) return null;
    prefix = mine.slice(top.length + 1);
  }
  const files = new Map();
  const dirs = new Map();
  for (const f of status.files ?? []) {
    let rel = f.path;
    if (prefix) {
      if (!rel.startsWith(`${prefix}/`)) continue;
      rel = rel.slice(prefix.length + 1);
    }
    const kind = f.conflict ? 'conflict' : f.untracked ? 'untracked' : f.index === 'D' || f.worktree === 'D' ? 'deleted' : f.index === 'A' ? 'added' : f.index === 'R' || f.worktree === 'R' ? 'modified' : 'modified';
    files.set(rel, { kind, repoPath: f.path });
    let dir = parentOf(rel);
    for (;;) {
      if (SEVERITY[kind] > (SEVERITY[dirs.get(dir)] ?? 0)) dirs.set(dir, kind);
      if (!dir) break;
      dir = parentOf(dir);
    }
  }
  return { files, dirs };
}

const LETTERS = { conflict: ['C', 'conflict'], deleted: ['D', 'deleted'], modified: ['M', 'modified'], added: ['A', 'added'], untracked: ['U', 'new, not in git yet'] };

function gitOf(rel, isDir) {
  const g = state.git;
  if (!g) return null;
  if (isDir) {
    const kind = g.dirs.get(rel);
    return kind ? { letter: '•', cls: kind, title: `has ${LETTERS[kind][1]} files` } : null;
  }
  const f = g.files.get(rel);
  return f ? { letter: LETTERS[f.kind][0], cls: f.kind, title: `git: ${LETTERS[f.kind][1]} (click for the diff)` } : null;
}

function showDiff(rel) {
  const f = state.git?.files.get(rel);
  if (f) openGit(agent, { file: f.repoPath });
  else openGit(agent);
}

// ---------- live changes ----------

function startWatch() {
  if (!agent || state.source || state.poll) return;
  const s = state;
  const id = agent.id;
  let source;
  try {
    source = new EventSource(`/api/agents/${encodeURIComponent(id)}/files/watch`);
  } catch {
    return startPoll(s);
  }
  s.source = source;
  source.onmessage = (ev) => {
    let msg;
    try {
      msg = JSON.parse(ev.data);
    } catch {
      return;
    }
    if (states.get(id) !== s) return;
    if (msg.type === 'mode' && msg.mode === 'poll') startPoll(s);
    else if (msg.type === 'changes') onChanges(s, msg);
  };
  source.onerror = () => {
    // a folder that can't be watched (or a lost server): check now and then instead
    if (source.readyState === EventSource.CLOSED && s.source === source) {
      s.source = null;
      startPoll(s);
    }
  };
}

function startPoll(s) {
  if (s.poll) return;
  s.poll = setInterval(async () => {
    if (s !== state) return;
    const before = new Map([...s.dirs].map(([d, v]) => [d, new Map((v.entries ?? []).map((e) => [e.name, e.mtime]))]));
    await Promise.all(['', ...s.open].map((d) => loadDir(d, { quiet: true })));
    const changed = [];
    for (const [d, v] of s.dirs) {
      const old = before.get(d);
      if (!old) continue;
      for (const e of v.entries ?? []) if (old.get(e.name) !== e.mtime) changed.push(join(d, e.name));
    }
    if (changed.length) {
      flash(changed);
      refreshGit();
      reloadOpenTabs(changed);
    }
  }, 4000);
}

function stopWatch() {
  if (!state) return;
  state.source?.close();
  state.source = null;
  clearInterval(state.poll);
  state.poll = null;
}

function onChanges(s, { files, many, git }) {
  const dirs = new Set(['']);
  for (const f of files) {
    dirs.add(parentOf(f));
    if (s.open.has(f)) dirs.add(f);
  }
  if (many) for (const d of s.open) dirs.add(d);
  flash(files);
  for (const d of dirs) if (d === '' || s.open.has(d)) loadDir(d, { quiet: true });
  refreshGit(git ? 300 : 800);
  reloadOpenTabs(files);
}

function flash(files) {
  const until = Date.now() + FLASH_MS;
  for (const f of files) {
    state.flash.set(f, until);
    // the folders on the way light up too while closed
    let d = parentOf(f);
    while (d && !state.open.has(d)) {
      state.flash.set(d, until);
      d = parentOf(d);
    }
  }
  renderTree();
  clearTimeout(flash.timer);
  flash.timer = setTimeout(() => {
    const now = Date.now();
    for (const [k, t] of state.flash) if (t <= now) state.flash.delete(k);
    renderTree();
  }, FLASH_MS + 50);
}

// ---------- the editor ----------

const isOpenTab = (rel) => state.tabs.some((t) => t.rel === rel);
const tabOf = (rel) => state.tabs.find((t) => t.rel === rel);
const dirtyOf = (t) => Boolean(t.ed) && t.ed.serialize() !== t.original;

// quiet: opened in the background (restoring tabs): no focus, and a file that is gone is skipped
async function openFile(rel, { line = 0, pin = false, quiet = false } = {}) {
  const entry = entryOf(rel);
  if (entry?.outside) return toast('That is a link to outside the agent folder: it is not opened here.', 'error');
  state.editorHidden = false;
  let tab = tabOf(rel);
  if (!tab) {
    // every file gets a tab of its own; with "preview tabs" on, a single click shows it in a preview tab that the
    // next single click replaces (like VS Code)
    const previewing = !pin && previewTabs();
    const preview = previewing && state.tabs.find((t) => t.preview && !dirtyOf(t));
    if (preview) dropTab(preview, { render: false });
    tab = { rel, ed: null, host: document.createElement('div'), original: '', loading: true, preview: previewing, stale: false, agentId: agent.id };
    tab.host.className = 'afm-ed-host';
    tab.host.dataset.agent = agent.id;
    $('afm-editor-body').append(tab.host);
    // a new tab opens next to the active one
    const at = state.tabs.indexOf(tabOf(state.active));
    state.tabs.splice(at >= 0 ? at + 1 : state.tabs.length, 0, tab);
    state.active = rel;
    renderTabs();
    const kind = viewKind(rel);
    if (kind) {
      mountViewer(tab, kind);
      tab.loading = false;
      state.active = rel;
      renderTabs();
      return tab;
    }
    try {
      const data = await api('GET', url('read', { path: rel }));
      tab.original = data.content;
      tab.mtime = data.mtime;
      tab.ed = await createEditor(tab.host, {
        value: data.content,
        filename: rel,
        statusBar: 'full',
        warning: fileWarning(data.content),
        onChange: () => {
          if (tab.preview) tab.preview = false;
          renderTabs();
        },
        onSave: () => saveTab(tab),
      });
    } catch (err) {
      if (quiet) {
        dropTab(tab);
        return null;
      }
      tab.host.innerHTML = `<div class="afm-msg"><b>${escapeHtml(baseName(rel))} can't be opened here</b><p>${escapeHtml(err.message)}</p><button type="button" class="btn small" data-dl="${escapeHtml(rel)}">Download</button></div>`;
      tab.host.querySelector('[data-dl]').addEventListener('click', () => download(rel));
    }
    tab.loading = false;
  } else if (pin) tab.preview = false;
  state.active = rel;
  renderTabs();
  if (line && tab.ed) {
    const offset = tab.ed.lineStart(Math.min(line, tab.ed.lineCount));
    tab.ed.setCursor(offset);
    tab.ed.scrollIntoView(offset);
  }
  if (!quiet && (!narrow || pin)) tab.ed?.focus();
  return tab;
}

async function saveTab(tab) {
  if (!tab.ed || tab.saving) return;
  tab.saving = true;
  renderTabs();
  const text = tab.ed.serialize();
  try {
    const res = await fetch(url('text', { path: tab.rel }), { method: 'PUT', body: text, headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
    if (!res.ok) throw new Error((await res.json().catch(() => null))?.error ?? `${res.status} ${res.statusText}`);
    const data = await res.json().catch(() => ({}));
    tab.original = text;
    tab.mtime = data.mtime ?? tab.mtime;
    tab.stale = false;
    tab.preview = false;
    toast(`Saved ${tab.rel}`, 'ok');
    refreshGit(300);
  } catch (err) {
    toast(`${tab.rel}: ${err.message}`, 'error');
  } finally {
    tab.saving = false;
    renderTabs();
  }
}

// a file that changed on disk: reloaded when it has no unsaved changes, else marked
async function reloadOpenTabs(files) {
  const set = new Set(files);
  // an image or PDF that changed on disk is shown again
  for (const tab of state.tabs) if (set.has(tab.rel) && tab.viewer) tab.viewer.reload();
  for (const tab of state.tabs) {
    if (!set.has(tab.rel) || !tab.ed || tab.saving) continue;
    try {
      const data = await api('GET', url('read', { path: tab.rel }));
      if (data.content === tab.original) continue;
      if (dirtyOf(tab)) {
        tab.stale = data;
      } else {
        tab.original = data.content;
        tab.mtime = data.mtime;
        tab.ed.setValue(data.content.replace(/^\uFEFF/, ''), { keepPosition: true });
      }
    } catch {
      tab.stale = { gone: true };
    }
  }
  renderTabs();
}

function renderTabs() {
  if (!state) return;
  const tabs = state.tabs;
  const active = tabOf(state.active) ?? tabs.at(-1) ?? null;
  state.active = active?.rel ?? null;
  $('afm-tabs').innerHTML = tabs.length
    ? `<div class="afm-tablist" role="tablist">${tabs
        .map((t) => {
          const dirty = dirtyOf(t);
          return `<button type="button" role="tab" draggable="true" aria-selected="${t === active}" class="afm-tab ${t === active ? 'active' : ''} ${t.preview ? 'preview' : ''}" data-tab="${escapeHtml(t.rel)}" title="${escapeHtml(t.rel)}${dirty ? ' (unsaved)' : ''}${t.preview ? ' (preview: the next file replaces it; double-click to keep it)' : ''}"><span class="afm-icon ${iconClass({ name: baseName(t.rel) })}"></span><span class="afm-tab-name">${escapeHtml(baseName(t.rel))}</span>${dirty ? '<b class="afm-dirty" title="Unsaved">●</b>' : ''}<span class="afm-x" data-close="${escapeHtml(t.rel)}" title="Close" aria-label="Close">×</span></button>`;
        })
        .join('')}</div>
      <div class="afm-tabtools">
        ${active?.stale ? `<span class="afm-stale">${active.stale.gone ? 'deleted on disk' : 'changed on disk'}</span>${active.stale.gone ? '' : '<button type="button" class="btn tiny" data-tool="reload">Reload</button>'}` : ''}
        ${active && state.git?.files.has(active.rel) ? '<button type="button" class="btn tiny" data-tool="diff" title="What changed since the last commit">Diff</button>' : ''}
        <button type="button" class="btn tiny" data-tool="mention" title="Type this file's path into the CLI" ${deps.term() ? '' : 'disabled'}>Mention</button>
        <button type="button" class="btn tiny primary" data-tool="save" ${active?.ed && dirtyOf(active) && !active.saving ? '' : 'disabled'}>${active?.saving ? 'Saving...' : 'Save'}</button>
        ${narrow ? '<button type="button" class="btn tiny" data-tool="hide" title="Back to the terminal">Terminal</button>' : ''}
      </div>`
    : '';
  for (const t of tabs) t.host.hidden = t !== active;
  $('afm-tabs').querySelector('.afm-tab.active')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  rememberTabs();
  // hosts of other agents' tabs stay in the page (unsaved work) but hidden
  for (const h of $('afm-editor-body').children) if (h.dataset.agent !== agent?.id) h.hidden = true;
  $('afm-split').classList.toggle('has-editor', tabs.length > 0 && !state.editorHidden);
  layoutEditor();
  if (state.dirs.has('')) renderTree();
}

// The editor shows when files are open; and always (full height, with a welcome when nothing is open) while the
// terminal is minimized or there is none (the agent was never started): see setTerminalMode().
function layoutEditor() {
  const split = $('afm-split');
  const termAway = split.classList.contains('term-min') || split.classList.contains('term-none');
  const has = Boolean(state) && (termAway || (state.tabs.length > 0 && !state.editorHidden));
  $('afm-editor').hidden = !has;
  $('afm-editor').classList.toggle('empty', !state?.tabs.length);
  $('afm-hsash').hidden = !has || narrow || termAway;
  split.classList.toggle('has-editor', has);
}

async function onTabsClick(e) {
  const close = e.target.closest('[data-close]')?.dataset.close;
  if (close) {
    e.stopPropagation();
    return closeTab(close);
  }
  const tool = e.target.closest('[data-tool]')?.dataset.tool;
  const active = tabOf(state.active);
  if (tool === 'save' && active) return saveTab(active);
  if (tool === 'mention' && active) return mention(active.rel);
  if (tool === 'diff' && active) return showDiff(active.rel);
  if (tool === 'hide') {
    state.editorHidden = true;
    layoutEditor();
    return deps.term()?.focus();
  }
  if (tool === 'reload' && active?.stale) {
    const r = await ask({ title: 'Reload from disk?', html: `<p>Your unsaved changes to <b>${escapeHtml(active.rel)}</b> will be lost.</p>`, buttons: [{ label: 'Reload', value: 'ok', kind: 'danger' }] });
    if (!r) return undefined;
    active.original = active.stale.content;
    active.ed.setValue(active.stale.content.replace(/^\uFEFF/, ''), { keepPosition: true });
    active.stale = false;
    return renderTabs();
  }
  const tab = e.target.closest('[data-tab]')?.dataset.tab;
  if (tab) {
    state.active = tab;
    state.editorHidden = false;
    renderTabs();
    tabOf(tab)?.ed?.focus();
    state.selected = tab;
    renderTree();
  }
  return undefined;
}

async function closeTab(rel) {
  const tab = tabOf(rel);
  if (!tab) return;
  if (dirtyOf(tab)) {
    const r = await ask({ title: 'Unsaved changes', html: `<p>Save the changes to <b>${escapeHtml(rel)}</b>?</p>`, buttons: [{ label: 'Save', value: 'save', kind: 'primary' }, { label: "Don't save", value: 'discard', kind: 'danger' }] });
    if (!r) return;
    if (r.button === 'save') {
      await saveTab(tab);
      if (dirtyOf(tab)) return;
    }
  }
  dropTab(tab);
}

function dropTab(tab, { render = true } = {}) {
  tab.ed?.destroy();
  tab.host.remove();
  const at = state.tabs.indexOf(tab);
  state.tabs = state.tabs.filter((t) => t !== tab);
  if (state.active === tab.rel) state.active = (state.tabs[at] ?? state.tabs[at - 1] ?? null)?.rel ?? null;
  if (render) renderTabs();
}

// ---------- images and PDFs ----------

const IMAGE_EXT = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'avif', 'bmp', 'ico', 'svg']);
function viewKind(rel) {
  const ext = rel.includes('.') ? rel.slice(rel.lastIndexOf('.') + 1).toLowerCase() : '';
  return ext === 'pdf' ? 'pdf' : IMAGE_EXT.has(ext) ? 'image' : null;
}

// Shows an image (fit, 100%, zoom with the buttons or Ctrl+wheel, on a light / dark / checkered background) or a PDF
// (the browser's own viewer) in the tab's host instead of an editor.
function mountViewer(tab, kind) {
  const src = () => url('view', { path: tab.rel, v: Date.now() });
  const host = tab.host;
  host.classList.add('afm-viewer', `afm-viewer-${kind}`);
  if (kind === 'pdf') {
    host.innerHTML = `<div class="afm-vbar"><span class="afm-vinfo muted">PDF · ${escapeHtml(tab.rel)}</span><span class="spacer"></span><button type="button" class="btn tiny" data-v="open">Open in a new window</button><button type="button" class="btn tiny" data-v="download">Download</button></div><iframe class="afm-pdf" title="${escapeHtml(baseName(tab.rel))}"></iframe>`;
    const frame = host.querySelector('iframe');
    frame.src = src();
    host.querySelector('.afm-vbar').addEventListener('click', (e) => {
      const act = e.target.closest('[data-v]')?.dataset.v;
      if (act === 'open') window.open(src(), '_blank', 'noopener');
      else if (act === 'download') download(tab.rel);
    });
    tab.viewer = { reload: () => (frame.src = src()) };
    return;
  }
  const bgs = ['check', 'dark', 'light'];
  const v = { zoom: 0, bg: pref.get('imageBg', 'check') }; // zoom 0 = fit
  host.innerHTML = `
    <div class="afm-vbar">
      <span class="afm-vinfo muted" data-info>Loading...</span>
      <span class="spacer"></span>
      <button type="button" class="btn tiny" data-v="fit" title="Fit in the window">Fit</button>
      <button type="button" class="btn tiny" data-v="actual" title="Actual size">100%</button>
      <button type="button" class="btn tiny icon" data-v="out" title="Zoom out (Ctrl+wheel)" aria-label="Zoom out">−</button>
      <span class="afm-vzoom" data-zoom>Fit</span>
      <button type="button" class="btn tiny icon" data-v="in" title="Zoom in (Ctrl+wheel)" aria-label="Zoom in">+</button>
      <button type="button" class="btn tiny" data-v="bg" title="Background behind transparent parts">Background</button>
      <button type="button" class="btn tiny" data-v="download">Download</button>
    </div>
    <div class="afm-vstage" data-bg="${v.bg}"><img alt="${escapeHtml(baseName(tab.rel))}" draggable="false" /></div>`;
  const img = host.querySelector('img');
  const stage = host.querySelector('.afm-vstage');
  const info = host.querySelector('[data-info]');
  let size = null;
  const apply = () => {
    const fit = v.zoom === 0;
    stage.classList.toggle('fit', fit);
    if (!fit && img.naturalWidth) {
      img.style.width = `${Math.max(1, Math.round(img.naturalWidth * v.zoom))}px`;
      img.style.height = 'auto';
    } else img.style.width = img.style.height = '';
    const shown = fit && img.naturalWidth ? Math.min(1, stage.clientWidth / img.naturalWidth, stage.clientHeight / img.naturalHeight) : v.zoom;
    host.querySelector('[data-zoom]').textContent = fit ? `Fit ${Math.round(shown * 100)}%` : `${Math.round(v.zoom * 100)}%`;
  };
  const zoomBy = (f) => {
    const current = v.zoom || Math.min(1, stage.clientWidth / (img.naturalWidth || 1), stage.clientHeight / (img.naturalHeight || 1));
    v.zoom = Math.min(16, Math.max(0.05, current * f));
    apply();
  };
  img.addEventListener('load', () => {
    size ??= entryOf(tab.rel)?.size ?? null; // a tab reopened at start may come before the tree
    info.textContent = `${img.naturalWidth} × ${img.naturalHeight}${size != null ? ` · ${formatBytes(size)}` : ''}`;
    apply();
  });
  img.addEventListener('error', () => {
    info.textContent = 'This image cannot be shown here.';
  });
  host.querySelector('.afm-vbar').addEventListener('click', (e) => {
    const act = e.target.closest('[data-v]')?.dataset.v;
    if (act === 'fit') ((v.zoom = 0), apply());
    else if (act === 'actual') ((v.zoom = 1), apply());
    else if (act === 'in') zoomBy(1.25);
    else if (act === 'out') zoomBy(0.8);
    else if (act === 'download') download(tab.rel);
    else if (act === 'bg') {
      v.bg = bgs[(bgs.indexOf(v.bg) + 1) % bgs.length];
      stage.dataset.bg = v.bg;
      pref.set('imageBg', v.bg);
    }
  });
  stage.addEventListener('wheel', (e) => {
    if (!e.ctrlKey && !e.metaKey) return;
    e.preventDefault();
    zoomBy(e.deltaY < 0 ? 1.15 : 1 / 1.15);
  }, { passive: false });
  new ResizeObserver(() => v.zoom === 0 && apply()).observe(stage);
  const load = () => {
    img.src = src();
    const entry = entryOf(tab.rel);
    size = entry?.size ?? null;
  };
  load();
  tab.viewer = { reload: load };
}

// ---------- many tabs ----------

const previewTabs = () => pref.get('previewTabs', false);

// The open tabs of the agent shown, kept for the next time its window opens (only once restoring is over).
function rememberTabs() {
  if (!agent || !state || state.restore || state.restoring) return;
  pref.set(`tabs.${agent.id}`, state.tabs.length ? { files: state.tabs.filter((t) => !t.preview).map((t) => t.rel), active: state.active } : null);
}

// Opens the tabs that were open last time, one after the other; stops when another agent is shown.
async function restoreTabs(s) {
  const saved = s.restore;
  s.restore = null;
  const files = Array.isArray(saved?.files) ? saved.files.filter((f) => typeof f === 'string').slice(0, 30) : [];
  s.restoring = true;
  for (const rel of files) {
    if (state !== s) return;
    if (!tabOf(rel)) await openFile(rel, { pin: true, quiet: true }).catch(() => {});
  }
  s.restoring = false;
  if (state !== s) return;
  if (saved?.active && tabOf(saved.active)) s.active = saved.active;
  renderTabs();
}

// Closes `list` (tabs of the agent shown). Unsaved ones are asked about once, all together.
async function closeTabs(list) {
  const dirty = list.filter(dirtyOf);
  if (dirty.length) {
    const names = dirty.map((t) => `<li>${escapeHtml(t.rel)}</li>`).join('');
    const r = await ask({
      title: dirty.length === 1 ? 'Unsaved changes' : `${dirty.length} files have unsaved changes`,
      html: `<ul class="afm-dirty-list">${names}</ul>`,
      buttons: [{ label: dirty.length === 1 ? 'Save' : 'Save all', value: 'save', kind: 'primary' }, { label: "Don't save", value: 'discard', kind: 'danger' }],
    });
    if (!r) return;
    if (r.button === 'save') {
      for (const t of dirty) await saveTab(t);
      list = list.filter((t) => !dirtyOf(t)); // a save that failed keeps its tab
    }
  }
  for (const t of list) dropTab(t, { render: false });
  renderTabs();
}

function onTabMenu(e) {
  const el = e.target.closest('[data-tab]');
  if (!el) return;
  e.preventDefault();
  const tab = tabOf(el.dataset.tab);
  if (!tab) return;
  const tabs = state.tabs;
  const at = tabs.indexOf(tab);
  contextMenu(e.clientX, e.clientY, [
    { label: 'Close', hint: closeKey, run: () => closeTab(tab.rel) },
    { label: 'Close others', disabled: tabs.length < 2, run: () => closeTabs(tabs.filter((t) => t !== tab)) },
    { label: 'Close to the right', disabled: at === tabs.length - 1, run: () => closeTabs(tabs.slice(at + 1)) },
    { label: 'Close saved', disabled: !tabs.some((t) => !dirtyOf(t)), run: () => closeTabs(tabs.filter((t) => !dirtyOf(t))) },
    { label: 'Close all', run: () => closeTabs([...tabs]) },
    '-',
    tab.preview && { label: 'Keep open', run: () => ((tab.preview = false), renderTabs()) },
    { label: 'Mention in CLI', disabled: !deps.term(), run: () => mention(tab.rel) },
    { label: 'Copy relative path', run: () => copyText(tab.rel).then(() => toast('Copied', 'ok')) },
    { label: 'Copy path', run: () => copyText(absPath(tab.rel)).then(() => toast('Copied', 'ok')) },
    { label: 'Show in the tree', run: () => revealInTree(tab.rel) },
    '-',
    ...systemItems(tab.rel, false, true),
  ]);
}

function revealInTree(rel) {
  for (let dir = parentOf(rel); dir; dir = parentOf(dir)) {
    if (!state.open.has(dir)) toggleDir(dir, true);
  }
  state.selected = rel;
  if (narrow) togglePanel(true);
  renderTree();
  $('afm').querySelector(`.afm-row[data-path="${CSS.escape(rel)}"]`)?.scrollIntoView({ block: 'nearest' });
}

// Switches to the next (+1) or previous (-1) tab.
function cycleTab(step) {
  const tabs = state?.tabs ?? [];
  if (tabs.length < 2) return;
  const at = tabs.indexOf(tabOf(state.active));
  const next = tabs[(at + step + tabs.length) % tabs.length];
  state.active = next.rel;
  state.editorHidden = false;
  renderTabs();
  next.ed?.focus();
}

// The app's own window (Electron) may take Ctrl+W / Ctrl+Tab; a browser keeps them for its own tabs.
const IN_APP = /Electron/i.test(navigator.userAgent);
const closeKey = IN_APP ? 'Ctrl+W' : 'Alt+W';

// Dragging a tab onto another moves it there.
let draggedTab = null;
function wireTabDrag() {
  const strip = $('afm-tabs');
  strip.addEventListener('dragstart', (e) => {
    const el = e.target.closest?.('.afm-tab');
    if (!el) return;
    draggedTab = el.dataset.tab;
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', el.dataset.tab);
    el.classList.add('dragging');
  });
  strip.addEventListener('dragover', (e) => {
    const el = e.target.closest?.('.afm-tab');
    if (!draggedTab || !el) return;
    e.preventDefault();
    for (const t of strip.querySelectorAll('.drop-before, .drop-after')) t.classList.remove('drop-before', 'drop-after');
    const r = el.getBoundingClientRect();
    el.classList.add(e.clientX < r.left + r.width / 2 ? 'drop-before' : 'drop-after');
  });
  strip.addEventListener('drop', (e) => {
    const el = e.target.closest?.('.afm-tab');
    if (!draggedTab || !el) return;
    e.preventDefault();
    const moving = tabOf(draggedTab);
    const target = tabOf(el.dataset.tab);
    if (moving && target && moving !== target) {
      const r = el.getBoundingClientRect();
      const after = e.clientX >= r.left + r.width / 2;
      state.tabs = state.tabs.filter((t) => t !== moving);
      state.tabs.splice(state.tabs.indexOf(target) + (after ? 1 : 0), 0, moving);
      renderTabs();
    }
  });
  strip.addEventListener('dragend', () => {
    draggedTab = null;
    for (const t of strip.querySelectorAll('.dragging, .drop-before, .drop-after')) t.classList.remove('dragging', 'drop-before', 'drop-after');
  });
}

// ---------- Ctrl+P: go to file ----------

let quick = null;
function openQuickOpen() {
  if (!agent) return;
  closeQuickOpen();
  const box = document.createElement('div');
  box.className = 'afm-quick';
  box.innerHTML = `<div class="afm-quick-card" role="dialog" aria-label="Go to file"><input type="search" placeholder="Go to file in ${escapeHtml(agent.name)}..." spellcheck="false" autocomplete="off" /><div class="afm-quick-list" role="listbox"></div><div class="afm-quick-foot muted"></div></div>`;
  $('agent-window').append(box);
  const input = box.querySelector('input');
  const list = box.querySelector('.afm-quick-list');
  quick = { box, results: [], index: 0, token: 0 };
  const draw = () => {
    list.innerHTML = quick.results.length
      ? quick.results.map((r, i) => `<div class="afm-quick-item ${i === quick.index ? 'active' : ''}" role="option" data-i="${i}"><span class="afm-icon ${iconClass({ name: baseName(r.path) })}"></span><span class="afm-quick-name">${hl(baseName(r.path), r.hits, r.path.length - baseName(r.path).length)}</span><span class="afm-quick-dir muted">${hl(parentOf(r.path), r.hits, 0)}</span></div>`).join('')
      : `<div class="afm-msg muted">${input.value.trim() ? 'No file matches.' : 'Type part of a file name.'}</div>`;
    list.querySelector('.active')?.scrollIntoView({ block: 'nearest' });
  };
  let timer = null;
  const search = () => {
    clearTimeout(timer);
    timer = setTimeout(async () => {
      const mine = ++quick.token;
      const q = input.value.trim();
      if (!q) {
        quick.results = [];
        box.querySelector('.afm-quick-foot').textContent = '';
        return draw();
      }
      try {
        const data = await api('GET', url('find', { q }));
        if (!quick || mine !== quick.token) return;
        quick.results = data.results;
        quick.index = 0;
        box.querySelector('.afm-quick-foot').textContent = `${data.total} files${data.cut ? ' (the first ones only)' : ''} · ↑↓ to choose, Enter to open`;
        draw();
      } catch (err) {
        list.innerHTML = `<div class="afm-msg">${escapeHtml(err.message)}</div>`;
      }
    }, 90);
  };
  const pick = (i) => {
    const r = quick?.results[i];
    closeQuickOpen();
    if (r) {
      reveal(r.path);
      openFile(r.path, { pin: true });
    }
  };
  input.addEventListener('input', search);
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      closeQuickOpen();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!quick.results.length) return;
      quick.index = (quick.index + (e.key === 'ArrowDown' ? 1 : -1) + quick.results.length) % quick.results.length;
      draw();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      pick(quick.index);
    }
  });
  list.addEventListener('click', (e) => {
    const item = e.target.closest('[data-i]');
    if (item) pick(Number(item.dataset.i));
  });
  box.addEventListener('mousedown', (e) => {
    if (e.target === box) closeQuickOpen();
  });
  draw();
  input.focus();
}

function closeQuickOpen() {
  quick?.box.remove();
  quick = null;
}

// the matched letters of `text` in bold; `offset`: where `text` starts in the full path the hits refer to
function hl(text, hits, offset) {
  const set = new Set(hits.map((h) => h - offset));
  return [...text].map((ch, i) => (set.has(i) ? `<b>${escapeHtml(ch)}</b>` : escapeHtml(ch))).join('');
}

// ---------- search in files ----------

function onPanelInput(e) {
  if (e.target.name === 'q') state.search.q = e.target.value;
}

async function runSearch() {
  const s = state;
  const q = s.search.q.trim();
  if (!q) {
    s.search.results = null;
    return renderResults();
  }
  s.search.busy = true;
  renderResults();
  try {
    const data = await api('GET', url('grep', { q, case: s.search.caseSensitive ? '1' : '0', regex: s.search.regex ? '1' : '0' }));
    s.search.results = data;
  } catch (err) {
    s.search.results = { error: err.message };
  } finally {
    s.search.busy = false;
    if (s === state) renderResults();
  }
}

function renderResults() {
  const box = $('afm')?.querySelector('[data-results]');
  if (!box) return;
  const r = state.search.results;
  if (state.search.busy) {
    box.innerHTML = '<div class="afm-msg muted">Searching...</div>';
    return;
  }
  if (!r) {
    box.innerHTML = '<div class="afm-msg muted">Press Enter to search. Files that .gitignore ignores are skipped.</div>';
    return;
  }
  if (r.error) {
    box.innerHTML = `<div class="afm-msg">${escapeHtml(r.error)}</div>`;
    return;
  }
  if (!r.matches.length) {
    box.innerHTML = '<div class="afm-msg muted">Nothing found.</div>';
    return;
  }
  const groups = new Map();
  for (const m of r.matches) {
    if (!groups.has(m.path)) groups.set(m.path, []);
    groups.get(m.path).push(m);
  }
  const q = state.search.q;
  let re = null;
  try {
    re = new RegExp(state.search.regex ? q : q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), state.search.caseSensitive ? 'g' : 'gi');
  } catch {
    re = null;
  }
  const mark = (text) => {
    if (!re) return escapeHtml(text);
    let out = '';
    let last = 0;
    for (const m of text.matchAll(re)) {
      if (!m[0]) break;
      out += `${escapeHtml(text.slice(last, m.index))}<mark>${escapeHtml(m[0])}</mark>`;
      last = m.index + m[0].length;
    }
    return out + escapeHtml(text.slice(last));
  };
  box.innerHTML = `<div class="afm-res-sum muted">${r.matches.length}${r.cut ? '+' : ''} matches in ${groups.size} files · ${escapeHtml(r.engine)}</div>${[...groups]
    .map(
      ([file, list]) => `<div class="afm-res-file"><div class="afm-res-name" data-hit="${escapeHtml(file)}" title="${escapeHtml(file)}"><span class="afm-icon ${iconClass({ name: baseName(file) })}"></span><b>${escapeHtml(baseName(file))}</b><span class="muted ellipsis">${escapeHtml(parentOf(file))}</span><span class="afm-count">${list.length}</span></div>
        ${list.map((m) => `<div class="afm-res-line" data-hit="${escapeHtml(file)}" data-line="${m.line}"><span class="afm-ln">${m.line}</span><code>${mark(m.text.trim())}</code></div>`).join('')}</div>`,
    )
    .join('')}`;
}
