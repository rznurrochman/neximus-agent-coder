// Branches, remote branches, tags and stashes as lists with checkboxes and bulk actions, over the graph of a
// repository view (docs/bulk-actions/BRIEF.md, menu 10; the shared component is ../bulk.js, the desktop twin
// src/gitkit/manage.rs). The tree on the left stays for browsing; here several are deleted at once, and the tree's
// own "Delete" items open the same dialog for one. Stash ids are their commit SHAs: a drop never hits the wrong one
// when the indexes shift, and the server drops them from the highest index down.
import { createBulk } from '../bulk.js';
import { escapeHtml as esc, toast } from '../ui.js';

const TABS = [
  ['b', 'Local'],
  ['r', 'Remote'],
  ['t', 'Tags'],
  ['s', 'Stashes'],
];
const plural = (n, one) => `${n} ${one}${n === 1 ? '' : 's'}`;
const stripStash = (m) => String(m ?? '').replace(/^(On|WIP on) [^:]+: /, '');

export class Manage {
  constructor(view, { ago }) {
    this.view = view;
    this.ago = ago;
    this.merge = null; // { default, mergedHead, mergedDefault, merged }
    this.tab = 'b';
    this.filter = '';
    const st = () => view.state ?? { branches: [], remoteBranches: [], tags: [], stashes: [], remotes: [], status: {} };
    const branch = (n) => st().branches.find((b) => b.name === n);
    const remote = () => view.defaultRemote();
    const runMany = (action) => (ids, o) => view.api('POST', '/bulk', { action, ids, options: o }).then((r) => r.results);
    const done = (s) => {
      const gone = new Set(s.outcomes.filter((o) => o.ok).map((o) => o.id));
      if (gone.has(view.selected)) view.selected = null;
      view.refresh({ log: true, quiet: true }).then(() => view.render());
      this.loadMerge();
    };
    const redraw = () => this.drawList();
    // as `git branch -d` decides: its commits are all in its upstream (when there is one), else all in HEAD
    const safe = (b) => (b.upstream && !b.gone ? !b.ahead : (this.merge?.mergedHead ?? []).includes(b.name));
    const notMerged = (b) => (b.upstream && !b.gone ? `${plural(b.ahead, 'commit')} not on ${b.upstream}` : `not merged into ${st().status.branch ?? 'HEAD'}`);
    const track = (b) => (b.upstream ? `→ ${b.upstream}` : 'local only');
    this.bulks = {
      b: createBulk({
        one: 'branch',
        many: 'branches',
        redraw,
        done,
        actions: [
          {
            name: 'delete',
            label: 'Delete',
            verb: 'Deleting',
            danger: true,
            subtitle: 'Deleted branches can only be found again through the reflog. Their remote branches stay.',
            options: [{ key: 'force', label: 'Force: also unmerged ones (-D)', default: false, tip: 'Without it, branches with commits that are on no other branch are skipped' }],
            applies: (n, o) => {
              const b = branch(n);
              if (!b) return 'gone';
              if (b.current) return 'checked out: switch to another branch first';
              if (this.merge && !safe(b) && !o.force) return `${notMerged(b)}: tick Force to delete it anyway`;
              return true;
            },
            warn: (n, o) => {
              const b = branch(n);
              const m = this.merge;
              if (!b || !m) return null;
              const w = [];
              if (!safe(b) && o.force) w.push(`${notMerged(b)}: its own commits are lost`);
              else if (m.default && m.default !== n && !m.mergedDefault.includes(n)) w.push(`not merged into ${m.default}`);
              if (m.default === n) w.push('the default branch');
              return w.join('; ') || null;
            },
            detail: (n) => (branch(n) ? track(branch(n)) : null),
            chunk: 2,
            runMany: runMany('branch.delete'),
          },
          {
            name: 'delete-merged',
            label: 'Delete',
            verb: 'Deleting',
            danger: true,
            hidden: true,
            subtitle: 'Local branches whose commits are all in the default branch: nothing is lost. The current and the default branch are never in this list.',
            applies: (n) => ((this.merge?.merged ?? []).includes(n) ? true : `not merged into ${this.merge?.default ?? 'the default branch'}, or the current branch`),
            detail: (n) => `${this.merge?.default ? `in ${this.merge.default} · ` : ''}${branch(n)?.upstream ? `${branch(n).upstream} stays` : 'local only'}`,
            chunk: 2,
            runMany: runMany('branch.delete-merged'),
          },
        ],
      }),
      r: createBulk({
        one: 'remote branch',
        many: 'remote branches',
        redraw,
        done,
        actions: [
          {
            name: 'delete',
            label: 'Delete',
            verb: 'Deleting',
            danger: true,
            subtitle: 'Deletes the branches on the remote for everyone (git push --delete). Local branches stay.',
            applies: (n) => (st().remoteBranches.some((b) => b.name === n) ? true : 'gone'),
            warn: (n) => {
              const b = st().remoteBranches.find((x) => x.name === n);
              if (!b) return null;
              const w = [];
              if (this.merge?.default && this.merge.default === b.branch) w.push("the repository's default branch");
              const followers = st().branches.filter((x) => x.upstream === n).map((x) => x.name);
              if (followers.length) w.push(`followed by local ${followers.join(', ')}`);
              return w.join('; ') || null;
            },
            detail: (n) => this.ago(st().remoteBranches.find((b) => b.name === n)?.date) || null,
            notes: (ids) => {
              const remotes = [...new Set(ids.map((i) => i.split('/')[0]))];
              return remotes.length ? [`Each one is a push to ${remotes.join(', ')}: it needs the network and your login there.`] : [];
            },
            chunk: 1,
            runMany: runMany('remote-branch.delete'),
          },
        ],
      }),
      t: createBulk({
        one: 'tag',
        many: 'tags',
        redraw,
        done,
        actions: [
          {
            name: 'delete',
            label: 'Delete',
            verb: 'Deleting',
            danger: true,
            subtitle: 'Tags pushed to a remote stay there unless that option is ticked.',
            options: [{ key: 'local', label: 'Delete them here', default: true, tip: 'git tag -d' }],
            applies: (n, o) => {
              if (!st().tags.some((t) => t.name === n)) return 'gone';
              if (!o.local && !o.remote) return 'tick where to delete it: here, on the remote, or both';
              return true;
            },
            detail: (n) => {
              const t = st().tags.find((x) => x.name === n);
              return t ? `${t.sha.slice(0, 7)}${t.annotated ? ' · annotated' : ''}` : null;
            },
            notes: (_ids, o) => (o.remote ? [`Deleting on ${remote()} is a push for each tag; ${o.local ? 'one that was never pushed is just deleted here' : 'the tags here stay'}.`] : []),
            chunk: 2,
            runMany: runMany('tag.delete'),
          },
        ],
      }),
      s: createBulk({
        one: 'stash',
        many: 'stashes',
        redraw,
        done,
        actions: [
          {
            name: 'delete',
            label: 'Delete',
            verb: 'Deleting',
            danger: true,
            subtitle: 'The stashed changes are deleted. This cannot be undone here.',
            applies: (sha) => (st().stashes.some((x) => x.sha === sha) ? true : 'gone'),
            detail: (sha) => this.ago(st().stashes.find((x) => x.sha === sha)?.date) || null,
            chunk: 3,
            runMany: runMany('stash.drop'),
          },
        ],
      }),
    };
  }

  /** The tags' "also on the remote" option names the default remote, which may change. */
  remoteOption() {
    const a = this.bulks.t.actions[0];
    const r = this.view.defaultRemote();
    a.options = a.options.filter((o) => o.key !== 'remote');
    if (r) a.options.push({ key: 'remote', label: `Also delete them on ${r}`, default: false, tip: 'git push --delete: for everyone who fetches from there' });
  }

  /** Every row of a list ({id, label}) and the ids the filter shows; stashes run from the highest index down. */
  rows(tab, filter = '') {
    const s = this.view.state;
    if (!s?.status?.repo) return { all: [], shown: [] };
    const f = filter.trim().toLowerCase();
    const pick = (all) => ({ all, shown: all.filter((r) => !f || r.label.toLowerCase().includes(f)).map((r) => r.id) });
    if (tab === 'b') return pick(s.branches.map((b) => ({ id: b.name, label: b.name })));
    if (tab === 'r') return pick(s.remoteBranches.map((b) => ({ id: b.name, label: b.name })));
    if (tab === 't') return pick(s.tags.map((t) => ({ id: t.name, label: t.name })));
    const r = pick(s.stashes.map((x) => ({ id: x.sha, label: `${x.ref}: ${stripStash(x.message)}` })));
    r.shown.reverse();
    return r;
  }

  updateAll() {
    this.remoteOption();
    const open = this.isOpen();
    for (const [tab] of TABS) {
      const { all, shown } = this.rows(tab, open && this.tab === tab ? this.filter : '');
      this.bulks[tab].update(all, shown);
    }
  }

  isOpen() {
    return this.view.overlay?.kind === 'manage';
  }

  /** The state was read again (the side was drawn): the lists follow. */
  changed() {
    this.updateAll();
    if (this.isOpen()) this.drawList();
  }

  async loadMerge() {
    try {
      this.merge = await this.view.api('POST', '/merge-info', {});
    } catch (err) {
      toast(err.message, 'error');
    }
    if (this.isOpen()) this.drawList();
  }

  open(tab = 'b') {
    if (!this.isOpen() || this.tab !== tab) this.filter = '';
    this.tab = tab;
    const v = this.view;
    const merged = tab === 'b' ? '<button type="button" class="btn small" data-gm-merged title="Selects the local branches merged into the default branch (not the current or the default one)">Delete merged branches…</button>' : '';
    v.openOverlay(
      'manage',
      `<div class="gk-manage">${v.overlayHead('Branches, tags and stashes', 'Tick several to delete them at once', '<span class="gk-mtabs-o" data-gm-tabs></span>')}
        <div class="gk-msec" data-gm-sec>
          <div class="gk-mtools"><input type="search" data-gm-filter placeholder="Filter" spellcheck="false" />${merged}</div>
          <div class="bulk-bar" data-gm-bar></div>
          <div class="gk-mlist" data-gm-list></div>
        </div></div>`,
    );
    const sec = v.$('[data-gm-sec]');
    const input = sec.querySelector('[data-gm-filter]');
    input.value = this.filter;
    input.addEventListener('input', () => {
      this.filter = input.value;
      this.updateAll();
      this.drawList();
    });
    sec.addEventListener('contextmenu', (e) => {
      const row = e.target.closest('[data-bulk-row]');
      if (!row) return;
      e.preventDefault();
      e.stopPropagation();
      const id = row.dataset.bulkRow;
      if (this.tab === 'b') v.branchMenu(e.clientX, e.clientY, id);
      else if (this.tab === 'r') v.remoteBranchMenu(e.clientX, e.clientY, id);
      else if (this.tab === 't') v.tagMenu(e.clientX, e.clientY, id);
      else {
        const s = v.state.stashes.find((x) => x.sha === id);
        if (s) v.stashMenu(e.clientX, e.clientY, s.ref);
      }
    });
    sec.querySelector('[data-gm-merged]')?.addEventListener('click', () => this.deleteMerged());
    v.$('[data-gm-tabs]').addEventListener('click', (e) => {
      const t = e.target.closest('[data-gm-tab]')?.dataset.gmTab;
      if (t) this.open(t);
    });
    this.bulks[tab].attach(sec, sec.querySelector('[data-gm-bar]'));
    this.updateAll();
    this.drawList();
    this.loadMerge(); // (the default branch: remote branches warn about it too)
    input.focus({ preventScroll: true });
  }

  drawList() {
    if (!this.isOpen()) return;
    const v = this.view;
    const s = v.state;
    const tabs = v.$('[data-gm-tabs]');
    const list = v.$('[data-gm-list]');
    const bar = v.$('[data-gm-bar]');
    if (!tabs || !list || !s?.status?.repo) return;
    const count = { b: s.branches.length, r: s.remoteBranches.length, t: s.tags.length, s: s.stashes.length };
    tabs.innerHTML = TABS.map(([t, label]) => `<button type="button" class="btn small${t === this.tab ? ' primary' : ''}" data-gm-tab="${t}">${label} ${count[t]}</button>`).join('');
    const bulk = this.bulks[this.tab];
    bar.innerHTML = bulk.barHtml();
    const { shown } = this.rows(this.tab, this.filter);
    const order = this.tab === 's' ? [...shown].reverse() : shown;
    const m = this.merge;
    const muted = (t) => (t ? `<span class="muted">${esc(t)}</span>` : '');
    const rows = order.map((id) => {
      let name = id;
      let extra = '';
      if (this.tab === 'b') {
        const b = s.branches.find((x) => x.name === id);
        if (b.current) extra += '<span class="gk-mbadge good">checked out</span>';
        if (m?.default === id) extra += '<span class="gk-mbadge">default</span>';
        else if (m?.mergedDefault?.includes(id)) extra += muted('merged');
        else if (m?.default) extra += '<span class="gk-mbadge warn">not merged</span>';
        let t = b.upstream ? `→ ${b.upstream}` : 'local only';
        if (b.ahead) t += ` ↑${b.ahead}`;
        if (b.behind) t += ` ↓${b.behind}`;
        if (b.gone) t += ' (gone)';
        const when = this.ago(b.date);
        extra += muted(when ? `${t} · ${when}` : t);
      } else if (this.tab === 'r') {
        extra = muted(this.ago(s.remoteBranches.find((x) => x.name === id)?.date));
      } else if (this.tab === 't') {
        const t = s.tags.find((x) => x.name === id);
        extra = muted(`${t.sha.slice(0, 7)}${t.annotated ? ' · annotated' : ''}`);
      } else {
        const x = s.stashes.find((y) => y.sha === id);
        name = stripStash(x.message);
        extra = muted(`${x.ref} · ${this.ago(x.date)}`);
      }
      return `<div class="gk-mrow ${bulk.rowClass(id)}" data-bulk-row="${esc(id)}" title="Right-click for its actions">${bulk.checkHtml(id)}<span class="gk-mname">${esc(name)}</span>${extra}</div>`;
    });
    const what = { b: 'branches', r: 'remote branches', t: 'tags', s: 'stashes' }[this.tab];
    list.innerHTML = rows.join('') || `<div class="gk-side-note muted">${this.filter.trim() ? `No ${what} match.` : `No ${what}.`}</div>`;
  }

  /** "Delete merged branches": the dialog for every local branch merged into the default branch. */
  async deleteMerged() {
    await this.loadMerge();
    const list = this.merge?.merged ?? [];
    if (!list.length) return toast(`No merged branches to delete: none is merged into ${this.merge?.default ?? 'the default branch'} besides the current one.`, '');
    this.updateAll();
    this.bulks.b.open('delete-merged', list);
  }

  /** A row's own Delete (the tree's right-click menu, a stash's panel): the same dialog for one id. */
  async deleteOne(tab, id, preset = {}) {
    if (tab === 'b' || tab === 'r') await this.loadMerge();
    this.updateAll();
    this.bulks[tab].open('delete', [id], { preset });
  }
}
