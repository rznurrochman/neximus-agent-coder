// The Git menu: the repositories on the left (every agent's folder, plus folders added or cloned here), the open
// ones as tabs on top, and the GitHub account. Each tab is a GitView (view.js).
import { confirmAction, openDialog } from '../sql-api.js';
import { api } from '../api.js';
import { escapeHtml as esc, toast } from '../ui.js';
import { GitView, githubDialog, githubState, setGithubStatus } from './view.js';

const TABS_KEY = 'neximus.gitTabs';
const ACTIVE_KEY = 'neximus.gitActive';

const recall = (key, fallback) => {
  try {
    const v = localStorage.getItem(key);
    return v == null ? fallback : JSON.parse(v);
  } catch {
    return fallback;
  }
};
const remember = (key, value) => {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {}
};

const ICON_GH = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3a9 9 0 0 0-2.8 17.5c.4.1.6-.2.6-.4v-1.6c-2.5.5-3-1.1-3-1.1-.4-1-1-1.3-1-1.3-.8-.6.1-.6.1-.6.9.1 1.4 1 1.4 1 .8 1.4 2.1 1 2.6.8.1-.6.3-1 .6-1.2-2-.2-4.1-1-4.1-4.4 0-1 .4-1.8.9-2.4-.1-.2-.4-1.1.1-2.4 0 0 .8-.2 2.5.9a8.6 8.6 0 0 1 4.5 0c1.7-1.1 2.5-.9 2.5-.9.5 1.3.2 2.2.1 2.4.6.6.9 1.4.9 2.4 0 3.4-2.1 4.2-4.1 4.4.3.3.6.8.6 1.6v2.4c0 .2.2.5.6.4A9 9 0 0 0 12 3Z"/></svg>';
const ICON_REPO = '<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="6" cy="5" r="2"/><circle cx="6" cy="19" r="2"/><circle cx="18" cy="7" r="2"/><path d="M6 7v10M18 9c0 5-12 3-12 8"/></svg>';
const ICON_AGENT = '<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="5" y="8" width="14" height="11" rx="3"/><path d="M12 8V5M9.5 13h.01M14.5 13h.01"/></svg>';

class GitMenu {
  constructor() {
    this.root = null;
    this.repos = { agents: [], custom: [], github: { connected: false }, git: true };
    this.tabs = recall(TABS_KEY, []); // repo ids
    this.active = recall(ACTIVE_KEY, null);
    this.views = new Map(); // repo id -> GitView
    this.visible = false;
    this.filter = '';
  }

  init(root, { types = () => ({}) } = {}) {
    this.root = root;
    this.types = types;
    githubState.listeners.add(() => this.renderGithub());
  }

  build() {
    if (this.built) return;
    this.built = true;
    this.root.innerHTML = `
      <aside class="sidebar gkm-side" data-gkm-side>
        <div class="sidebar-head">
          <h2>Repositories <span class="muted" data-gkm-count></span><span class="spacer"></span><button type="button" class="btn tiny primary" data-gkm-add title="Open a folder, or clone a repository">+ Repository</button></h2>
          <div class="search"><input type="search" data-gkm-filter placeholder="Filter repositories…" spellcheck="false" autocomplete="off" /></div>
        </div>
        <div class="gkm-list" data-gkm-list></div>
        <div class="gkm-github" data-gkm-github></div>
      </aside>
      <section class="gkm-main">
        <nav class="gkm-tabs" data-gkm-tabs></nav>
        <div class="gkm-views" data-gkm-views></div>
        <div class="gkm-welcome" data-gkm-welcome hidden></div>
      </section>`;
    this.root.addEventListener('click', (e) => this.onClick(e));
    this.root.querySelector('[data-gkm-filter]').addEventListener('input', (e) => {
      this.filter = e.target.value.trim().toLowerCase();
      this.renderList();
    });
  }

  async show() {
    this.visible = true;
    this.build();
    await this.load();
    this.renderTabs();
    this.activate(this.active && this.tabs.includes(this.active) ? this.active : this.tabs[0] ?? null);
  }

  hide() {
    this.visible = false;
    for (const v of this.views.values()) v.hide();
  }

  async load() {
    try {
      this.repos = await api('GET', '/api/git/repos');
      setGithubStatus(this.repos.github);
      const ids = new Set(this.all().map((r) => r.id));
      this.tabs = this.tabs.filter((id) => ids.has(id));
      remember(TABS_KEY, this.tabs);
    } catch (err) {
      toast(err.message, 'error');
    }
    this.renderList();
    this.renderGithub();
  }

  // the agents changed (added, renamed, removed)
  agentsChanged() {
    if (this.visible) this.load().then(() => this.renderTabs());
  }

  all() {
    return [...this.repos.agents, ...this.repos.custom];
  }

  repo(id) {
    return this.all().find((r) => r.id === id) ?? null;
  }

  renderList() {
    if (!this.built) return;
    const f = this.filter;
    const match = (r) => !f || r.name.toLowerCase().includes(f) || r.folder.toLowerCase().includes(f);
    const item = (r, agent) => `
      <div class="gkm-repo${r.id === this.active ? ' active' : ''}${this.tabs.includes(r.id) ? ' open' : ''}" data-repo="${esc(r.id)}" title="${esc(r.folder)}">
        <span class="gkm-ico" style="${agent ? `--c:${this.types()[r.type]?.color ?? '#94a3b8'}` : ''}">${agent ? ICON_AGENT : ICON_REPO}</span>
        <span class="gkm-name"><b>${esc(r.name)}</b><small>${esc(r.folder)}</small></span>
        ${agent ? '' : `<button type="button" class="gkm-x" data-remove-repo="${esc(r.id)}" title="Remove from this list (the folder stays)">×</button>`}
      </div>`;
    const agents = this.repos.agents.filter(match).map((r) => item(r, true)).join('');
    const custom = this.repos.custom.filter(match).map((r) => item(r, false)).join('');
    this.root.querySelector('[data-gkm-count]').textContent = String(this.all().length);
    this.root.querySelector('[data-gkm-list]').innerHTML = `
      ${this.repos.git ? '' : '<div class="gkm-note error">git was not found on this machine. Install it and restart Neximus.</div>'}
      <h5 class="gkm-group">Agents</h5>${agents || '<div class="gkm-note muted">No agents yet.</div>'}
      <h5 class="gkm-group">Repositories</h5>${custom || '<div class="gkm-note muted">Open a folder or clone a repository with <b>+ Repository</b>.</div>'}`;
  }

  renderGithub() {
    if (!this.built) return;
    const s = githubState.status ?? this.repos.github;
    this.root.querySelector('[data-gkm-github]').innerHTML = s?.connected
      ? `<button type="button" class="gkm-gh on" data-gh title="GitHub connected: click to disconnect">${s.avatar ? `<img src="${esc(s.avatar)}" alt="" />` : ICON_GH}<span><b>${esc(s.login)}</b><small>GitHub connected</small></span></button>`
      : `<button type="button" class="gkm-gh" data-gh>${ICON_GH}<span><b>Connect GitHub</b><small>Pull requests, HTTPS push / pull</small></span></button>`;
  }

  renderTabs() {
    if (!this.built) return;
    const nav = this.root.querySelector('[data-gkm-tabs]');
    nav.innerHTML = this.tabs
      .map((id) => {
        const r = this.repo(id);
        return r ? `<button type="button" class="gkm-tab${id === this.active ? ' active' : ''}" data-tab="${esc(id)}" title="${esc(r.folder)}"><span>${esc(r.name)}</span><i data-close-tab="${esc(id)}" title="Close">×</i></button>` : '';
      })
      .join('');
    nav.hidden = !this.tabs.length;
  }

  open(id) {
    if (!this.repo(id)) return;
    if (!this.tabs.includes(id)) {
      this.tabs.push(id);
      remember(TABS_KEY, this.tabs);
    }
    this.activate(id);
  }

  activate(id) {
    this.active = id;
    remember(ACTIVE_KEY, id);
    const views = this.root.querySelector('[data-gkm-views]');
    for (const [key, v] of this.views) {
      if (key !== id) {
        v.hide();
        v.root.hidden = true;
      }
    }
    const welcome = this.root.querySelector('[data-gkm-welcome]');
    if (!id || !this.repo(id)) {
      welcome.hidden = false;
      welcome.innerHTML = `<div class="gk-empty-card">${ICON_REPO}<h3>Git</h3><p class="muted">Pick a repository in the list: the folder of an agent, or one you add with <b>+ Repository</b> (open a folder or clone from a URL).</p><button type="button" class="btn primary" data-gkm-add>+ Repository</button></div>`;
      this.renderTabs();
      this.renderList();
      return;
    }
    welcome.hidden = true;
    let view = this.views.get(id);
    if (!view) {
      const box = document.createElement('div');
      box.className = 'gkm-view';
      views.append(box);
      view = new GitView(box, { repoId: id, name: this.repo(id).name });
      this.views.set(id, view);
    } else view.setRepoName(this.repo(id).name);
    view.root.hidden = false;
    if (this.visible) view.show();
    this.renderTabs();
    this.renderList();
  }

  close(id) {
    this.tabs = this.tabs.filter((t) => t !== id);
    remember(TABS_KEY, this.tabs);
    const v = this.views.get(id);
    if (v) {
      v.destroy();
      v.root.remove();
      this.views.delete(id);
    }
    if (this.active === id) this.activate(this.tabs[this.tabs.length - 1] ?? null);
    else this.renderTabs();
  }

  async addDialog() {
    const result = await openDialog({
      title: 'Add a repository',
      width: 'wide',
      html: `
        <div class="gkm-addtabs"><label><input type="radio" name="how" value="open" checked /> Open a folder on this machine</label><label><input type="radio" name="how" value="clone" /> Clone from a URL</label></div>
        <div data-how="open">
          <label class="field"><span>Folder</span><div class="gkm-row"><input name="folder" spellcheck="false" placeholder="/home/me/projects/app" /><button type="button" class="btn" data-pick="folder">Browse…</button></div></label>
          <p class="muted">A folder that is not a repository yet can be initialized after it is added.</p>
        </div>
        <div data-how="clone" hidden>
          <label class="field"><span>Repository URL</span><input name="url" spellcheck="false" placeholder="https://github.com/me/app.git or git@github.com:me/app.git" /></label>
          <label class="field"><span>Clone into this folder</span><div class="gkm-row"><input name="parent" spellcheck="false" placeholder="/home/me/projects" /><button type="button" class="btn" data-pick="parent">Browse…</button></div></label>
          <label class="field"><span>New folder name (optional)</span><input name="name" spellcheck="false" placeholder="from the URL" /></label>
          <p class="muted">Private GitHub repositories clone over HTTPS with the connected GitHub token, or over SSH with your keys.</p>
        </div>`,
      buttons: [{ label: 'Add', value: 'ok', kind: 'primary' }],
      setup: (d) => {
        const sync = () => {
          const how = d.querySelector('[name=how]:checked').value;
          for (const box of d.querySelectorAll('[data-how]')) box.hidden = box.dataset.how !== how;
          d.querySelector('.dialog-actions [data-value=ok]').textContent = how === 'clone' ? 'Clone' : 'Add';
        };
        d.addEventListener('change', (e) => e.target.name === 'how' && sync());
        d.addEventListener('click', async (e) => {
          const b = e.target.closest('[data-pick]');
          if (!b) return;
          const input = d.querySelector(`[name=${b.dataset.pick}]`);
          b.disabled = true;
          try {
            const { path } = await api('POST', '/api/browse-folder', { initial: input.value });
            if (path) input.value = path;
          } catch (err) {
            toast(err.message, 'error');
          } finally {
            b.disabled = false;
          }
        });
        d.querySelector('[name=folder]').focus();
      },
      submit: async (_v, d) => {
        const q = (n) => d.querySelector(`[name=${n}]`).value.trim();
        if (d.querySelector('[name=how]:checked').value === 'clone') return api('POST', '/api/git/clone', { url: q('url'), parent: q('parent'), name: q('name') });
        return api('POST', '/api/git/repos', { folder: q('folder') });
      },
    });
    if (result?.repo) {
      this.repos = result;
      setGithubStatus(result.github);
      this.renderList();
      this.open(result.repo.id);
    }
  }

  async onClick(e) {
    const t = e.target;
    if (t.closest('[data-gkm-add]')) return this.addDialog();
    if (t.closest('[data-gh]')) return githubDialog();
    const close = t.closest('[data-close-tab]');
    if (close) {
      e.stopPropagation();
      return this.close(close.dataset.closeTab);
    }
    const tab = t.closest('[data-tab]');
    if (tab) return this.activate(tab.dataset.tab);
    const remove = t.closest('[data-remove-repo]');
    if (remove) {
      const r = this.repo(remove.dataset.removeRepo);
      if (!r || !(await confirmAction({ title: `Remove ${r.name}?`, html: `<p>It leaves this list; the folder <code>${esc(r.folder)}</code> and its repository stay as they are.</p>`, label: 'Remove' }))) return;
      try {
        this.repos = await api('DELETE', `/api/git/repos/${encodeURIComponent(r.id)}`);
        this.close(r.id);
        this.renderList();
      } catch (err) {
        toast(err.message, 'error');
      }
      return;
    }
    const repo = t.closest('[data-repo]');
    if (repo) this.open(repo.dataset.repo);
  }
}

export const gitMenu = new GitMenu();
