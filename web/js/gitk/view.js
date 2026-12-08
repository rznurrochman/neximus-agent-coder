// One repository in the Git menu, GitKraken-like: branches, remotes, tags, stashes and pull requests on the left,
// the commit graph in the middle, and on the right either the working-tree changes (stage files, hunks or lines,
// commit, amend) or the selected commit. Diffs, file history, blame, the conflict editor and pull requests open
// over the graph. The same view is the Git tab of an agent's window. Everything runs through server/git-kit.ts.
import { closeMenu, confirmAction, contextMenu, copyText, openDialog } from '../sql-api.js';
import { apiSudo } from '../sudo.js';
import { escapeHtml as esc, toast } from '../ui.js';
import { buildPatch, hunkSelection, parseConflicts, parseDiff, partial, resolveConflicts, splitHtml, unifiedHtml } from './diff.js';
import { ROW_H, graphSvg, laneColor, layout } from './graph.js';
import { Manage } from './manage.js';

const enc = encodeURIComponent;
const PAGE = 400;
const POLL_MS = 8000;
const LETTERS = { M: 'Modified', A: 'Added', D: 'Deleted', R: 'Renamed', C: 'Copied', U: 'Conflict', T: 'Type changed', '?': 'New' };

// ---------- shared: the GitHub account (set by menu.js / githubDialog) ----------

export const githubState = { status: null, listeners: new Set() };
export function setGithubStatus(status) {
  githubState.status = status;
  for (const fn of githubState.listeners) fn(status);
}

export async function githubDialog() {
  const s = githubState.status;
  if (s?.connected) {
    const ok = await confirmAction({
      title: 'GitHub',
      html: `<p>Connected as <b>${esc(s.login)}</b>${s.name ? ` (${esc(s.name)})` : ''}.</p><p class="muted">The token is kept encrypted on this machine. It is used for pull requests and for push / pull / fetch over HTTPS to github.com.</p>`,
      label: 'Disconnect',
    });
    if (ok) setGithubStatus(await apiSudo('DELETE', '/api/git/github'));
    return;
  }
  const result = await openDialog({
    title: 'Connect GitHub',
    html: `
      <p>Paste a GitHub <b>personal access token</b>. Neximus keeps it encrypted on this machine and uses it for pull requests, and for push / pull / fetch over HTTPS to github.com.</p>
      <label class="field"><span>Token</span><input type="password" name="token" autocomplete="off" spellcheck="false" placeholder="github_pat_... or ghp_..." required /></label>
      <p class="muted">Make one at <a href="https://github.com/settings/personal-access-tokens/new" target="_blank" rel="noopener">github.com &gt; Settings &gt; Developer settings &gt; Personal access tokens</a>. A fine-grained token needs, for your repositories: <b>Contents</b> read &amp; write, <b>Pull requests</b> read &amp; write, <b>Commit statuses</b> and <b>Checks</b> read. A classic token needs the <code>repo</code> scope.</p>`,
    buttons: [{ label: 'Connect', value: 'ok', kind: 'primary' }],
    setup: (d) => d.querySelector('[name=token]').focus(),
    submit: async (_v, d) => apiSudo('PUT', '/api/git/github', { token: d.querySelector('[name=token]').value }),
  });
  if (result) {
    setGithubStatus(result);
    toast(`GitHub connected as ${result.login}`, 'ok');
  }
}

// ---------- small helpers ----------

const ICON = {
  pull: '<path d="M12 4v12M7 11l5 5 5-5M5 20h14"/>',
  push: '<path d="M12 20V8M7 13l5-5 5 5M5 4h14"/>',
  fetch: '<path d="M4 12a8 8 0 0 1 14-5.3M20 12a8 8 0 0 1-14 5.3M18 3v4h-4M6 21v-4h4"/>',
  branch: '<circle cx="6" cy="5" r="2"/><circle cx="6" cy="19" r="2"/><circle cx="18" cy="7" r="2"/><path d="M6 7v10M18 9c0 5-12 3-12 8"/>',
  stash: '<rect x="4" y="4" width="16" height="5" rx="1"/><path d="M5 9v10h14V9M10 13h4"/>',
  pop: '<rect x="4" y="13" width="16" height="7" rx="1"/><path d="M12 3v7M9 7l3 3 3-3"/>',
  refresh: '<path d="M20 11a8 8 0 1 0-2.3 5.7M20 4v7h-7"/>',
  side: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/>',
  detail: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M15 4v16"/>',
  check: '<path d="m5 12 5 5 9-10"/>',
  cloud: '<path d="M7 18a4 4 0 0 1-.6-8A6 6 0 0 1 18 9a4.5 4.5 0 0 1-.5 9Z"/>',
  tag: '<path d="M3 12V4h8l9 9-8 8Z"/><circle cx="7.5" cy="7.5" r="1.3"/>',
  pr: '<circle cx="6" cy="5" r="2"/><circle cx="6" cy="19" r="2"/><circle cx="18" cy="19" r="2"/><path d="M6 7v10M18 17V9a3 3 0 0 0-3-3h-4M13 3l-2 3 2 3"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  close: '<path d="M6 6l12 12M18 6 6 18"/>',
  search: '<circle cx="11" cy="11" r="6"/><path d="m20 20-4-4"/>',
  computer: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>',
  caret: '<path d="m7 10 5 5 5-5"/>',
  github: '<path d="M12 3a9 9 0 0 0-2.8 17.5c.4.1.6-.2.6-.4v-1.6c-2.5.5-3-1.1-3-1.1-.4-1-1-1.3-1-1.3-.8-.6.1-.6.1-.6.9.1 1.4 1 1.4 1 .8 1.4 2.1 1 2.6.8.1-.6.3-1 .6-1.2-2-.2-4.1-1-4.1-4.4 0-1 .4-1.8.9-2.4-.1-.2-.4-1.1.1-2.4 0 0 .8-.2 2.5.9a8.6 8.6 0 0 1 4.5 0c1.7-1.1 2.5-.9 2.5-.9.5 1.3.2 2.2.1 2.4.6.6.9 1.4.9 2.4 0 3.4-2.1 4.2-4.1 4.4.3.3.6.8.6 1.6v2.4c0 .2.2.5.6.4A9 9 0 0 0 12 3Z"/>',
};
const icon = (name, cls = '') => `<svg class="gk-ico ${cls}" viewBox="0 0 24 24" aria-hidden="true">${ICON[name]}</svg>`;

function hashColor(text) {
  let h = 0;
  for (let i = 0; i < text.length; i++) h = (h * 31 + text.charCodeAt(i)) | 0;
  return `hsl(${Math.abs(h) % 360} 60% 55%)`;
}
const initials = (name) =>
  String(name || '?')
    .split(/[\s._-]+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((w) => w[0].toUpperCase())
    .join('') || '?';
const avatar = (name, email, size = '') => `<span class="gk-avatar ${size}" style="--a:${hashColor(email || name)}" title="${esc(name)}${email ? ` <${esc(email)}>` : ''}">${esc(initials(name))}</span>`;

export function ago(seconds) {
  if (!seconds) return '';
  const s = Math.max(0, Date.now() / 1000 - seconds);
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  if (s < 86400 * 30) return `${Math.floor(s / 86400)} d ago`;
  if (s < 86400 * 365) return `${Math.floor(s / (86400 * 30))} mo ago`;
  return `${Math.floor(s / (86400 * 365))} y ago`;
}
const fullDate = (seconds) => (seconds ? new Date(seconds * 1000).toLocaleString() : '');
const short = (sha) => String(sha ?? '').slice(0, 7);
const splitPath = (p) => {
  const i = p.lastIndexOf('/');
  return i < 0 ? ['', p] : [p.slice(0, i + 1), p.slice(i + 1)];
};
const letterOf = (f) => (f.conflict ? 'U' : f.untracked ? '?' : f.worktree !== '.' ? f.worktree : f.index);
const remember = (key, value) => {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {}
};
const recall = (key, fallback) => {
  try {
    const v = localStorage.getItem(key);
    return v == null ? fallback : JSON.parse(v);
  } catch {
    return fallback;
  }
};

// ---------- the view ----------

export class GitView {
  constructor(root, { repoId, name = '', embedded = false } = {}) {
    this.root = root;
    this.repoId = repoId;
    this.name = name;
    this.embedded = embedded;
    this.state = null;
    this.commits = [];
    this.more = false;
    this.selected = null; // 'WIP', a commit sha, or a stash sha
    this.detail = null; // the selected commit's details
    this.overlay = null; // { kind, ... }
    this.busy = 0;
    this.visible = false;
    this.sig = '';
    this.search = '';
    this.collapsed = new Set(recall('neximus.gitCollapsed', []));
    this.sideOpen = recall('neximus.gitSide', true);
    this.mobileTab = 'graph';
    this.diffMode = recall('neximus.gitDiffMode', 'unified');
    this.pulls = null; // { remote, slug, pulls } | { error }
    this.amend = false;
    this.message = { summary: '', body: '' };
    this.manage = new Manage(this, { ago }); // the bulk lists over the graph (manage.js)
    this.build();
    this.ghListener = () => this.renderSide();
    githubState.listeners.add(this.ghListener);
    this.resize = new ResizeObserver(() => this.layoutClass());
    this.resize.observe(root);
  }

  destroy() {
    this.hide();
    this.resize.disconnect();
    githubState.listeners.delete(this.ghListener);
    this.root.innerHTML = '';
  }

  show() {
    this.visible = true;
    this.root.hidden = false;
    this.refresh({ log: !this.commits.length });
    clearInterval(this.timer);
    this.timer = setInterval(() => {
      if (this.visible && !this.busy && !document.hidden) this.refresh({ quiet: true });
    }, POLL_MS);
  }

  hide() {
    this.visible = false;
    clearInterval(this.timer);
  }

  api(method, path, body) {
    return apiSudo(method, `/api/git/r/${enc(this.repoId)}${path}`, body);
  }

  layoutClass() {
    const w = this.root.clientWidth;
    if (!w) return;
    const el = this.el;
    const small = w < 900;
    // the branches panel floats over the graph when narrow: closed until asked for
    if (small && !el.classList.contains('gk-w-s')) el.classList.add('side-closed');
    if (!small && el.classList.contains('gk-w-s')) el.classList.toggle('side-closed', !recall('neximus.gitSide', true));
    const xs = w < 640;
    const wasXs = el.classList.contains('gk-w-xs');
    el.classList.toggle('gk-w-m', w < 1180);
    el.classList.toggle('gk-w-s', w < 900);
    el.classList.toggle('gk-w-xs', xs);
    if (xs !== wasXs && this.state?.status?.repo) this.renderGraph(); // fewer lanes fit
  }

  $(sel) {
    return this.el.querySelector(sel);
  }

  // ---------- skeleton ----------

  build() {
    this.root.innerHTML = `
      <div class="gk${this.embedded ? ' gk-embedded' : ''}">
        <header class="gk-bar">
          <button type="button" class="gk-tb" data-tb="side" title="Show / hide branches, tags and stashes">${icon('side')}</button>
          <div class="gk-repo"><b data-repo-name></b><span class="gk-on" data-on></span></div>
          <span class="gk-tsep"></span>
          <div class="gk-split"><button type="button" class="gk-tb" data-tb="pull" title="Pull">${icon('pull')}<span>Pull</span></button><button type="button" class="gk-tb caret" data-tb="pull-menu" title="How to pull">${icon('caret')}</button></div>
          <div class="gk-split"><button type="button" class="gk-tb" data-tb="push" title="Push the current branch">${icon('push')}<span>Push</span></button><button type="button" class="gk-tb caret" data-tb="push-menu" title="More push options">${icon('caret')}</button></div>
          <button type="button" class="gk-tb" data-tb="fetch" title="Fetch all remotes">${icon('fetch')}<span>Fetch</span></button>
          <button type="button" class="gk-tb" data-tb="branch" title="New branch at HEAD">${icon('branch')}<span>Branch</span></button>
          <button type="button" class="gk-tb" data-tb="stash" title="Stash the changes">${icon('stash')}<span>Stash</span></button>
          <button type="button" class="gk-tb" data-tb="pop" title="Pop the latest stash">${icon('pop')}<span>Pop</span></button>
          <span class="spacer"></span>
          <label class="gk-search">${icon('search')}<input type="search" data-search placeholder="Find commits" spellcheck="false" /></label>
          <button type="button" class="gk-tb" data-tb="refresh" title="Refresh">${icon('refresh')}</button>
          <span class="gk-spin" data-spin hidden></span>
        </header>
        <div class="gk-opbar" data-opbar hidden></div>
        <div class="gk-body">
          <aside class="gk-side" data-side></aside>
          <div class="gk-scrim" data-scrim></div>
          <section class="gk-center">
            <div class="gk-graph" data-graph>
              <div class="gk-ghead" data-ghead><span class="gk-c-graph">Graph</span><span class="gk-c-msg">Commit message</span><span class="gk-c-author">Author</span><span class="gk-c-date">Date</span><span class="gk-c-sha">SHA</span></div>
              <div class="gk-rows-scroll" data-scroll><div class="gk-rows" data-rows></div></div>
            </div>
            <div class="gk-overlay" data-overlay hidden></div>
          </section>
          <aside class="gk-detail" data-detail></aside>
        </div>
        <nav class="gk-mtabs" data-mtabs><button data-mt="side">Branches</button><button data-mt="graph">Graph</button><button data-mt="detail">Changes</button></nav>
        <div class="gk-empty" data-empty hidden></div>
      </div>`;
    this.el = this.root.firstElementChild;
    this.el.classList.toggle('side-closed', !this.sideOpen);
    this.$('[data-repo-name]').textContent = this.name;
    this.layoutClass();
    this.setMobileTab('graph');
    this.bind();
  }

  setRepoName(name) {
    this.name = name;
    this.$('[data-repo-name]').textContent = name;
  }

  setMobileTab(tab) {
    this.mobileTab = tab;
    this.el.dataset.mtab = tab;
    for (const b of this.el.querySelectorAll('[data-mt]')) b.classList.toggle('active', b.dataset.mt === tab);
  }

  bind() {
    const el = this.el;
    el.addEventListener('click', (e) => this.onClick(e));
    el.addEventListener('dblclick', (e) => this.onDblClick(e));
    el.addEventListener('contextmenu', (e) => this.onContext(e));
    el.addEventListener('keydown', (e) => {
      // (an Esc that cleared a bulk selection first leaves the overlay open)
      if (e.key === 'Escape' && this.overlay && !e.defaultPrevented) {
        e.stopPropagation();
        this.closeOverlay();
      }
    });
    this.$('[data-search]').addEventListener('input', (e) => {
      this.search = e.target.value.trim().toLowerCase();
      this.applySearch();
    });
    this.$('[data-search]').addEventListener('keydown', (e) => {
      if (e.key === 'Enter') this.nextMatch(e.shiftKey ? -1 : 1);
    });
    // drag a branch onto another: merge or rebase
    el.addEventListener('dragstart', (e) => {
      const pill = e.target.closest('[data-drag]');
      if (!pill) return;
      e.dataTransfer.setData('text/x-neximus-ref', JSON.stringify({ kind: pill.dataset.kind, name: pill.dataset.name }));
      e.dataTransfer.effectAllowed = 'move';
    });
    el.addEventListener('dragover', (e) => {
      const target = e.target.closest('[data-drop]');
      if (!target || !e.dataTransfer.types.includes('text/x-neximus-ref')) return;
      e.preventDefault();
      for (const t of el.querySelectorAll('.drop-hover')) t.classList.remove('drop-hover');
      target.classList.add('drop-hover');
    });
    el.addEventListener('dragleave', (e) => e.target.closest?.('[data-drop]')?.classList.remove('drop-hover'));
    el.addEventListener('drop', (e) => {
      const target = e.target.closest('[data-drop]');
      for (const t of el.querySelectorAll('.drop-hover')) t.classList.remove('drop-hover');
      if (!target) return;
      e.preventDefault();
      let src;
      try {
        src = JSON.parse(e.dataTransfer.getData('text/x-neximus-ref'));
      } catch {
        return;
      }
      this.dropMenu(e.clientX, e.clientY, src, target.dataset.name);
    });
  }

  // ---------- loading ----------

  signature(s) {
    if (!s?.status?.repo) return 'none';
    return JSON.stringify([s.headSha, s.branches.map((b) => b.name + b.sha), s.remoteBranches.map((b) => b.name + b.sha), s.tags.map((t) => t.name + t.sha), s.stashes.map((x) => x.sha)]);
  }

  async refresh({ log = false, quiet = false } = {}) {
    if (this.loading) return this.loading;
    this.loading = (async () => {
      if (!quiet) this.spin(1);
      try {
        const state = await this.api('GET', '/state');
        const sig = this.signature(state);
        const filesSig = JSON.stringify(state.status?.files ?? []);
        const changed = sig !== this.sig;
        const filesChanged = filesSig !== this.filesSig || state.operation !== this.state?.operation;
        this.state = state;
        this.filesSig = filesSig;
        if (!state.status.repo) {
          this.sig = sig;
          this.renderEmpty();
          return;
        }
        this.$('[data-empty]').hidden = true;
        if (log || changed) {
          this.sig = sig;
          this.worktrees = null; // (a branch came or went: read the worktrees again too)
          await this.loadLog(Math.max(PAGE, this.commits.length));
        }
        if (!quiet || changed || filesChanged) this.render();
        if (this.selected === 'WIP' && filesChanged && this.overlay?.kind === 'diff' && !this.overlay.sha) this.reloadDiff();
      } catch (err) {
        if (!quiet) toast(err.message, 'error');
      } finally {
        if (!quiet) this.spin(-1);
        this.loading = null;
      }
    })();
    return this.loading;
  }

  async loadLog(limit = PAGE) {
    const data = await this.api('GET', `/log?limit=${limit}`);
    this.commits = data.commits;
    this.more = data.more;
  }

  async loadMore() {
    this.spin(1);
    try {
      const data = await this.api('GET', `/log?skip=${this.commits.length}&limit=${PAGE}`);
      this.commits = this.commits.concat(data.commits);
      this.more = data.more;
      this.renderGraph();
    } catch (err) {
      toast(err.message, 'error');
    } finally {
      this.spin(-1);
    }
  }

  spin(delta) {
    this.busy = Math.max(0, this.busy + delta);
    this.$('[data-spin]').hidden = !this.busy;
    this.el.classList.toggle('gk-busy', this.busy > 0);
  }

  // Runs an action; the result's output goes to a toast, then everything is read again.
  async act(action, body = {}, { done = '', quiet = false } = {}) {
    this.spin(1);
    try {
      const res = await this.api('POST', `/${action}`, body);
      if (res?.conflicts) {
        toast('Stopped for conflicts: resolve them on the right, then Continue.', 'error');
        this.select('WIP');
      } else if (!quiet) {
        const text = done || String(res?.output ?? '').trim().split('\n').slice(-2).join(' ');
        if (text) toast(text.length > 220 ? `${text.slice(0, 220)}…` : text, 'ok');
      }
      await this.refresh({ log: true, quiet: true });
      this.render();
      return res;
    } catch (err) {
      toast(err.message, 'error');
      throw err;
    } finally {
      this.spin(-1);
    }
  }

  // ---------- rendering ----------

  renderEmpty() {
    const empty = this.$('[data-empty]');
    empty.hidden = false;
    empty.innerHTML = `
      <div class="gk-empty-card">
        ${icon('branch', 'big')}
        <h3>Not a git repository</h3>
        <p class="muted">This folder has no git repository yet.</p>
        <button type="button" class="btn primary" data-init>Initialize a repository here</button>
      </div>`;
    empty.querySelector('[data-init]').onclick = async () => {
      try {
        await this.api('POST', '/init');
        toast('Repository created', 'ok');
        this.refresh({ log: true });
      } catch (err) {
        toast(err.message, 'error');
      }
    };
  }

  render() {
    if (!this.state?.status?.repo) return;
    this.renderBar();
    this.renderSide();
    this.renderGraph();
    this.renderDetail();
  }

  renderBar() {
    const { status, operation, stashes } = this.state;
    const on = this.$('[data-on]');
    on.innerHTML = status.branch
      ? `${icon('branch')}<span>${esc(status.branch)}</span>${status.ahead ? `<b class="ahead">↑${status.ahead}</b>` : ''}${status.behind ? `<b class="behind">↓${status.behind}</b>` : ''}`
      : `<span class="detached">detached at ${esc(status.head ?? '')}</span>`;
    this.$('[data-tb=pop]').disabled = !stashes.length;
    this.$('[data-tb=pull] span').textContent = { ff: 'Pull', merge: 'Pull', rebase: 'Pull' }[this.pullMode()];
    this.$('[data-tb=pull]').title = `Pull (${{ ff: 'fast-forward only', merge: 'merge', rebase: 'rebase' }[this.pullMode()]})`;
    const bar = this.$('[data-opbar]');
    const conflicts = (status.files ?? []).filter((f) => f.conflict).length;
    if (operation || conflicts) {
      const label = { merge: 'Merge', rebase: 'Rebase', 'cherry-pick': 'Cherry-pick', revert: 'Revert' }[operation] ?? 'Conflicts';
      bar.hidden = false;
      bar.innerHTML = `
        <b>${operation ? `${label} in progress` : 'Unresolved conflicts'}</b>
        <span>${conflicts ? `${conflicts} conflicted file${conflicts === 1 ? '' : 's'}: resolve them in the Changes panel.` : 'No conflicts left.'}</span>
        <span class="spacer"></span>
        ${operation ? `<button type="button" class="btn small primary" data-op="continue" ${conflicts ? 'disabled' : ''}>Continue</button>` : ''}
        ${operation && operation !== 'merge' ? '<button type="button" class="btn small" data-op="skip">Skip</button>' : ''}
        ${operation ? '<button type="button" class="btn small danger" data-op="abort">Abort</button>' : ''}`;
    } else bar.hidden = true;
  }

  pullMode() {
    return recall(`neximus.gitPull.${this.repoId}`, 'ff');
  }

  // which refs point at each commit
  refsByCommit() {
    const map = new Map();
    const add = (sha, ref) => {
      if (!map.has(sha)) map.set(sha, []);
      map.get(sha).push(ref);
    };
    const s = this.state;
    const remoteSame = new Set();
    for (const b of s.branches) {
      const twins = s.remoteBranches.filter((r) => r.branch === b.name && r.sha === b.sha).map((r) => r.remote);
      for (const t of twins) remoteSame.add(`${t}/${b.name}`);
      add(b.sha, { kind: 'local', name: b.name, current: b.current, remotes: twins });
    }
    for (const r of s.remoteBranches) if (!remoteSame.has(r.name)) add(r.sha, { kind: 'remote', name: r.name });
    for (const t of s.tags) add(t.sha, { kind: 'tag', name: t.name });
    if (!s.status.branch && s.headSha) add(s.headSha, { kind: 'head', name: 'HEAD' });
    return map;
  }

  refPill(ref, color) {
    const k = ref.kind;
    if (k === 'tag') return `<span class="gk-pill tag" data-ref-kind="tag" data-name="${esc(ref.name)}" title="Tag ${esc(ref.name)}">${icon('tag')}${esc(ref.name)}</span>`;
    if (k === 'head') return `<span class="gk-pill head" style="--pc:${color}">HEAD</span>`;
    const drag = `draggable="true" data-drag data-kind="${k}" data-name="${esc(ref.name)}"`;
    if (k === 'remote') return `<span class="gk-pill remote" style="--pc:${color}" ${drag} data-ref-kind="remote" title="Remote branch ${esc(ref.name)} (drag onto a branch to merge or rebase)">${icon('cloud')}${esc(ref.name)}</span>`;
    return `<span class="gk-pill local${ref.current ? ' current' : ''}" style="--pc:${color}" ${drag} data-drop data-ref-kind="local" title="${ref.current ? 'Current branch' : 'Branch'} ${esc(ref.name)} (double-click to check out, drag onto a branch to merge or rebase)">${ref.current ? icon('check') : ''}${esc(ref.name)}${ref.remotes?.length ? `<i>${icon('cloud')}</i>` : icon('computer', 'local-only')}</span>`;
  }

  rowsData() {
    const s = this.state;
    const dirty = (s.status.files ?? []).length > 0;
    const list = this.commits.map((c) => ({ sha: c.sha, parents: c.parents }));
    if (dirty) list.unshift({ sha: 'WIP', parents: s.headSha ? [s.headSha] : [] });
    return { list, dirty };
  }

  renderGraph() {
    const s = this.state;
    const { list, dirty } = this.rowsData();
    const lay = layout(list);
    this.layout = lay;
    const nodes = list.map((c, i) => {
      if (c.sha === 'WIP') return { kind: 'wip' };
      const commit = this.commits[dirty ? i - 1 : i];
      return { kind: commit.parents.length > 1 ? 'merge' : 'commit', head: c.sha === s.headSha, initials: commit.parents.length > 1 ? '' : initials(commit.author) };
    });
    const { svg, width } = graphSvg(lay, nodes, this.el.classList.contains('gk-w-xs') ? 6 : 14);
    this.graphWidth = width;
    const colW = Math.max(width, 64); // room for the column title too
    const refs = this.refsByCommit();
    const rows = list.map((c, i) => {
      const color = laneColor(lay.rows[i].lane);
      if (c.sha === 'WIP') {
        const n = s.status.files.length;
        return `<div class="gk-row wip${this.selected === 'WIP' ? ' sel' : ''}" data-sha="WIP" style="--lc:${color}"><span class="gk-c-graph" style="width:${colW}px"></span><span class="gk-c-msg"><span class="gk-wip-label">// WIP</span><span class="muted">${n} file${n === 1 ? '' : 's'} changed${s.status.branch ? ` on ${esc(s.status.branch)}` : ''}</span></span><span class="gk-c-author"></span><span class="gk-c-date"></span><span class="gk-c-sha"></span></div>`;
      }
      const commit = this.commits[dirty ? i - 1 : i];
      const pills = (refs.get(c.sha) ?? []).map((r) => this.refPill(r, color)).join('');
      const stash = s.stashes.find((x) => x.sha === c.sha);
      return `<div class="gk-row${this.selected === c.sha ? ' sel' : ''}${c.sha === s.headSha ? ' head' : ''}${commit.parents.length > 1 ? ' merge' : ''}" data-sha="${c.sha}" style="--lc:${color}"><span class="gk-c-graph" style="width:${colW}px"></span><span class="gk-c-msg">${pills}${stash ? `<span class="gk-pill stash">${icon('stash')}${esc(stash.ref)}</span>` : ''}<span class="gk-subj">${esc(commit.subject)}</span></span><span class="gk-c-author">${avatar(commit.author, commit.email, 'sm')}<span>${esc(commit.author)}</span></span><span class="gk-c-date" title="${esc(fullDate(commit.date))}">${esc(ago(commit.date))}</span><span class="gk-c-sha">${short(c.sha)}</span></div>`;
    });
    const more = this.more ? `<div class="gk-more"><button type="button" class="btn small" data-more>Load ${PAGE} more commits</button></div>` : '';
    const empty = !list.length ? '<div class="gk-noc muted">No commits yet. Stage your files and make the first commit.</div>' : '';
    const box = this.$('[data-rows]');
    box.innerHTML = `${svg}${rows.join('')}${more}${empty}`;
    box.style.setProperty('--gw', `${width}px`);
    this.$('[data-ghead] .gk-c-graph').style.width = `${colW}px`;
    this.applySearch();
  }

  applySearch() {
    const q = this.search;
    let n = 0;
    for (const row of this.el.querySelectorAll('.gk-row[data-sha]')) {
      if (!q || row.dataset.sha === 'WIP') {
        row.classList.remove('dim', 'hit');
        continue;
      }
      const c = this.commits.find((x) => x.sha === row.dataset.sha);
      const hit = c && (c.subject.toLowerCase().includes(q) || c.author.toLowerCase().includes(q) || c.email.toLowerCase().includes(q) || c.sha.startsWith(q));
      row.classList.toggle('dim', !hit);
      row.classList.toggle('hit', Boolean(hit));
      if (hit) n++;
    }
    this.$('[data-search]').title = q ? `${n} matching commit${n === 1 ? '' : 's'} (Enter: next)` : '';
  }

  nextMatch(dir) {
    const hits = [...this.el.querySelectorAll('.gk-row.hit')];
    if (!hits.length) return;
    const i = hits.findIndex((r) => r.dataset.sha === this.selected);
    const next = hits[(i + dir + hits.length) % hits.length];
    this.select(next.dataset.sha);
  }

  scrollTo(sha) {
    const row = this.el.querySelector(`.gk-row[data-sha="${CSS.escape(sha)}"]`);
    row?.scrollIntoView({ block: 'nearest' });
    return Boolean(row);
  }

  // ---------- left: branches, remotes, tags, stashes, pull requests ----------

  section(key, title, count, body, extra = '') {
    const closed = this.collapsed.has(key);
    return `<section class="gk-sec${closed ? ' closed' : ''}" data-sec="${key}"><h4 data-toggle-sec="${key}"><span class="tw">${icon('caret')}</span>${title}<b>${count}</b><span class="spacer"></span>${extra}</h4><div class="gk-sec-body">${body}</div></section>`;
  }

  renderSide() {
    if (!this.state?.status?.repo) return;
    const s = this.state;
    const side = this.$('[data-side]');
    const filter = side.querySelector('[data-filter]')?.value ?? '';
    const f = filter.toLowerCase();
    const match = (name) => !f || name.toLowerCase().includes(f);
    const local = s.branches
      .filter((b) => match(b.name))
      .map(
        (b) => `<div class="gk-item${b.current ? ' current' : ''}" data-kind="local" data-name="${esc(b.name)}" data-sha="${b.sha}" draggable="true" data-drag data-drop title="${esc(b.name)}${b.upstream ? ` → ${esc(b.upstream)}` : ' (not on a remote)'}">
          <span class="gk-item-ico">${b.current ? icon('check') : icon('branch')}</span><span class="gk-item-name">${esc(b.name)}</span>
          ${b.ahead ? `<b class="ahead" title="${b.ahead} to push">↑${b.ahead}</b>` : ''}${b.behind ? `<b class="behind" title="${b.behind} to pull">↓${b.behind}</b>` : ''}${b.gone ? '<b class="gone" title="Its remote branch is gone">gone</b>' : ''}</div>`,
      )
      .join('');
    const remotes = s.remotes
      .map((r) => {
        const list = s.remoteBranches.filter((b) => b.remote === r.name && match(b.name));
        return `<div class="gk-remote" data-kind="remote-name" data-name="${esc(r.name)}" title="${esc(r.fetch ?? '')}">${r.github ? icon('github') : icon('cloud')}<span>${esc(r.name)}</span></div>${list
          .map((b) => `<div class="gk-item sub" data-kind="remote" data-name="${esc(b.name)}" data-sha="${b.sha}" draggable="true" data-drag title="${esc(b.name)}"><span class="gk-item-ico">${icon('branch')}</span><span class="gk-item-name">${esc(b.branch)}</span></div>`)
          .join('')}`;
      })
      .join('');
    const tags = s.tags
      .filter((t) => match(t.name))
      .map((t) => `<div class="gk-item" data-kind="tag" data-name="${esc(t.name)}" data-sha="${t.sha}"><span class="gk-item-ico">${icon('tag')}</span><span class="gk-item-name">${esc(t.name)}</span></div>`)
      .join('');
    const stashes = s.stashes
      .map((x) => `<div class="gk-item" data-kind="stash" data-name="${esc(x.ref)}" data-sha="${x.sha}" title="${esc(x.message)}"><span class="gk-item-ico">${icon('stash')}</span><span class="gk-item-name">${esc(x.message.replace(/^(On|WIP on) [^:]+: /, ''))}</span><small>${esc(ago(x.date))}</small></div>`)
      .join('');
    const gh = s.remotes.some((r) => r.github);
    let prs = '';
    if (gh) {
      if (!githubState.status?.connected) prs = `<div class="gk-side-note">Connect GitHub to see and open pull requests.<button type="button" class="btn small" data-gh-connect>${icon('github')} Connect GitHub</button></div>`;
      else if (!this.pulls) prs = '<div class="gk-side-note muted">Loading…</div>';
      else if (this.pulls.error) prs = `<div class="gk-side-note error">${esc(this.pulls.error)}</div>`;
      else if (!this.pulls.pulls.length) prs = '<div class="gk-side-note muted">No open pull requests.</div>';
      else
        prs = this.pulls.pulls
          .map((p) => `<div class="gk-item pr" data-kind="pr" data-name="${p.number}" title="${esc(p.title)}\n${esc(p.head)} → ${esc(p.base)} · ${esc(p.user)}"><span class="gk-item-ico">${icon('pr')}</span><span class="gk-item-name">#${p.number} ${esc(p.title)}</span>${p.draft ? '<b class="draft">draft</b>' : ''}</div>`)
          .join('');
      if (githubState.status?.connected && !this.pulls && !this.pullsLoading) this.loadPulls();
    }
    const hadFocus = document.activeElement === side.querySelector('[data-filter]');
    side.innerHTML = `
      <div class="gk-side-head"><input type="search" data-filter placeholder="Filter branches, tags…" spellcheck="false" value="${esc(filter)}" /></div>
      <div class="gk-side-scroll">
        ${this.section('local', 'Local', s.branches.length, local || '<div class="gk-side-note muted">No branches yet.</div>', `<button type="button" class="gk-mini" data-manage="b" title="Select several to delete them at once">${icon('check')}</button><button type="button" class="gk-mini" data-new-branch title="New branch">${icon('plus')}</button>`)}
        ${this.section('remote', 'Remote', s.remoteBranches.length, remotes || '<div class="gk-side-note muted">No remotes.</div>', `<button type="button" class="gk-mini" data-manage="r" title="Select several to delete them at once">${icon('check')}</button><button type="button" class="gk-mini" data-add-remote title="Add a remote">${icon('plus')}</button>`)}
        ${gh ? this.section('prs', 'Pull requests', this.pulls?.pulls?.length ?? '', prs, githubState.status?.connected ? `<button type="button" class="gk-mini" data-new-pr title="New pull request">${icon('plus')}</button><button type="button" class="gk-mini" data-reload-prs title="Reload">${icon('refresh')}</button>` : '') : ''}
        ${this.section('tags', 'Tags', s.tags.length, tags || '<div class="gk-side-note muted">No tags.</div>', `<button type="button" class="gk-mini" data-manage="t" title="Select several to delete them at once">${icon('check')}</button><button type="button" class="gk-mini" data-new-tag title="New tag at HEAD">${icon('plus')}</button>`)}
        ${this.section('stashes', 'Stashes', s.stashes.length, stashes || '<div class="gk-side-note muted">No stashes.</div>', s.stashes.length ? `<button type="button" class="gk-mini" data-manage="s" title="Select several to delete them at once">${icon('check')}</button>` : '')}
        ${this.worktreesSection()}
      </div>`;
    const input = side.querySelector('[data-filter]');
    input.addEventListener('input', () => {
      const pos = input.selectionStart;
      this.renderSide();
      const again = this.$('[data-filter]');
      again.focus();
      again.setSelectionRange(pos, pos);
    });
    if (hadFocus) input.focus();
    this.manage.changed();
  }

  // ---------- worktrees: parallel agents, each on its own branch in a worktree of an agent's repository ----------

  worktreesSection() {
    const agentRepo = String(this.repoId).startsWith('a-');
    if (!this.worktrees && !this.worktreesLoading) this.loadWorktrees();
    const list = this.worktrees?.error
      ? `<div class="gk-side-note error">${esc(this.worktrees.error)}</div>`
      : (this.worktrees?.worktrees ?? [])
          .map((w, i) => {
            const name = w.path.split('/').pop();
            return `<div class="gk-item" data-kind="worktree" data-name="${esc(w.path)}" data-sha="${esc(w.head ?? "")}" title="${esc(w.path)}${w.branch ? `\non ${esc(w.branch)}` : ''}"><span class="gk-item-ico">${icon(i === 0 ? 'computer' : 'branch')}</span><span class="gk-item-name">${esc(i === 0 ? `${name} (main)` : name)}</span>${w.branch ? `<small>${esc(w.branch)}</small>` : w.detached ? '<small>detached</small>' : ''}</div>`;
          })
          .join('');
    const finish = agentRepo && this.worktreeOf ? `<div class="gk-side-note">This agent works in a worktree of another agent's repository.<button type="button" class="btn small" data-finish-parallel>Merge and remove…</button></div>` : '';
    const add = agentRepo ? `<button type="button" class="gk-mini" data-parallel-agent title="Parallel agent: a new agent on a new branch, in a worktree of this repository">${icon('plus')}</button>` : '';
    return this.section('worktrees', 'Worktrees', this.worktrees?.worktrees?.length ?? '', `${finish}${list || '<div class="gk-side-note muted">Loading…</div>'}`, add);
  }

  async loadWorktrees() {
    this.worktreesLoading = true;
    try {
      this.worktrees = await this.api('GET', '/worktrees');
      // (is this agent itself a parallel agent? the repositories list says)
      if (String(this.repoId).startsWith('a-')) {
        const repos = await apiSudo('GET', '/api/git/repos');
        this.worktreeOf = repos.agents.find((a) => a.id === this.repoId)?.worktreeOf ?? null;
      }
    } catch (err) {
      this.worktrees = { error: err.message, worktrees: [] };
    } finally {
      this.worktreesLoading = false;
      this.renderSide();
    }
  }

  async parallelAgentDialog() {
    const result = await openDialog({
      title: 'Parallel agent',
      html: `<p>A new agent with the same CLI and settings, working on a <b>new branch</b> in its own folder (a git worktree beside this repository), so several agents change one repository without stepping on each other.</p>
        <label class="field"><span>New branch</span><input name="branch" value="agent/task-1" spellcheck="false" required /></label>
        <p class="muted">When it is done: open its Git view and choose <b>Merge and remove</b> to merge the branch back here and remove the worktree.</p>`,
      buttons: [{ label: 'Create', value: 'ok', kind: 'primary' }],
      setup: (d) => d.querySelector('[name=branch]').select(),
      submit: async (_v, d) => this.api('POST', '/parallel-agent', { branch: d.querySelector('[name=branch]').value.trim() }),
    });
    if (!result) return;
    toast(result.output, 'ok');
    this.worktrees = null;
    this.renderSide();
  }

  async finishParallel() {
    if (!(await confirmAction({ title: 'Merge and remove?', html: '<p>Merges this agent\'s branch into the branch its parent agent is on, then removes the worktree, the branch and this agent. Commit its changes first.</p>', label: 'Merge and remove', kind: 'primary' }))) return;
    this.spin(1);
    try {
      const r = await this.api('POST', '/finish-parallel', {});
      toast(r.output, 'ok');
    } catch (err) {
      toast(err.message, 'error');
    } finally {
      this.spin(-1);
    }
  }

  async loadPulls() {
    this.pullsLoading = true;
    try {
      this.pulls = await this.api('GET', '/pulls');
    } catch (err) {
      this.pulls = { error: err.message, pulls: [] };
    } finally {
      this.pullsLoading = false;
      this.renderSide();
    }
  }

  // ---------- right: the changes (WIP) or a commit ----------

  select(sha) {
    this.selected = sha;
    for (const row of this.el.querySelectorAll('.gk-row')) row.classList.toggle('sel', row.dataset.sha === sha);
    if (sha) this.scrollTo(sha);
    this.detail = null;
    this.renderDetail();
    if (sha && sha !== 'WIP') this.loadDetail(sha);
    if (this.el.classList.contains('gk-w-xs')) this.setMobileTab('detail');
  }

  async loadDetail(sha) {
    try {
      const d = await this.api('GET', `/commit?sha=${enc(sha)}`);
      if (this.selected !== sha) return;
      this.detail = d;
      this.renderDetail();
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  renderDetail() {
    const box = this.$('[data-detail]');
    const s = this.state;
    if (!s?.status?.repo) return;
    // the changes were all committed or stashed: nothing to show for "WIP" any more
    if (this.selected === 'WIP' && !(s.status.files ?? []).length && !s.operation) this.selected = null;
    if (!this.selected) {
      if ((s.status.files ?? []).length) return this.select('WIP');
      box.innerHTML = `<div class="gk-detail-empty muted">${icon('branch', 'big')}<p>Select a commit to see what it changed.</p><p>Working tree is clean.</p></div>`;
      return;
    }
    if (this.selected === 'WIP') return this.renderWip(box);
    const d = this.detail;
    if (!d) {
      box.innerHTML = '<div class="gk-detail-empty muted">Loading…</div>';
      return;
    }
    const stash = s.stashes.find((x) => x.sha === d.sha);
    const [subject, ...rest] = d.message.split('\n');
    const body = rest.join('\n').trim();
    const adds = d.files.reduce((n, f) => n + (f.add ?? 0), 0);
    const dels = d.files.reduce((n, f) => n + (f.del ?? 0), 0);
    box.innerHTML = `
      <div class="gk-commit">
        <div class="gk-commit-top">
          <span class="gk-sha-chip" data-copy="${d.sha}" title="Copy the full SHA">${stash ? esc(stash.ref) : `commit: ${short(d.sha)}`}</span>
          <span class="spacer"></span>
          ${stash ? `<button type="button" class="btn small" data-stash-act="apply">Apply</button><button type="button" class="btn small" data-stash-act="pop">Pop</button><button type="button" class="btn small danger" data-stash-act="drop">Delete</button>` : `<button type="button" class="btn small" data-commit-menu title="More actions">⋯</button>`}
        </div>
        <h3 class="gk-subject">${esc(subject)}</h3>
        ${body ? `<pre class="gk-body-text">${esc(body)}</pre>` : ''}
        <div class="gk-who">
          ${avatar(d.author, d.email, 'lg')}
          <div><b>${esc(d.author)}</b><span class="muted">authored ${esc(fullDate(d.date))}</span>${d.committer && (d.committer !== d.author || Math.abs(d.committerDate - d.date) > 60) ? `<span class="muted">committed by ${esc(d.committer)} · ${esc(fullDate(d.committerDate))}</span>` : ''}</div>
        </div>
        <div class="gk-parents">${d.parents.length ? `parent${d.parents.length > 1 ? 's' : ''}: ${d.parents.map((p) => `<a href="#" data-goto="${p}">${short(p)}</a>`).join(' ')}` : 'root commit'}</div>
        <div class="gk-files-head"><b>${d.files.length} file${d.files.length === 1 ? '' : 's'}</b><span class="add">+${adds}</span><span class="del">−${dels}</span></div>
        <div class="gk-filelist">${d.files.map((f) => this.fileRow(f, { sha: d.sha })).join('')}</div>
      </div>`;
  }

  fileRow(f, { sha = '', staged = false, wip = false } = {}) {
    const letter = wip ? letterOf(f) : f.status;
    const [dir, base] = splitPath(f.path);
    const counts = f.add != null ? `<span class="gk-counts"><span class="add">+${f.add}</span><span class="del">−${f.del}</span></span>` : '';
    const buttons = wip
      ? f.conflict
        ? `<button type="button" class="gk-fbtn" data-resolve="${esc(f.path)}">Resolve</button>`
        : staged
          ? `<button type="button" class="gk-fbtn" data-unstage="${esc(f.path)}" title="Unstage">Unstage</button>`
          : `<button type="button" class="gk-fbtn danger" data-discard="${esc(f.path)}" title="Discard the changes">Discard</button><button type="button" class="gk-fbtn" data-stage="${esc(f.path)}" title="Stage">Stage</button>`
      : '';
    const sel = this.overlay?.kind === 'diff' && this.overlay.path === f.path && (this.overlay.sha ?? '') === sha && Boolean(this.overlay.staged) === staged;
    return `<div class="gk-file${sel ? ' sel' : ''}" data-file="${esc(f.path)}" data-from="${esc(f.from ?? '')}" data-sha="${esc(sha)}" data-staged="${staged ? 1 : ''}" data-conflict="${f.conflict ? 1 : ''}" title="${esc(LETTERS[letter] ?? letter)}: ${esc(f.from ? `${f.from} → ${f.path}` : f.path)}">
      <span class="gk-letter" data-letter="${esc(letter)}">${esc(letter === '?' ? 'A' : letter)}</span><span class="gk-fpath"><span class="dir">${esc(dir)}</span>${esc(base)}</span>${counts}<span class="gk-fbtns">${buttons}</span></div>`;
  }

  renderWip(box) {
    const s = this.state;
    const files = s.status.files ?? [];
    const conflicts = files.filter((f) => f.conflict);
    const unstaged = files.filter((f) => !f.conflict && (f.untracked || f.worktree !== '.'));
    const staged = files.filter((f) => !f.conflict && !f.untracked && f.index !== '.' && f.index !== '?');
    const keep = this.$('[data-summary]');
    if (keep) {
      this.message.summary = keep.value;
      this.message.body = this.$('[data-body]').value;
    }
    const focus = document.activeElement?.closest?.('[data-summary],[data-body]')?.dataset;
    const merging = s.operation === 'merge';
    const label = this.amend ? 'Amend previous commit' : staged.length ? `Commit changes to ${staged.length} file${staged.length === 1 ? '' : 's'}` : unstaged.length ? 'Stage all & commit' : merging ? 'Commit merge' : 'Nothing to commit';
    box.innerHTML = `
      <div class="gk-wip">
        <div class="gk-wip-head"><b>${files.length} file change${files.length === 1 ? '' : 's'}</b>${s.status.branch ? ` on <span class="gk-on-branch">${esc(s.status.branch)}</span>` : ''}${s.status.more ? `<span class="muted"> (+${s.status.more} not listed)</span>` : ''}</div>
        ${conflicts.length ? `<section class="gk-wsec conflict"><h4>Conflicted files <b>${conflicts.length}</b></h4><div class="gk-filelist">${conflicts.map((f) => this.fileRow(f, { wip: true })).join('')}</div></section>` : ''}
        <section class="gk-wsec"><h4>Unstaged files <b>${unstaged.length}</b><span class="spacer"></span>${unstaged.length ? `<button type="button" class="gk-hbtn danger" data-discard-all title="Throw away every change">Discard all</button><button type="button" class="gk-hbtn" data-stage-all>Stage all</button>` : ''}</h4>
          <div class="gk-filelist">${unstaged.map((f) => this.fileRow(f, { wip: true })).join('') || '<div class="gk-side-note muted">Nothing to stage.</div>'}</div></section>
        <section class="gk-wsec"><h4>Staged files <b>${staged.length}</b><span class="spacer"></span>${staged.length ? '<button type="button" class="gk-hbtn" data-unstage-all>Unstage all</button>' : ''}</h4>
          <div class="gk-filelist">${staged.map((f) => this.fileRow(f, { wip: true, staged: true })).join('') || '<div class="gk-side-note muted">Stage files (or single hunks and lines in their diff) to commit them.</div>'}</div></section>
        <div class="gk-commitbox">
          <label class="check"><input type="checkbox" data-amend ${this.amend ? 'checked' : ''} ${s.headSha ? '' : 'disabled'} /><span>Amend previous commit</span></label>
          <div class="gk-summary-wrap"><input type="text" data-summary placeholder="Summary (required)" maxlength="200" spellcheck="true" value="${esc(this.message.summary)}" /><span class="gk-count" data-count>${this.message.summary.length ? 72 - this.message.summary.length : ''}</span></div>
          <textarea data-body rows="3" placeholder="Description" spellcheck="true">${esc(this.message.body)}</textarea>
          ${s.status.identity === false ? '<p class="gk-warn">Git does not know your name and e-mail yet: set <code>git config --global user.name</code> and <code>user.email</code>.</p>' : ''}
          <button type="button" class="btn primary gk-commit-btn" data-commit ${!this.amend && !staged.length && !unstaged.length && !merging ? 'disabled' : ''}>${esc(label)}</button>
        </div>
      </div>`;
    const summary = this.$('[data-summary]');
    summary.addEventListener('input', () => {
      this.message.summary = summary.value;
      const left = 72 - summary.value.length;
      const c = this.$('[data-count]');
      c.textContent = summary.value ? String(left) : '';
      c.classList.toggle('over', left < 0);
    });
    this.$('[data-body]').addEventListener('input', (e) => (this.message.body = e.target.value));
    summary.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) this.commitNow();
    });
    this.$('[data-body]').addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) this.commitNow();
    });
    if (focus) this.$(focus.summary !== undefined ? '[data-summary]' : '[data-body]')?.focus();
  }

  async commitNow() {
    const s = this.state;
    const summary = this.message.summary.trim();
    if (!summary) {
      toast('Write a summary for the commit.', 'error');
      this.$('[data-summary]')?.focus();
      return;
    }
    const message = this.message.body.trim() ? `${summary}\n\n${this.message.body.trim()}` : summary;
    const files = s.status.files ?? [];
    const staged = files.some((f) => !f.conflict && !f.untracked && f.index !== '.' && f.index !== '?');
    try {
      if (!staged && !this.amend && s.operation !== 'merge') await this.api('POST', '/stage-all', {});
      await this.act('commit', { message, amend: this.amend });
      this.message = { summary: '', body: '' };
      this.amend = false;
      this.renderDetail();
    } catch {}
  }

  // ---------- overlays over the graph ----------

  openOverlay(kind, html, data = {}) {
    const box = this.$('[data-overlay]');
    // the same state object stays (diff selections, history picks); a new kind starts a new one
    this.overlay = data && data.kind === kind ? data : { kind, ...data };
    box.hidden = false;
    box.innerHTML = html;
    box.tabIndex = -1;
    box.focus({ preventScroll: true });
    this.el.classList.add('has-overlay');
    if (this.el.classList.contains('gk-w-xs')) this.setMobileTab('graph');
  }

  closeOverlay() {
    const box = this.$('[data-overlay]');
    box.hidden = true;
    box.innerHTML = '';
    this.overlay = null;
    this.el.classList.remove('has-overlay');
    for (const f of this.el.querySelectorAll('.gk-file.sel')) f.classList.remove('sel');
  }

  overlayHead(title, sub, buttons = '') {
    return `<header class="gk-ohead"><div class="gk-otitle"><b>${title}</b>${sub ? `<span class="muted">${sub}</span>` : ''}</div><span class="spacer"></span>${buttons}<button type="button" class="gk-tb" data-close-overlay title="Close (Esc)">${icon('close')}</button></header>`;
  }

  // A file's diff: in a commit (sha), or in the working tree (staged or not).
  async openDiff({ path, from = '', sha = '', staged = false, conflict = false }) {
    if (conflict) return this.openConflict(path);
    this.overlay = { kind: 'diff', path, from, sha, staged, selected: new Map(), full: this.overlay?.full ?? false };
    for (const f of this.el.querySelectorAll('.gk-file')) f.classList.toggle('sel', f.dataset.file === path && f.dataset.sha === sha && Boolean(f.dataset.staged) === staged);
    await this.reloadDiff();
  }

  async reloadDiff() {
    const o = this.overlay;
    if (!o || o.kind !== 'diff') return;
    const q = new URLSearchParams({ path: o.path, context: o.full ? '100000' : '3' });
    if (o.from) q.set('from', o.from);
    if (o.sha) q.set('sha', o.sha);
    if (o.staged) q.set('staged', '1');
    try {
      const data = await this.api('GET', `/diff?${q}`);
      if (this.overlay !== o) return;
      o.data = data;
      o.parsed = parseDiff(data.diff);
      if (!o.parsed.hunks.length && !data.binary && !o.sha) {
        // nothing left on this side (all staged / unstaged): close
        this.closeOverlay();
        return;
      }
      o.selected = new Map();
      this.renderDiff();
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  renderDiff() {
    const o = this.overlay;
    const d = o.parsed;
    const wip = !o.sha;
    const canPart = wip && partial(d);
    const mode = this.el.classList.contains('gk-w-xs') ? 'unified' : this.diffMode;
    const where = o.sha ? `in ${short(o.sha)}` : o.staged ? 'staged changes' : o.data.untracked ? 'new file (not tracked yet)' : 'unstaged changes';
    const fileBtns = wip
      ? o.staged
        ? `<button type="button" class="btn small" data-file-act="unstage">Unstage file</button>`
        : `<button type="button" class="btn small danger" data-file-act="discard">Discard file</button><button type="button" class="btn small primary" data-file-act="stage">Stage file</button>`
      : '';
    const hunkBtns = (hi) =>
      canPart
        ? o.staged
          ? `<button type="button" class="gk-hbtn" data-hunk="unstage" data-h="${hi}">Unstage hunk</button>`
          : `<button type="button" class="gk-hbtn danger" data-hunk="discard" data-h="${hi}">Discard hunk</button><button type="button" class="gk-hbtn" data-hunk="stage" data-h="${hi}">Stage hunk</button>`
        : '';
    const body = mode === 'split' ? splitHtml(d, { actions: hunkBtns }) : unifiedHtml(d, { actions: hunkBtns, selected: o.selected, selectable: canPart });
    const [dir, base] = splitPath(o.path);
    const html = `
      <div class="gk-diffview">
        ${this.overlayHead(`<span class="dir">${esc(dir)}</span>${esc(base)}`, `${esc(where)}${o.from ? ` · renamed from ${esc(o.from)}` : ''}`, `
          <div class="gk-seg"><button type="button" data-diff-mode="unified" class="${mode === 'unified' ? 'on' : ''}">Unified</button><button type="button" data-diff-mode="split" class="${mode === 'split' ? 'on' : ''}">Split</button></div>
          <button type="button" class="btn small ${o.full ? 'on' : ''}" data-diff-full title="Show the whole file">Full file</button>
          <button type="button" class="btn small" data-file-history title="Commits that changed this file">History</button>
          <button type="button" class="btn small" data-file-blame title="Who changed each line">Blame</button>
          ${fileBtns}`)}
        ${canPart ? '<div class="gk-selbar" data-selbar hidden></div>' : ''}
        <div class="gk-diff-body ${mode}">${o.data.cut ? '<div class="gk-diff-note">The diff is long: only the first part is shown.</div>' : ''}${body}</div>
      </div>`;
    const keep = this.$('[data-overlay] .gk-diff-body')?.scrollTop ?? 0;
    const same = this.overlay?.kind === 'diff';
    this.openOverlay('diff', html, o);
    if (same) this.$('[data-overlay] .gk-diff-body').scrollTop = keep;
    this.renderSelbar();
  }

  renderSelbar() {
    const bar = this.$('[data-selbar]');
    const o = this.overlay;
    if (!bar || !o) return;
    let n = 0;
    for (const set of o.selected.values()) n += set.size;
    bar.hidden = !n;
    bar.innerHTML = n
      ? `<b>${n} line${n === 1 ? '' : 's'} selected</b><span class="spacer"></span>${o.staged ? '<button type="button" class="btn small primary" data-lines="unstage">Unstage lines</button>' : '<button type="button" class="btn small danger" data-lines="discard">Discard lines</button><button type="button" class="btn small primary" data-lines="stage">Stage lines</button>'}<button type="button" class="btn small" data-lines="clear">Clear</button>`
      : '';
  }

  async applyPart(mode, selection) {
    const o = this.overlay;
    const patch = buildPatch(o.parsed, selection, mode !== 'stage');
    if (!patch) return;
    if (mode === 'discard' && !(await confirmAction({ title: 'Discard these changes?', html: '<p>The chosen lines go back to how they are in the index. This cannot be undone.</p>', label: 'Discard' }))) return;
    try {
      await this.act('patch', { patch, mode }, { quiet: true });
      await this.reloadDiff();
    } catch {}
  }

  async fileAction(kind, path) {
    if (kind === 'discard') {
      const ok = await confirmAction({ title: 'Discard changes?', html: `<p>Throw away the changes in <b>${esc(path)}</b>? A new file is deleted. This cannot be undone.</p>`, label: 'Discard' });
      if (!ok) return;
    }
    try {
      await this.act(kind, { paths: [path] }, { quiet: true });
      if (this.overlay?.kind === 'diff' && this.overlay.path === path) {
        // follow the file to the other side, or close when nothing is left
        const f = (this.state.status.files ?? []).find((x) => x.path === path);
        if (!f) this.closeOverlay();
        else if (kind === 'stage' && !f.untracked && f.index !== '.') this.openDiff({ path, staged: true });
        else if (kind === 'unstage' && (f.untracked || f.worktree !== '.')) this.openDiff({ path, staged: false });
        else this.reloadDiff();
      }
    } catch {}
  }

  // ---------- history and blame ----------

  async openHistory(path) {
    this.openOverlay('history', `<div class="gk-histview">${this.overlayHead(`History of ${esc(path)}`, '')}<div class="gk-loading muted">Loading…</div></div>`, { path });
    try {
      const data = await this.api('GET', `/history?path=${enc(path)}`);
      if (this.overlay?.kind !== 'history') return;
      this.overlay.data = data;
      this.overlay.pick = data.commits[0]?.sha ?? null;
      this.renderHistory();
    } catch (err) {
      toast(err.message, 'error');
      this.closeOverlay();
    }
  }

  async renderHistory() {
    const o = this.overlay;
    const list = o.data.commits
      .map((c) => `<div class="gk-hitem${c.sha === o.pick ? ' sel' : ''}" data-hist="${c.sha}">${avatar(c.author, c.email, 'sm')}<div><b>${esc(c.subject)}</b><span class="muted">${esc(c.author)} · ${esc(ago(c.date))} · ${short(c.sha)}${c.path !== o.path ? ` · as ${esc(c.path)}` : ''}</span></div><span class="gk-letter" data-letter="${esc(c.status)}">${esc(c.status)}</span></div>`)
      .join('');
    this.openOverlay(
      'history',
      `<div class="gk-histview">${this.overlayHead(`History of ${esc(o.path)}`, `${o.data.commits.length} commit${o.data.commits.length === 1 ? '' : 's'}`, `<button type="button" class="btn small" data-file-blame>Blame</button>`)}<div class="gk-hist-body"><div class="gk-hist-list">${list || '<div class="gk-side-note muted">No commits touch this file.</div>'}</div><div class="gk-hist-diff" data-hist-diff></div></div></div>`,
      o,
    );
    const c = o.data.commits.find((x) => x.sha === o.pick);
    if (!c) return;
    try {
      const q = new URLSearchParams({ sha: c.sha, path: c.path });
      if (c.from) q.set('from', c.from);
      const data = await this.api('GET', `/diff?${q}`);
      const box = this.$('[data-hist-diff]');
      if (box && this.overlay === o) box.innerHTML = `<div class="gk-hist-diff-head"><b>${esc(c.subject)}</b> <a href="#" data-goto="${c.sha}">${short(c.sha)}</a></div><div class="gk-diff-body unified">${unifiedHtml(parseDiff(data.diff))}</div>`;
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  async openBlame(path, rev = '') {
    this.openOverlay('blame', `<div class="gk-blameview">${this.overlayHead(`Blame of ${esc(path)}`, rev ? `at ${short(rev)}` : '')}<div class="gk-loading muted">Loading…</div></div>`, { path, rev });
    try {
      const data = await this.api('GET', `/blame?path=${enc(path)}${rev ? `&rev=${enc(rev)}` : ''}`);
      if (this.overlay?.kind !== 'blame') return;
      const dates = Object.values(data.commits).map((c) => c.date);
      const oldest = Math.min(...dates);
      const newest = Math.max(...dates);
      let prev = '';
      const rows = data.lines
        .map((l) => {
          const c = data.commits[l.sha] ?? {};
          const first = l.sha !== prev;
          prev = l.sha;
          const age = newest > oldest ? (c.date - oldest) / (newest - oldest) : 1;
          return `<div class="gk-bl${first ? ' first' : ''}" style="--age:${age.toFixed(2)}"><span class="gk-bl-who" ${first ? `data-goto="${l.sha}" title="${esc(c.summary)}\n${esc(fullDate(c.date))}"` : ''}>${first ? `<b>${short(l.sha)}</b> ${esc(c.author)} <span class="muted">${esc(ago(c.date))}</span>` : ''}</span><span class="gk-ln">${l.line}</span><span class="gk-tx">${esc(l.text) || ' '}</span></div>`;
        })
        .join('');
      this.openOverlay('blame', `<div class="gk-blameview">${this.overlayHead(`Blame of ${esc(path)}`, `${rev ? `at ${short(rev)} · ` : ''}${data.lines.length} lines`, '<button type="button" class="btn small" data-file-history>History</button>')}<div class="gk-blame-body">${rows}</div></div>`, { path, rev });
    } catch (err) {
      toast(err.message, 'error');
      this.closeOverlay();
    }
  }

  // ---------- conflicts ----------

  async openConflict(path) {
    try {
      const data = await this.api('GET', `/conflict?path=${enc(path)}`);
      const parts = data.working != null ? parseConflicts(data.working) : [];
      const blocks = parts.filter((p) => !p.text);
      const o = { kind: 'conflict', path, data, parts, choices: blocks.map(() => new Set()), manual: false };
      this.overlay = o;
      this.renderConflict();
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  renderConflict() {
    const o = this.overlay;
    const { data, parts } = o;
    const blocks = parts.filter((p) => !p.text);
    const head = this.overlayHead(`Resolve ${esc(o.path)}`, blocks.length ? `${blocks.length} conflict${blocks.length === 1 ? '' : 's'}` : 'no conflict markers in the file');
    if (!blocks.length) {
      this.openOverlay(
        'conflict',
        `<div class="gk-conflictview">${head}<div class="gk-conflict-simple">
          <p>This file has no conflict markers to merge line by line (it was deleted on one side, or it is binary). Choose which version to keep:</p>
          <div class="gk-conflict-choices">
            ${data.ours != null ? '<button type="button" class="btn" data-side-pick="ours">Keep ours (current branch)</button>' : ''}
            ${data.theirs != null ? '<button type="button" class="btn" data-side-pick="theirs">Keep theirs (incoming)</button>' : ''}
            <button type="button" class="btn danger" data-side-pick="delete">Delete the file</button>
          </div></div></div>`,
        o,
      );
      return;
    }
    let k = 0;
    const side = (which) =>
      parts
        .map((p) => {
          if (p.text) return p.text.map((l) => `<div class="gk-cl">${esc(l) || ' '}</div>`).join('');
          const i = k++;
          const on = o.choices[i].has(which);
          const lines = p[which].map((l) => `<div class="gk-cl ${which}">${esc(l) || ' '}</div>`).join('') || '<div class="gk-cl empty">(nothing)</div>';
          return `<div class="gk-cblock ${which}${on ? ' on' : ''}" data-cpick="${which}" data-ci="${i}"><label class="gk-cpick"><input type="checkbox" ${on ? 'checked' : ''} /> Conflict ${i + 1}: use ${which === 'ours' ? 'ours' : 'theirs'}</label>${lines}</div>`;
        })
        .join('');
    const ours = side('ours');
    k = 0;
    const theirs = side('theirs');
    const output = o.manual ? o.output : resolveConflicts(parts, o.choices);
    const labels = blocks[0];
    const done = o.choices.every((c) => c.size > 0) || o.manual;
    this.openOverlay(
      'conflict',
      `<div class="gk-conflictview">${head.replace('<span class="spacer"></span>', `<span class="spacer"></span><button type="button" class="btn small" data-all-side="ours">All ours</button><button type="button" class="btn small" data-all-side="theirs">All theirs</button>`)}
        <div class="gk-conflict-panes">
          <div class="gk-cpane"><h5>A · ours <span class="muted">${esc(labels.oursLabel || 'HEAD')}</span></h5><div class="gk-cscroll">${ours}</div></div>
          <div class="gk-cpane"><h5>B · theirs <span class="muted">${esc(labels.theirsLabel || 'incoming')}</span></h5><div class="gk-cscroll">${theirs}</div></div>
        </div>
        <div class="gk-coutput"><h5>Output <span class="muted">${o.manual ? 'edited by hand' : 'tick a side for each conflict, or edit the text'}</span><span class="spacer"></span><button type="button" class="btn small primary" data-save-resolve ${done ? '' : 'disabled'}>Save &amp; mark resolved</button></h5><textarea data-output spellcheck="false">${esc(output)}</textarea></div>
      </div>`,
      o,
    );
    const area = this.$('[data-output]');
    area.addEventListener('input', () => {
      o.manual = true;
      o.output = area.value;
      this.$('[data-save-resolve]').disabled = false;
    });
  }

  // ---------- pull requests ----------

  async openPull(number) {
    this.openOverlay('pr', `<div class="gk-prview">${this.overlayHead(`Pull request #${number}`, '')}<div class="gk-loading muted">Loading…</div></div>`, { number });
    try {
      const pr = await this.api('GET', `/pulls/${number}`);
      if (this.overlay?.kind !== 'pr') return;
      const sameRepo = pr.headRepo && pr.headRepo === pr.baseRepo;
      const checks = pr.checks.length
        ? pr.checks
            .map((c) => {
              const st = c.status !== 'completed' ? 'pending' : c.conclusion === 'success' ? 'ok' : c.conclusion === 'skipped' || c.conclusion === 'neutral' ? 'skip' : 'fail';
              return `<div class="gk-check ${st}"><span class="gk-check-dot"></span>${c.url ? `<a href="${esc(c.url)}" target="_blank" rel="noopener">${esc(c.name)}</a>` : esc(c.name)}<span class="muted">${esc(c.conclusion ?? c.status)}</span></div>`;
            })
            .join('')
        : '<div class="muted">No checks.</div>';
      const reviews = pr.reviews.length ? pr.reviews.map((r) => `<div class="gk-review ${esc(r.state.toLowerCase())}"><b>${esc(r.user)}</b> ${esc(r.state.toLowerCase().replace('_', ' '))}</div>`).join('') : '<div class="muted">No reviews yet.</div>';
      this.openOverlay(
        'pr',
        `<div class="gk-prview">${this.overlayHead(`#${pr.number} ${esc(pr.title)}`, `${esc(pr.user)} wants to merge <b>${esc(pr.head)}</b> into <b>${esc(pr.base)}</b>`, `<button type="button" class="btn small primary" data-pr-checkout="${pr.number}" data-pr-head="${esc(pr.head)}" data-pr-same="${sameRepo ? 1 : ''}">Check out</button><a class="btn small" href="${esc(pr.url)}" target="_blank" rel="noopener">${icon('github')} Open on GitHub</a>`)}
          <div class="gk-pr-body">
            <div class="gk-pr-meta"><span class="gk-pr-state ${esc(pr.state)}${pr.draft ? ' draft' : ''}">${pr.draft ? 'Draft' : esc(pr.state)}</span><span>${pr.commits} commit${pr.commits === 1 ? '' : 's'}</span><span>${pr.changedFiles} file${pr.changedFiles === 1 ? '' : 's'}</span><span class="add">+${pr.additions}</span><span class="del">−${pr.deletions}</span>${pr.mergeableState ? `<span class="muted">mergeable: ${esc(pr.mergeableState)}</span>` : ''}</div>
            <pre class="gk-pr-desc">${esc(pr.body || 'No description.')}</pre>
            <h5>Checks</h5><div class="gk-checks">${checks}</div>
            <h5>Reviews</h5><div class="gk-reviews">${reviews}</div>
          </div></div>`,
        { number },
      );
    } catch (err) {
      toast(err.message, 'error');
      this.closeOverlay();
    }
  }

  async newPullDialog(head = this.state.status.branch) {
    const s = this.state;
    const names = s.branches.map((b) => b.name);
    const base = ['main', 'master', 'develop'].find((n) => names.includes(n) && n !== head) ?? names.find((n) => n !== head) ?? '';
    const options = (sel) => names.map((n) => `<option ${n === sel ? 'selected' : ''}>${esc(n)}</option>`).join('');
    const pushed = s.branches.find((b) => b.name === head)?.upstream;
    const result = await openDialog({
      title: 'New pull request',
      width: 'wide',
      html: `
        <div class="grid-2"><label class="field"><span>Merge this branch</span><select name="head">${options(head)}</select></label><label class="field"><span>into</span><select name="base">${options(base)}</select></label></div>
        <label class="field"><span>Title</span><input name="title" required value="${esc(this.commits.find((c) => c.sha === s.headSha)?.subject ?? '')}" /></label>
        <label class="field"><span>Description</span><textarea name="body" rows="6"></textarea></label>
        <label class="check"><input type="checkbox" name="draft" /><span>Open as a draft</span></label>
        ${pushed ? '' : '<p class="muted">The branch is pushed first if it is not on GitHub yet.</p>'}`,
      buttons: [{ label: 'Create pull request', value: 'ok', kind: 'primary' }],
      submit: async (_v, d) => {
        const q = (n) => d.querySelector(`[name=${n}]`);
        const h = q('head').value;
        if (!s.branches.find((b) => b.name === h)?.upstream) await this.api('POST', '/push', { branch: h });
        return this.api('POST', '/pulls', { title: q('title').value, head: h, base: q('base').value, body: q('body').value, draft: q('draft').checked });
      },
    });
    if (result) {
      toast(`Pull request #${result.number} opened`, 'ok');
      this.pulls = null;
      this.renderSide();
      this.openPull(result.number);
    }
  }

  // ---------- dialogs ----------

  async branchDialog(start = '') {
    const name = await openDialog({
      title: start ? `New branch at ${short(start)}` : 'New branch',
      html: `<label class="field"><span>Name</span><input name="name" required spellcheck="false" placeholder="feature/my-change" /></label><label class="check"><input type="checkbox" name="checkout" checked /><span>Check it out</span></label>`,
      buttons: [{ label: 'Create branch', value: 'ok', kind: 'primary' }],
      setup: (d) => d.querySelector('[name=name]').focus(),
      submit: async (_v, d) => {
        const n = d.querySelector('[name=name]').value.trim();
        await this.api('POST', '/branch', { name: n, start: start || undefined, checkout: d.querySelector('[name=checkout]').checked });
        return n;
      },
    });
    if (name) {
      toast(`Branch ${name} created`, 'ok');
      await this.refresh({ log: true });
    }
  }

  async tagDialog(at = '') {
    const ok = await openDialog({
      title: `New tag at ${at ? short(at) : 'HEAD'}`,
      html: `<label class="field"><span>Name</span><input name="name" required spellcheck="false" placeholder="v1.0.0" /></label><label class="field"><span>Message (makes an annotated tag; empty: lightweight)</span><textarea name="message" rows="3"></textarea></label><label class="check"><input type="checkbox" name="push" /><span>Push it to ${esc(this.defaultRemote() ?? 'the remote')}</span></label>`,
      buttons: [{ label: 'Create tag', value: 'ok', kind: 'primary' }],
      setup: (d) => d.querySelector('[name=name]').focus(),
      submit: async (_v, d) => {
        const name = d.querySelector('[name=name]').value.trim();
        await this.api('POST', '/tag', { name, at: at || undefined, message: d.querySelector('[name=message]').value });
        if (d.querySelector('[name=push]').checked && this.defaultRemote()) await this.api('POST', '/push-tag', { name, remote: this.defaultRemote() });
        return true;
      },
    });
    if (ok) await this.refresh({ log: true });
  }

  async stashDialog() {
    const ok = await openDialog({
      title: 'Stash changes',
      html: `<label class="field"><span>Message (optional)</span><input name="message" spellcheck="true" /></label><label class="check"><input type="checkbox" name="untracked" checked /><span>Include new (untracked) files</span></label><label class="check"><input type="checkbox" name="keep" /><span>Keep the staged changes in place</span></label>`,
      buttons: [{ label: 'Stash', value: 'ok', kind: 'primary' }],
      setup: (d) => d.querySelector('[name=message]').focus(),
      submit: async (_v, d) => this.api('POST', '/stash-save', { message: d.querySelector('[name=message]').value, untracked: d.querySelector('[name=untracked]').checked, keepIndex: d.querySelector('[name=keep]').checked }),
    });
    if (ok) {
      toast('Changes stashed', 'ok');
      this.selected = null;
      await this.refresh({ log: true });
    }
  }

  async remoteDialog() {
    const ok = await openDialog({
      title: 'Add a remote',
      html: `<label class="field"><span>Name</span><input name="name" required value="${this.state.remotes.length ? '' : 'origin'}" spellcheck="false" /></label><label class="field"><span>URL</span><input name="url" required spellcheck="false" placeholder="https://github.com/me/repo.git or git@github.com:me/repo.git" /></label>`,
      buttons: [{ label: 'Add remote', value: 'ok', kind: 'primary' }],
      submit: async (_v, d) => {
        await this.api('POST', '/add-remote', { name: d.querySelector('[name=name]').value.trim(), url: d.querySelector('[name=url]').value.trim() });
        await this.api('POST', '/fetch', { remote: d.querySelector('[name=name]').value.trim() }).catch(() => null);
        return true;
      },
    });
    if (ok) {
      this.pulls = null;
      await this.refresh({ log: true });
    }
  }

  async renameDialog(name) {
    const to = await openDialog({
      title: `Rename ${name}`,
      html: `<label class="field"><span>New name</span><input name="to" required spellcheck="false" value="${esc(name)}" /></label>`,
      buttons: [{ label: 'Rename', value: 'ok', kind: 'primary' }],
      setup: (d) => d.querySelector('[name=to]').select(),
      submit: async (_v, d) => {
        const t = d.querySelector('[name=to]').value.trim();
        await this.api('POST', '/rename-branch', { name, to: t });
        return t;
      },
    });
    if (to) await this.refresh({ log: true });
  }

  async upstreamDialog(name) {
    const s = this.state;
    const current = s.branches.find((b) => b.name === name)?.upstream ?? '';
    const options = s.remoteBranches.map((r) => `<option ${r.name === current ? 'selected' : ''}>${esc(r.name)}</option>`).join('');
    const ok = await openDialog({
      title: `Upstream of ${name}`,
      html: `<label class="field"><span>Follows</span><select name="up"><option value="">(none)</option>${options}</select></label>`,
      buttons: [{ label: 'Save', value: 'ok', kind: 'primary' }],
      submit: async (_v, d) => this.api('POST', '/upstream', { name, upstream: d.querySelector('[name=up]').value || null }),
    });
    if (ok) await this.refresh({ log: true });
  }

  defaultRemote() {
    const r = this.state?.remotes ?? [];
    return r.find((x) => x.name === 'origin')?.name ?? r[0]?.name ?? null;
  }

  async resetTo(sha, mode) {
    const what = { soft: 'keeps every change, staged', mixed: 'keeps every change, unstaged', hard: 'THROWS AWAY all changes and the commits after it' }[mode];
    const branch = this.state.status.branch ?? 'HEAD';
    const ok = await confirmAction({ title: `Reset ${branch} to ${short(sha)} (${mode})?`, html: `<p>Moves <b>${esc(branch)}</b> to <code>${short(sha)}</code>; a ${mode} reset ${what}.</p>${mode === 'hard' ? '<p class="error">Uncommitted work is lost and cannot be recovered here.</p>' : ''}`, label: `Reset (${mode})`, kind: mode === 'hard' ? 'danger' : 'primary' });
    if (ok) this.act('reset', { sha, mode }).catch(() => {});
  }

  /** A row's own Delete: the bulk dialog for one branch (manage.js), with its merged warning and Force. */
  deleteBranch(name) {
    return this.manage.deleteOne('b', name);
  }

  async push({ force = false, branch = '' } = {}) {
    if (force) {
      const ok = await confirmAction({ title: 'Force push?', html: `<p>Overwrites <b>${esc(branch || this.state.status.branch || '')}</b> on the remote with your version (with lease: only if nobody pushed in the meantime). Commits that are only on the remote are lost.</p>`, label: 'Force push' });
      if (!ok) return;
    }
    this.act('push', { force, branch: branch || undefined }).catch(() => {});
  }

  async pull(mode = this.pullMode()) {
    this.act('pull', { mode }).catch(() => {});
  }

  // A branch dropped on another one.
  dropMenu(x, y, src, target) {
    if (!target || src.name === target) return;
    const s = this.state;
    const current = s.status.branch;
    const isCurrent = target === current;
    const items = [
      {
        label: `Merge ${src.name} into ${target}`,
        run: async () => {
          if (!isCurrent) await this.act('checkout', { name: target }, { quiet: true });
          this.act('merge', { name: src.name }).catch(() => {});
        },
      },
      {
        label: `Rebase ${target} onto ${src.name}`,
        run: async () => {
          if (!isCurrent) await this.act('checkout', { name: target }, { quiet: true });
          if (await confirmAction({ title: `Rebase ${target} onto ${src.name}?`, html: `<p>Replays the commits of <b>${esc(target)}</b> on top of <b>${esc(src.name)}</b>. Their SHAs change; if ${esc(target)} was pushed, it needs a force push afterwards.</p>`, label: 'Rebase', kind: 'primary' })) this.act('rebase', { onto: src.name }).catch(() => {});
        },
      },
    ];
    if (!isCurrent) items.push('-', { label: `(${target} is checked out first)`, disabled: true });
    contextMenu(x, y, items);
  }

  // ---------- interactive rebase ----------

  async interactiveRebase(sha) {
    let data;
    try {
      data = await this.api('GET', `/rebase-list?sha=${enc(sha)}`);
    } catch (err) {
      return toast(err.message, 'error');
    }
    const steps = data.commits.map((c) => ({ sha: c.sha, action: 'pick', message: c.subject, subject: c.subject }));
    const row = (st, i) => `
      <div class="gk-rb-row" draggable="true" data-i="${i}">
        <span class="gk-rb-grip" title="Drag to reorder">⋮⋮</span>
        <select data-rb-action>${['pick', 'reword', 'squash', 'fixup', 'drop'].map((a) => `<option ${a === st.action ? 'selected' : ''}>${a}</option>`).join('')}</select>
        <code>${short(st.sha)}</code>
        ${st.action === 'reword' ? `<input data-rb-msg value="${esc(st.message)}" />` : `<span class="gk-rb-subj${st.action === 'drop' ? ' dropped' : ''}">${esc(st.subject)}</span>`}
      </div>`;
    const ok = await openDialog({
      title: `Interactive rebase: ${steps.length} commit${steps.length === 1 ? '' : 's'}`,
      width: 'wide',
      html: `<p class="muted">Oldest at the top; they are replayed from top to bottom. Drag to reorder. <b>squash</b> joins a commit into the one above (both messages), <b>fixup</b> too but keeps only the message above, <b>reword</b> changes the message, <b>drop</b> leaves the commit out.</p>${data.merges ? '<p class="gk-warn">There are merge commits in this range: a rebase flattens them (their changes are kept as normal commits).</p>' : ''}<div class="gk-rb-list" data-rb-list></div><p class="muted">The commits get new SHAs. If they were pushed, the branch needs a force push afterwards. Uncommitted changes are stashed and put back automatically.</p>`,
      buttons: [{ label: 'Start rebase', value: 'ok', kind: 'primary' }],
      setup: (d) => {
        const list = d.querySelector('[data-rb-list]');
        const paint = () => (list.innerHTML = steps.map(row).join(''));
        paint();
        let dragFrom = null;
        list.addEventListener('change', (e) => {
          const i = Number(e.target.closest('[data-i]')?.dataset.i);
          if (e.target.matches('[data-rb-action]')) {
            steps[i].action = e.target.value;
            if (i === 0 && (steps[0].action === 'squash' || steps[0].action === 'fixup')) {
              toast('The first commit has nothing above it to join into.', 'error');
              steps[0].action = 'pick';
            }
            paint();
          }
        });
        list.addEventListener('input', (e) => {
          if (e.target.matches('[data-rb-msg]')) steps[Number(e.target.closest('[data-i]').dataset.i)].message = e.target.value;
        });
        list.addEventListener('dragstart', (e) => {
          dragFrom = Number(e.target.closest('[data-i]')?.dataset.i);
          e.dataTransfer.effectAllowed = 'move';
        });
        list.addEventListener('dragover', (e) => {
          if (dragFrom == null) return;
          e.preventDefault();
        });
        list.addEventListener('drop', (e) => {
          e.preventDefault();
          const to = Number(e.target.closest('[data-i]')?.dataset.i);
          if (dragFrom == null || Number.isNaN(to) || to === dragFrom) return;
          const [moved] = steps.splice(dragFrom, 1);
          steps.splice(to, 0, moved);
          if (steps[0].action === 'squash' || steps[0].action === 'fixup') steps[0].action = 'pick';
          dragFrom = null;
          paint();
        });
      },
      submit: async () => {
        if (steps.every((st) => st.action === 'drop')) throw new Error('Keep at least one commit.');
        return this.api('POST', '/rebase-interactive', { base: data.base, steps: steps.map((st) => ({ sha: st.sha, action: st.action, message: st.action === 'reword' ? st.message : undefined })) });
      },
    });
    if (ok) {
      if (ok.conflicts) toast('The rebase stopped for conflicts: resolve them, then Continue.', 'error');
      else toast('Rebase done', 'ok');
      this.selected = null;
      await this.refresh({ log: true });
    }
  }

  // ---------- context menus ----------

  commitMenu(x, y, sha) {
    const s = this.state;
    const c = this.commits.find((k) => k.sha === sha);
    const branch = s.status.branch;
    const onBranch = Boolean(branch);
    const isHead = sha === s.headSha;
    const merge = (c?.parents.length ?? 0) > 1;
    contextMenu(x, y, [
      { label: 'Check out this commit (detached)', run: () => this.act('checkout', { name: sha, detach: true }).catch(() => {}) },
      { label: 'Create branch here…', run: () => this.branchDialog(sha) },
      { label: 'Create tag here…', run: () => this.tagDialog(sha) },
      '-',
      { label: `Cherry-pick onto ${branch ?? 'HEAD'}`, disabled: isHead, run: () => this.act('cherry-pick', { sha }).catch(() => {}) },
      { label: `Revert this commit${merge ? ' (against its first parent)' : ''}`, run: () => this.act('revert', { sha }).catch(() => {}) },
      '-',
      { label: `Reset ${branch ?? 'HEAD'} to here: soft`, disabled: isHead, run: () => this.resetTo(sha, 'soft') },
      { label: `Reset ${branch ?? 'HEAD'} to here: mixed`, disabled: isHead, run: () => this.resetTo(sha, 'mixed') },
      { label: `Reset ${branch ?? 'HEAD'} to here: hard`, danger: true, run: () => this.resetTo(sha, 'hard') },
      '-',
      { label: 'Interactive rebase from here…', disabled: !onBranch, run: () => this.interactiveRebase(sha) },
      '-',
      { label: 'Copy SHA', run: () => copyText(sha).then(() => toast('SHA copied', 'ok')) },
      { label: 'Copy message', disabled: !c, run: () => copyText(c.subject).then(() => toast('Message copied', 'ok')) },
    ]);
  }

  branchMenu(x, y, name) {
    const s = this.state;
    const b = s.branches.find((k) => k.name === name);
    const current = s.status.branch;
    const isCurrent = name === current;
    const gh = s.remotes.some((r) => r.github) && githubState.status?.connected;
    contextMenu(x, y, [
      { label: `Check out ${name}`, disabled: isCurrent, run: () => this.act('checkout', { name }).catch(() => {}) },
      { label: `Merge ${name} into ${current ?? 'HEAD'}`, disabled: isCurrent || !current, run: () => this.act('merge', { name }).catch(() => {}) },
      { label: `Rebase ${current ?? 'HEAD'} onto ${name}`, disabled: isCurrent || !current, run: () => this.dropMenu(x, y, { name }, current) },
      '-',
      { label: b?.upstream ? `Push to ${b.upstream}` : `Push (publish on ${this.defaultRemote() ?? 'a remote'})`, disabled: !this.defaultRemote(), run: () => this.push({ branch: name }) },
      { label: 'Force push…', disabled: !b?.upstream, danger: true, run: () => this.push({ branch: name, force: true }) },
      { label: 'Pull', disabled: !isCurrent || !b?.upstream, run: () => this.pull() },
      { label: 'Set upstream…', disabled: !s.remoteBranches.length, run: () => this.upstreamDialog(name) },
      gh ? { label: 'Open a pull request…', run: () => this.newPullDialog(name) } : null,
      '-',
      { label: 'New branch from here…', run: () => this.branchDialog(b?.sha ?? name) },
      { label: 'Rename…', run: () => this.renameDialog(name) },
      { label: `Delete ${name}`, danger: true, disabled: isCurrent, run: () => this.deleteBranch(name) },
      '-',
      { label: 'Copy branch name', run: () => copyText(name).then(() => toast('Copied', 'ok')) },
    ]);
  }

  remoteBranchMenu(x, y, name) {
    const current = this.state.status.branch;
    contextMenu(x, y, [
      { label: `Check out (local branch that follows ${name})`, run: () => this.act('checkout', { name, remote: name }).catch(() => {}) },
      { label: `Merge ${name} into ${current ?? 'HEAD'}`, disabled: !current, run: () => this.act('merge', { name }).catch(() => {}) },
      { label: `Rebase ${current ?? 'HEAD'} onto ${name}`, disabled: !current, run: () => this.dropMenu(x, y, { name }, current) },
      '-',
      {
        label: `Delete ${name} on the remote`,
        danger: true,
        run: () => this.manage.deleteOne('r', name),
      },
      { label: 'Copy name', run: () => copyText(name).then(() => toast('Copied', 'ok')) },
    ]);
  }

  tagMenu(x, y, name) {
    const remote = this.defaultRemote();
    contextMenu(x, y, [
      { label: `Check out ${name} (detached)`, run: () => this.act('checkout', { name, detach: true }).catch(() => {}) },
      { label: `Push ${name} to ${remote ?? 'remote'}`, disabled: !remote, run: () => this.act('push-tag', { name, remote }).catch(() => {}) },
      '-',
      {
        label: `Delete ${name}`,
        danger: true,
        run: () => this.manage.deleteOne('t', name, { local: true, remote: false }),
      },
      {
        label: `Delete ${name} on ${remote ?? 'remote'}`,
        danger: true,
        disabled: !remote,
        run: () => this.manage.deleteOne('t', name, { local: false, remote: true }),
      },
      { label: 'Copy tag name', run: () => copyText(name).then(() => toast('Copied', 'ok')) },
    ]);
  }

  stashMenu(x, y, ref) {
    contextMenu(x, y, [
      { label: 'Apply', run: () => this.stashAct('apply', ref) },
      { label: 'Pop (apply and delete)', run: () => this.stashAct('pop', ref) },
      '-',
      { label: 'Delete', danger: true, run: () => this.stashAct('drop', ref) },
    ]);
  }

  async stashAct(action, ref) {
    if (action === 'drop') {
      // the bulk dialog for one (manage.js): stashes go by their SHA
      const sha = this.state?.stashes.find((x) => x.ref === ref)?.sha;
      return sha && this.manage.deleteOne('s', sha);
    }
    if (action !== 'apply') this.selected = null;
    this.act('stash', { action, ref }).catch(() => {});
  }

  fileMenu(x, y, row) {
    const path = row.dataset.file;
    const sha = row.dataset.sha;
    const wip = !sha;
    const staged = Boolean(row.dataset.staged);
    const conflict = Boolean(row.dataset.conflict);
    contextMenu(x, y, [
      { label: 'Show the diff', run: () => this.openDiff({ path, from: row.dataset.from, sha, staged, conflict }) },
      { label: 'File history', run: () => this.openHistory(path) },
      { label: sha ? `Blame at ${short(sha)}` : 'Blame', run: () => this.openBlame(path, sha) },
      ...(wip && conflict
        ? ['-', { label: 'Resolve…', run: () => this.openConflict(path) }, { label: 'Take ours (current branch)', run: () => this.act('resolve', { path, side: 'ours' }).catch(() => {}) }, { label: 'Take theirs (incoming)', run: () => this.act('resolve', { path, side: 'theirs' }).catch(() => {}) }]
        : wip
          ? ['-', staged ? { label: 'Unstage', run: () => this.fileAction('unstage', path) } : { label: 'Stage', run: () => this.fileAction('stage', path) }, staged ? null : { label: 'Discard changes', danger: true, run: () => this.fileAction('discard', path) }]
          : []),
      '-',
      { label: 'Copy path', run: () => copyText(path).then(() => toast('Copied', 'ok')) },
    ]);
  }

  // ---------- events ----------

  async onClick(e) {
    const t = e.target;
    const q = (sel) => t.closest(sel);
    if (q('[data-mt]')) return this.setMobileTab(q('[data-mt]').dataset.mt);
    if (q('[data-scrim]')) {
      this.sideOpen = false;
      this.el.classList.add('side-closed');
      return;
    }
    const tb = q('[data-tb]')?.dataset.tb;
    if (tb) {
      const r = q('[data-tb]').getBoundingClientRect();
      if (tb === 'side') {
        if (this.el.classList.contains('gk-w-xs')) return this.setMobileTab(this.mobileTab === 'side' ? 'graph' : 'side');
        this.sideOpen = this.el.classList.contains('side-closed');
        this.el.classList.toggle('side-closed', !this.sideOpen);
        if (!this.el.classList.contains('gk-w-s')) remember('neximus.gitSide', this.sideOpen);
        return;
      }
      if (tb === 'refresh') {
        this.pulls = null;
        return this.refresh({ log: true });
      }
      if (tb === 'fetch') return this.act('fetch', {}).catch(() => {});
      if (tb === 'pull') return this.pull();
      if (tb === 'push') return this.push();
      if (tb === 'branch') return this.branchDialog();
      if (tb === 'stash') return this.stashDialog();
      if (tb === 'pop') return this.state?.stashes[0] && this.stashAct('pop', this.state.stashes[0].ref);
      if (tb === 'pull-menu') {
        const set = (mode) => () => {
          remember(`neximus.gitPull.${this.repoId}`, mode);
          this.renderBar();
          this.pull(mode);
        };
        const m = this.pullMode();
        return contextMenu(r.left, r.bottom + 4, [
          { label: 'Fetch all remotes', run: () => this.act('fetch', {}).catch(() => {}) },
          '-',
          { label: `${m === 'ff' ? '✓ ' : ''}Pull (fast-forward only)`, run: set('ff') },
          { label: `${m === 'merge' ? '✓ ' : ''}Pull (merge)`, run: set('merge') },
          { label: `${m === 'rebase' ? '✓ ' : ''}Pull (rebase)`, run: set('rebase') },
        ]);
      }
      if (tb === 'push-menu') {
        return contextMenu(r.left, r.bottom + 4, [
          { label: 'Push', run: () => this.push() },
          { label: 'Force push (with lease)…', danger: true, run: () => this.push({ force: true }) },
          '-',
          { label: 'Push all tags', disabled: !this.defaultRemote(), run: () => Promise.all(this.state.tags.map((tg) => this.api('POST', '/push-tag', { name: tg.name, remote: this.defaultRemote() }))).then(() => toast('Tags pushed', 'ok'), (err) => toast(err.message, 'error')) },
          githubState.status?.connected && this.state.remotes.some((x) => x.github) ? { label: 'Push and open a pull request…', run: () => this.newPullDialog() } : null,
        ]);
      }
    }
    const op = q('[data-op]')?.dataset.op;
    if (op) {
      if (op === 'abort' && !(await confirmAction({ title: `Abort the ${this.state.operation}?`, html: '<p>Everything goes back to how it was before it started. Conflict resolutions made so far are lost.</p>', label: 'Abort' }))) return;
      return this.act('operation', { op: this.state.operation, action: op }).catch(() => {});
    }
    if (q('[data-toggle-sec]') && !q('button')) {
      const key = q('[data-toggle-sec]').dataset.toggleSec;
      if (this.collapsed.has(key)) this.collapsed.delete(key);
      else this.collapsed.add(key);
      remember('neximus.gitCollapsed', [...this.collapsed]);
      q('.gk-sec').classList.toggle('closed');
      return;
    }
    if (q('[data-manage]')) return this.manage.open(q('[data-manage]').dataset.manage);
    if (q('[data-new-branch]')) return this.branchDialog();
    if (q('[data-new-tag]')) return this.tagDialog();
    if (q('[data-add-remote]')) return this.remoteDialog();
    if (q('[data-new-pr]')) return this.newPullDialog();
    if (q('[data-reload-prs]')) {
      this.pulls = null;
      return this.renderSide();
    }
    if (q('[data-gh-connect]')) return githubDialog();
    if (q('[data-parallel-agent]')) return this.parallelAgentDialog();
    if (q('[data-finish-parallel]')) return this.finishParallel();
    if (q('[data-more]')) return this.loadMore();
    if (q('[data-close-overlay]')) return this.closeOverlay();
    if (q('[data-copy]')) return copyText(q('[data-copy]').dataset.copy).then(() => toast('SHA copied', 'ok'));
    if (q('[data-goto]')) {
      e.preventDefault();
      const sha = q('[data-goto]').dataset.goto;
      this.closeOverlay();
      if (!this.scrollTo(sha)) toast('That commit is further down: load more commits to see it in the graph.', '');
      return this.select(sha);
    }
    if (q('[data-commit-menu]')) {
      const r = q('[data-commit-menu]').getBoundingClientRect();
      return this.commitMenu(r.left, r.bottom + 4, this.selected);
    }
    if (q('[data-stash-act]')) {
      const st = this.state.stashes.find((x) => x.sha === this.selected);
      if (st) this.stashAct(q('[data-stash-act]').dataset.stashAct, st.ref);
      return;
    }
    // working tree
    if (q('[data-stage]')) return this.fileAction('stage', q('[data-stage]').dataset.stage);
    if (q('[data-unstage]')) return this.fileAction('unstage', q('[data-unstage]').dataset.unstage);
    if (q('[data-discard]')) return this.fileAction('discard', q('[data-discard]').dataset.discard);
    if (q('[data-resolve]')) return this.openConflict(q('[data-resolve]').dataset.resolve);
    if (q('[data-stage-all]')) return this.act('stage-all', {}, { quiet: true }).catch(() => {});
    if (q('[data-unstage-all]')) return this.act('unstage-all', {}, { quiet: true }).catch(() => {});
    if (q('[data-discard-all]')) {
      if (await confirmAction({ title: 'Discard all changes?', html: '<p>Every change in the working tree is thrown away, and new (untracked) files are deleted. This cannot be undone.</p>', label: 'Discard all' })) this.act('discard-all', {}, { quiet: true }).catch(() => {});
      return;
    }
    if (q('[data-amend]')) {
      this.amend = q('[data-amend]').checked;
      if (this.amend && !this.message.summary) {
        const { message } = await this.api('GET', '/head-message').catch(() => ({ message: '' }));
        const [sum, ...rest] = message.split('\n');
        this.message = { summary: sum ?? '', body: rest.join('\n').trim() };
      }
      return this.renderDetail();
    }
    if (q('[data-commit]')) return this.commitNow();
    // diff overlay
    if (q('[data-diff-mode]')) {
      this.diffMode = q('[data-diff-mode]').dataset.diffMode;
      remember('neximus.gitDiffMode', this.diffMode);
      return this.renderDiff();
    }
    if (q('[data-diff-full]')) {
      this.overlay.full = !this.overlay.full;
      return this.reloadDiff();
    }
    if (q('[data-file-history]')) return this.openHistory(this.overlay.path);
    if (q('[data-file-blame]')) return this.openBlame(this.overlay.path, this.overlay.sha || this.overlay.rev || '');
    if (q('[data-file-act]')) return this.fileAction(q('[data-file-act]').dataset.fileAct, this.overlay.path);
    if (q('[data-hunk]')) {
      const b = q('[data-hunk]');
      return this.applyPart(b.dataset.hunk, hunkSelection(this.overlay.parsed, Number(b.dataset.h)));
    }
    if (q('[data-lines]')) {
      const what = q('[data-lines]').dataset.lines;
      if (what === 'clear') {
        this.overlay.selected = new Map();
        return this.renderDiff();
      }
      return this.applyPart(what, this.overlay.selected);
    }
    if (q('.gk-dl.pick')) {
      const line = q('.gk-dl.pick');
      const h = Number(line.dataset.h);
      const l = Number(line.dataset.l);
      const sel = this.overlay.selected;
      if (!sel.has(h)) sel.set(h, new Set());
      const set = sel.get(h);
      if (e.shiftKey && this.overlay.lastPick?.h === h) {
        const [a, b] = [Math.min(this.overlay.lastPick.l, l), Math.max(this.overlay.lastPick.l, l)];
        this.overlay.parsed.hunks[h].lines.forEach((x, i) => {
          if (i >= a && i <= b && (x.t === '+' || x.t === '-')) set.add(i);
        });
      } else if (set.has(l)) set.delete(l);
      else set.add(l);
      this.overlay.lastPick = { h, l };
      for (const el of this.el.querySelectorAll(`.gk-hunk[data-h="${h}"] .gk-dl[data-l]`)) el.classList.toggle('sel', set.has(Number(el.dataset.l)));
      return this.renderSelbar();
    }
    // history overlay
    if (q('[data-hist]')) {
      this.overlay.pick = q('[data-hist]').dataset.hist;
      return this.renderHistory();
    }
    // conflict editor
    if (q('[data-cpick]') && this.overlay?.kind === 'conflict') {
      const b = q('[data-cpick]');
      const set = this.overlay.choices[Number(b.dataset.ci)];
      if (set.has(b.dataset.cpick)) set.delete(b.dataset.cpick);
      else set.add(b.dataset.cpick);
      e.preventDefault();
      this.overlay.manual = false;
      return this.renderConflict();
    }
    if (q('[data-all-side]')) {
      const which = q('[data-all-side]').dataset.allSide;
      this.overlay.choices = this.overlay.choices.map(() => new Set([which]));
      this.overlay.manual = false;
      return this.renderConflict();
    }
    if (q('[data-save-resolve]')) {
      const content = this.$('[data-output]').value;
      if (/^(<<<<<<<|>>>>>>>)( |$)/m.test(content) && !(await confirmAction({ title: 'Conflict markers left', html: '<p>The output still has conflict markers. Save it like this?</p>', label: 'Save anyway', kind: 'primary' }))) return;
      const path = this.overlay.path;
      await this.act('resolve', { path, content }, { done: `${path} resolved` }).catch(() => {});
      return this.closeOverlay();
    }
    if (q('[data-side-pick]')) {
      const side = q('[data-side-pick]').dataset.sidePick;
      if (side === 'delete' && !(await confirmAction({ title: 'Delete the file?', html: `<p>${esc(this.overlay.path)} is removed as the resolution.</p>`, label: 'Delete' }))) return;
      await this.act('resolve', { path: this.overlay.path, side }, { done: 'Resolved' }).catch(() => {});
      return this.closeOverlay();
    }
    // pull requests
    if (q('[data-pr-checkout]')) {
      const b = q('[data-pr-checkout]');
      const remote = this.pulls?.remote ?? this.defaultRemote();
      return this.act('checkout-pr', { remote, number: Number(b.dataset.prCheckout), head: b.dataset.prHead, sameRepo: Boolean(b.dataset.prSame) }).catch(() => {});
    }
    // lists
    const file = q('.gk-file');
    if (file && !q('button')) return this.openDiff({ path: file.dataset.file, from: file.dataset.from, sha: file.dataset.sha, staged: Boolean(file.dataset.staged), conflict: Boolean(file.dataset.conflict) });
    const item = q('.gk-item');
    if (item) {
      if (item.dataset.kind === 'pr') return this.openPull(Number(item.dataset.name));
      const sha = item.dataset.sha;
      if (sha) {
        if (!this.scrollTo(sha)) toast('That commit is not in the loaded part of the graph: load more commits.', '');
        this.select(sha);
        if (this.el.classList.contains('gk-w-s') && !this.el.classList.contains('gk-w-xs')) {
          this.sideOpen = false;
          this.el.classList.add('side-closed');
        }
      }
      return;
    }
    const row = q('.gk-row[data-sha]');
    if (row && !q('.gk-pill')) return this.select(row.dataset.sha);
    if (row && q('.gk-pill')) return this.select(row.dataset.sha);
  }

  onDblClick(e) {
    const pill = e.target.closest('.gk-pill.local, .gk-pill.remote, .gk-item[data-kind=local], .gk-item[data-kind=remote]');
    if (!pill) return;
    const name = pill.dataset.name;
    const kind = pill.dataset.kind ?? pill.dataset.refKind;
    if (kind === 'local' && name !== this.state.status.branch) this.act('checkout', { name }).catch(() => {});
    if (kind === 'remote') this.act('checkout', { name, remote: name }).catch(() => {});
  }

  onContext(e) {
    const t = e.target;
    if (t.closest('input, textarea, .gk-diff-body, .gk-blame-body, .gk-cscroll')) return;
    const pill = t.closest('.gk-pill[data-ref-kind], .gk-item[data-kind]');
    const row = t.closest('.gk-row[data-sha]');
    const file = t.closest('.gk-file');
    const x = e.clientX;
    const y = e.clientY;
    if (pill) {
      e.preventDefault();
      const kind = pill.dataset.refKind ?? pill.dataset.kind;
      const name = pill.dataset.name;
      if (kind === 'local') return this.branchMenu(x, y, name);
      if (kind === 'remote') return this.remoteBranchMenu(x, y, name);
      if (kind === 'tag') return this.tagMenu(x, y, name);
      if (kind === 'stash') return this.stashMenu(x, y, name);
      if (kind === 'remote-name')
        return contextMenu(x, y, [
          { label: `Fetch ${name}`, run: () => this.act('fetch', { remote: name }).catch(() => {}) },
          {
            label: `Remove remote ${name}`,
            danger: true,
            run: async () => {
              if (await confirmAction({ title: `Remove remote ${name}?`, html: '<p>Only the link here is removed (and its remote-tracking branches). Nothing changes on the server.</p>', label: 'Remove' })) this.act('remove-remote', { name }).catch(() => {});
            },
          },
        ]);
      return;
    }
    if (file) {
      e.preventDefault();
      return this.fileMenu(x, y, file);
    }
    if (row && row.dataset.sha !== 'WIP') {
      e.preventDefault();
      const st = this.state.stashes.find((s) => s.sha === row.dataset.sha);
      if (st) return this.stashMenu(x, y, st.ref);
      return this.commitMenu(x, y, row.dataset.sha);
    }
    closeMenu();
  }
}
