// One repository (web/js/gitk/view.js), GitKraken-like but phone-first: a toolbar (pull, push, fetch, branch,
// stash, pop, manage), the operation in progress, and three tabs: the commit graph, the working-tree changes (stage
// files, commit, amend) and the branches, remotes, tags, stashes, pull requests and worktrees. A commit, a diff,
// history, blame, the conflict editor and pull requests open as pages (git_pages.dart).
import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';
import 'git_actions.dart';
import 'git_manage.dart';
import 'git_models.dart';
import 'git_page.dart';
import 'git_pages.dart';

class GitRepoView extends StatefulWidget {
  const GitRepoView({super.key, required this.repo});
  final GitRepo repo;
  @override
  State<GitRepoView> createState() => _GitRepoViewState();
}

class _GitRepoViewState extends State<GitRepoView> with SingleTickerProviderStateMixin {
  // (the tab is remembered: Prefs 'git.tab')
  late final TabController _tabs = TabController(length: 3, vsync: this, initialIndex: (Prefs.number('git.tab') ?? 0).clamp(0, 2))
    ..addListener(() {
      if (!_tabs.indexIsChanging && Prefs.number('git.tab') != _tabs.index) Prefs.setNumber('git.tab', _tabs.index);
    });
  VisibleTimer? _timer;
  GitRepo get repo => widget.repo;

  @override
  void initState() {
    super.initState();
    repo.addListener(_changed);
    repo.refresh(log: repo.commits.isEmpty);
    _timer = VisibleTimer(this, const Duration(seconds: 8), () {
      if (repo.busy == 0) repo.refresh(quiet: true);
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    repo.removeListener(_changed);
    _tabs.dispose();
    super.dispose();
  }

  void _changed() {
    if (mounted) setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (repo.state == null) {
      if (repo.error != null) return ErrorView(error: repo.error!, onRetry: () => repo.refresh(log: true));
      return const LoadingView();
    }
    if (!repo.isRepo) {
      return EmptyState(
        icon: Icons.merge_type,
        title: 'Not a git repository',
        message: 'This folder has no git repository yet.',
        action: FilledButton(
          onPressed: () async {
            final r = await run(context, () => repo.post('/init'), done: 'Repository created');
            if (r != null) repo.refresh(log: true);
          },
          child: const Text('Initialize a repository here'),
        ),
      );
    }
    final s = repo.status;
    final ahead = intOf(s['ahead']), behind = intOf(s['behind']);
    Widget tb(IconData icon, String label, VoidCallback? onTap, {VoidCallback? onMore}) => _ToolButton(icon: icon, label: label, onTap: onTap, onMore: onMore);
    return Column(children: [
      Material(
        color: nx.surface,
        child: ActionStrip(children: [
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 4),
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              Icon(Icons.call_split, size: 16, color: nx.accent2),
              const Gap.h(4),
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 160),
                child: Text(repo.branch.isEmpty ? 'detached at ${str(s['head'])}' : repo.branch, overflow: TextOverflow.ellipsis, style: TextStyle(fontWeight: FontWeight.w600, color: repo.branch.isEmpty ? nx.warn : nx.text)),
              ),
              if (ahead > 0) Text(' ↑$ahead', style: TextStyle(color: nx.good, fontWeight: FontWeight.w600)),
              if (behind > 0) Text(' ↓$behind', style: TextStyle(color: nx.warn, fontWeight: FontWeight.w600)),
            ]),
          ),
          tb(Icons.download, 'Pull', () => pull(context, repo), onMore: () => pullMenu(context, repo)),
          tb(Icons.upload, 'Push', () => push(context, repo), onMore: () => pushMenu(context, repo)),
          tb(Icons.sync, 'Fetch', () => repo.act(context, 'fetch')),
          tb(Icons.call_split, 'Branch', () => branchDialog(context, repo)),
          tb(Icons.archive_outlined, 'Stash', repo.dirty ? () => stashDialog(context, repo) : null),
          tb(Icons.unarchive_outlined, 'Pop', repo.stashes.isEmpty ? null : () => stashAct(context, repo, 'pop', str(repo.stashes.first['ref']))),
          tb(Icons.checklist, 'Manage', () => openManage(context, repo)),
          tb(Icons.refresh, 'Refresh', () {
            repo.pulls = null;
            repo.refresh(log: true);
          }),
          if (repo.busy > 0) const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)),
        ]),
      ),
      if (repo.operation.isNotEmpty || repo.conflicts > 0) _opBar(nx),
      Material(
        color: nx.surface,
        child: TabBar(controller: _tabs, tabs: [
          const Tab(text: 'Graph'),
          Tab(text: repo.dirty ? 'Changes (${repo.files.length})' : 'Changes'),
          const Tab(text: 'Branches'),
        ]),
      ),
      Expanded(
        child: TabBarView(controller: _tabs, children: [
          _GraphTab(repo: repo, onWip: () => _tabs.animateTo(1)),
          ChangesTab(repo: repo),
          _BranchesTab(repo: repo),
        ]),
      ),
    ]);
  }

  Widget _opBar(Nx nx) {
    final op = repo.operation;
    final n = repo.conflicts;
    const labels = {'merge': 'Merge', 'rebase': 'Rebase', 'cherry-pick': 'Cherry-pick', 'revert': 'Revert'};
    return Material(
      color: nx.warn.withValues(alpha: 0.12),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 6, 8, 6),
        child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 8, runSpacing: 4, children: [
          Text(op.isNotEmpty ? '${labels[op] ?? op} in progress' : 'Unresolved conflicts', style: TextStyle(fontWeight: FontWeight.w600, color: nx.warn)),
          Text(n > 0 ? '${plural(n, 'conflicted file')}: resolve them in Changes.' : 'No conflicts left.', style: TextStyle(color: nx.text2, fontSize: 13)),
          if (op.isNotEmpty) FilledButton(onPressed: n > 0 ? null : () => operation(context, repo, 'continue'), child: const Text('Continue')),
          if (op.isNotEmpty && op != 'merge') OutlinedButton(onPressed: () => operation(context, repo, 'skip'), child: const Text('Skip')),
          if (op.isNotEmpty) TextButton(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: () => operation(context, repo, 'abort'), child: const Text('Abort')),
        ]),
      ),
    );
  }
}

class _ToolButton extends StatelessWidget {
  const _ToolButton({required this.icon, required this.label, this.onTap, this.onMore});
  final IconData icon;
  final String label;
  final VoidCallback? onTap, onMore;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final color = onTap == null ? nx.muted : nx.text;
    return Material(
      color: nx.panel2,
      borderRadius: BorderRadius.circular(8),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        InkWell(
          borderRadius: BorderRadius.circular(8),
          onTap: onTap,
          child: Container(
            constraints: const BoxConstraints(minHeight: 44),
            padding: const EdgeInsets.symmetric(horizontal: 10),
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              Icon(icon, size: 18, color: color),
              const Gap.h(6),
              Text(label, style: TextStyle(color: color, fontSize: 13)),
            ]),
          ),
        ),
        if (onMore != null)
          InkWell(
            borderRadius: BorderRadius.circular(8),
            onTap: onMore,
            child: Container(constraints: const BoxConstraints(minHeight: 44, minWidth: 30), child: Icon(Icons.arrow_drop_down, color: color)),
          ),
      ]),
    );
  }
}

// ---------------------------------------------------------------- graph

class _GraphTab extends StatefulWidget {
  const _GraphTab({required this.repo, required this.onWip});
  final GitRepo repo;
  final VoidCallback onWip;
  @override
  State<_GraphTab> createState() => _GraphTabState();
}

class _GraphTabState extends State<_GraphTab> {
  static const rowH = 56.0;
  final _scroll = ScrollController();
  String _search = '';
  int _hit = -1;
  GraphLayout? _layout;
  Object? _laidFor;

  GitRepo get repo => widget.repo;

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  bool _matches(Map<String, dynamic> c) {
    final q = _search;
    return str(c['subject']).toLowerCase().contains(q) || str(c['author']).toLowerCase().contains(q) || str(c['email']).toLowerCase().contains(q) || str(c['sha']).startsWith(q);
  }

  void _next(bool dirty) {
    final hits = <int>[];
    for (var i = 0; i < repo.commits.length; i++) {
      if (_matches(repo.commits[i])) hits.add(i);
    }
    if (hits.isEmpty) return;
    final at = hits.firstWhere((i) => i > _hit, orElse: () => hits.first);
    setState(() => _hit = at);
    final row = at + (dirty ? 1 : 0);
    _scroll.animateTo((row * rowH - 120).clamp(0, _scroll.position.maxScrollExtent), duration: const Duration(milliseconds: 250), curve: Curves.easeOut);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final dirty = repo.dirty;
    final key = Object.hash(repo.commits.length, repo.commits.isEmpty ? '' : repo.commits.first['sha'], repo.headSha, dirty);
    if (_laidFor != key || _layout == null) {
      final list = <(String, List<String>)>[
        if (dirty) ('WIP', repo.headSha.isEmpty ? <String>[] : [repo.headSha]),
        for (final c in repo.commits) (str(c['sha']), asList(c['parents']).map(str).toList()),
      ];
      _layout = layoutGraph(list);
      _laidFor = key;
    }
    final lay = _layout!;
    final maxLanes = MediaQuery.sizeOf(context).width < 600 ? 6 : 14;
    final shown = lay.width < maxLanes ? lay.width : maxLanes;
    final gw = graphWidth(shown);
    final refs = repo.refsByCommit();
    final stashes = {for (final s in repo.stashes) str(s['sha']): str(s['ref'])};
    final count = lay.rows.length + (repo.more ? 1 : 0);
    final hits = _search.isEmpty ? 0 : repo.commits.where(_matches).length;
    return Column(children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 8, 4),
        child: Row(children: [
          Expanded(
            child: SearchField(
              hint: 'Find commits (message, author, SHA)',
              onChanged: (v) => setState(() {
                _search = v.trim().toLowerCase();
                _hit = -1;
              }),
            ),
          ),
          if (_search.isNotEmpty) ...[
            const Gap.h(6),
            Text('$hits', style: TextStyle(color: nx.muted)),
            IconButton(icon: const Icon(Icons.arrow_downward), tooltip: 'Next match', onPressed: () => _next(dirty)),
          ],
        ]),
      ),
      Expanded(
        child: lay.rows.isEmpty
            ? const EmptyState(icon: Icons.commit, title: 'No commits yet', message: 'Stage your files and make the first commit.')
            : RefreshIndicator(
                onRefresh: () => repo.refresh(log: true),
                child: ListView.builder(
                  controller: _scroll,
                  itemCount: count,
                  itemExtent: rowH,
                  itemBuilder: (context, i) {
                    if (i >= lay.rows.length) {
                      return Center(child: OutlinedButton(onPressed: () => repo.loadMore(context), child: const Text('Load $commitPage more commits')));
                    }
                    final row = lay.rows[i];
                    if (row.sha == 'WIP') return _wipRow(nx, row, gw, shown);
                    final c = repo.commits[dirty ? i - 1 : i];
                    final dim = _search.isNotEmpty && !_matches(c);
                    return _commitRow(nx, row, c, gw, shown, refs[row.sha] ?? const [], stashes[row.sha], dim, _hit >= 0 && (dirty ? i - 1 : i) == _hit);
                  },
                ),
              ),
      ),
    ]);
  }

  Widget _wipRow(Nx nx, GraphRow row, double gw, int maxLanes) {
    final n = repo.files.length;
    return InkWell(
      onTap: widget.onWip,
      child: Row(children: [
        CustomPaint(size: Size(gw, rowH), painter: GraphRowPainter(row, maxLanes, kind: 'wip', head: false, dotFill: nx.bg)),
        Expanded(
          child: Column(mainAxisAlignment: MainAxisAlignment.center, crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text('// WIP', style: TextStyle(fontWeight: FontWeight.w600, color: nx.accent2)),
            Text('${plural(n, 'file')} changed${repo.branch.isEmpty ? '' : ' on ${repo.branch}'}', overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 12, color: nx.muted)),
          ]),
        ),
        const Gap.h(8),
      ]),
    );
  }

  Widget _commitRow(Nx nx, GraphRow row, Map<String, dynamic> c, double gw, int maxLanes, List<GitRef> refs, String? stash, bool dim, bool hit) {
    final sha = str(c['sha']);
    final merge = asList(c['parents']).length > 1;
    final head = sha == repo.headSha;
    final color = laneColor(row.lane);
    final pills = <Widget>[
      for (final r in refs.take(2)) _RefPill(ref: r, color: color),
      if (refs.length > 2) _pill(nx, '+${refs.length - 2}', nx.muted),
      if (stash != null) _pill(nx, stash, nx.warn, icon: Icons.archive_outlined),
    ];
    return Opacity(
      opacity: dim ? 0.35 : 1,
      child: Material(
        color: hit ? nx.accentSoft : Colors.transparent,
        child: InkWell(
          onTap: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => CommitPage(repo: repo, sha: sha))),
          onLongPress: () => stash != null ? stashMenu(context, repo, stash) : commitMenu(context, repo, sha),
          child: Row(children: [
            CustomPaint(size: Size(gw, rowH), painter: GraphRowPainter(row, maxLanes, kind: merge ? 'merge' : 'commit', head: head, dotFill: nx.bg)),
            Expanded(
              child: Column(mainAxisAlignment: MainAxisAlignment.center, crossAxisAlignment: CrossAxisAlignment.start, children: [
                Row(children: [
                  for (final p in pills) Padding(padding: const EdgeInsets.only(right: 4), child: p),
                  Expanded(
                    child: Text(str(c['subject']),
                        maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontWeight: head ? FontWeight.w600 : FontWeight.normal, color: merge ? nx.text2 : nx.text, fontSize: 14)),
                  ),
                ]),
                const Gap(3),
                Text('${c['author']} · ${ago(c['date'])} · ${short(sha)}', maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 12, color: nx.muted)),
              ]),
            ),
            const Gap.h(8),
          ]),
        ),
      ),
    );
  }

  Widget _pill(Nx nx, String text, Color c, {IconData? icon}) => _PillBox(text: text, color: c, icon: icon);
}

class _PillBox extends StatelessWidget {
  const _PillBox({required this.text, required this.color, this.icon, this.bold = false});
  final String text;
  final Color color;
  final IconData? icon;
  final bool bold;
  @override
  Widget build(BuildContext context) {
    return Container(
      constraints: const BoxConstraints(maxWidth: 120),
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
      decoration: BoxDecoration(color: color.withValues(alpha: 0.16), borderRadius: BorderRadius.circular(10), border: Border.all(color: color.withValues(alpha: 0.6))),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        if (icon != null) ...[Icon(icon, size: 11, color: color), const SizedBox(width: 3)],
        Flexible(child: Text(text, maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 11, color: color, fontWeight: bold ? FontWeight.w700 : FontWeight.w500))),
      ]),
    );
  }
}

class _RefPill extends StatelessWidget {
  const _RefPill({required this.ref, required this.color});
  final GitRef ref;
  final Color color;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    switch (ref.kind) {
      case 'tag':
        return _PillBox(text: ref.name, color: nx.warn, icon: Icons.sell_outlined);
      case 'head':
        return _PillBox(text: 'HEAD', color: color, bold: true);
      case 'remote':
        return _PillBox(text: ref.name, color: color, icon: Icons.cloud_outlined);
      default:
        return _PillBox(text: ref.name, color: color, icon: ref.current ? Icons.check : (ref.remotes.isNotEmpty ? Icons.cloud_done_outlined : Icons.computer), bold: ref.current);
    }
  }
}

// ---------------------------------------------------------------- the working tree

class ChangesTab extends StatefulWidget {
  const ChangesTab({super.key, required this.repo});
  final GitRepo repo;
  @override
  State<ChangesTab> createState() => _ChangesTabState();
}

class _ChangesTabState extends State<ChangesTab> {
  GitRepo get repo => widget.repo;

  Future<void> _commit() async {
    final summary = repo.summary.text.trim();
    if (summary.isEmpty) return toast(context, 'Write a summary for the commit.', error: true);
    final body = repo.body.text.trim();
    final message = body.isEmpty ? summary : '$summary\n\n$body';
    final staged = repo.files.any(isStaged);
    if (!staged && !repo.amend && repo.operation != 'merge') {
      final r = await run(context, () => repo.post('/stage-all', {}));
      if (r == null) return;
    }
    if (!mounted) return;
    final r = await repo.act(context, 'commit', {'message': message, 'amend': repo.amend});
    if (r != null) {
      repo.summary.clear();
      repo.body.clear();
      repo.amend = false;
      repo.changed();
    }
  }

  Future<void> _amend(bool on) async {
    repo.amend = on;
    if (on && repo.summary.text.isEmpty) {
      try {
        final m = str(asMap(await repo.get('/head-message'))['message']);
        final lines = m.split('\n');
        repo.summary.text = lines.first;
        repo.body.text = lines.skip(1).join('\n').trim();
      } catch (_) {}
    }
    repo.changed();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final files = repo.files;
    final conflicts = files.where((f) => f['conflict'] == true).toList();
    final unstaged = files.where(isUnstaged).toList();
    final staged = files.where(isStaged).toList();
    final merging = repo.operation == 'merge';
    final label = repo.amend
        ? 'Amend previous commit'
        : staged.isNotEmpty
            ? 'Commit changes to ${plural(staged.length, 'file')}'
            : unstaged.isNotEmpty
                ? 'Stage all & commit'
                : merging
                    ? 'Commit merge'
                    : 'Nothing to commit';
    final canCommit = repo.amend || staged.isNotEmpty || unstaged.isNotEmpty || merging;
    Widget head(String title, int n, List<Widget> buttons) => Padding(
          padding: const EdgeInsets.fromLTRB(16, 14, 8, 2),
          child: Row(children: [
            Expanded(child: Text('$title  $n', style: TextStyle(fontWeight: FontWeight.w600, color: nx.text2))),
            ...buttons,
          ]),
        );
    final more = intOf(repo.status['more']);
    return RefreshIndicator(
      onRefresh: () => repo.refresh(),
      child: ListView(padding: const EdgeInsets.only(bottom: 24), children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 0),
          child: Text('${plural(files.length, 'file change')}${repo.branch.isEmpty ? '' : ' on ${repo.branch}'}${more > 0 ? ' (+$more not listed)' : ''}', style: const TextStyle(fontWeight: FontWeight.w600)),
        ),
        if (conflicts.isNotEmpty) ...[
          head('Conflicted files', conflicts.length, const []),
          for (final f in conflicts) _fileRow(nx, f, staged: false),
        ],
        head('Unstaged files', unstaged.length, [
          if (unstaged.isNotEmpty)
            TextButton(
              style: TextButton.styleFrom(foregroundColor: nx.bad),
              onPressed: () async {
                if (await confirm(context, 'Discard all changes?', message: 'Every change in the working tree is thrown away, and new (untracked) files are deleted. This cannot be undone.', ok: 'Discard all', danger: true) && context.mounted) {
                  repo.act(context, 'discard-all', {}, '', true);
                }
              },
              child: const Text('Discard all'),
            ),
          if (unstaged.isNotEmpty) TextButton(onPressed: () => repo.act(context, 'stage-all', {}, '', true), child: const Text('Stage all')),
        ]),
        if (unstaged.isEmpty) const Note('Nothing to stage.', padding: EdgeInsets.symmetric(horizontal: 16, vertical: 4)),
        for (final f in unstaged) _fileRow(nx, f, staged: false),
        head('Staged files', staged.length, [
          if (staged.isNotEmpty) TextButton(onPressed: () => repo.act(context, 'unstage-all', {}, '', true), child: const Text('Unstage all')),
        ]),
        if (staged.isEmpty) const Note('Stage files (or single hunks and lines in their diff) to commit them.', padding: EdgeInsets.symmetric(horizontal: 16, vertical: 4)),
        for (final f in staged) _fileRow(nx, f, staged: true),
        const Gap(8),
        Section(title: 'Commit', children: [
          CheckboxListTile(
            value: repo.amend,
            onChanged: repo.headSha.isEmpty ? null : (v) => _amend(v ?? false),
            title: const Text('Amend previous commit'),
            contentPadding: EdgeInsets.zero,
            controlAffinity: ListTileControlAffinity.leading,
          ),
          ValueListenableBuilder(
            valueListenable: repo.summary,
            builder: (context, v, _) => TextField(
              controller: repo.summary,
              maxLength: 200,
              decoration: InputDecoration(
                labelText: 'Summary (required)',
                counterText: '',
                suffixText: v.text.isEmpty ? null : '${72 - v.text.length}',
                suffixStyle: TextStyle(color: v.text.length > 72 ? nx.bad : nx.muted),
              ),
            ),
          ),
          const Gap(10),
          TextField(controller: repo.body, minLines: 2, maxLines: 6, decoration: const InputDecoration(labelText: 'Description')),
          if (repo.status['identity'] == false)
            const Note('Git does not know your name and e-mail yet: set git config --global user.name and user.email on the server.', warn: true, padding: EdgeInsets.only(top: 8)),
          const Gap(12),
          FilledButton(onPressed: canCommit ? _commit : null, child: Text(label)),
        ]),
      ]),
    );
  }

  Widget _fileRow(Nx nx, Map<String, dynamic> f, {required bool staged}) {
    final path = str(f['path']);
    final (dir, base) = splitPath(path);
    final conflict = f['conflict'] == true;
    final from = str(f['from']);
    return InkWell(
      onTap: () => openDiff(context, repo, path: path, from: from, staged: staged, conflict: conflict),
      onLongPress: () => fileMenu(context, repo, path: path, from: from, staged: staged, conflict: conflict),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 2, 4, 2),
        child: Row(children: [
          LetterChip(letterOf(f)),
          const Gap.h(10),
          Expanded(
            child: Text.rich(
              TextSpan(children: [
                TextSpan(text: dir, style: TextStyle(color: nx.muted)),
                TextSpan(text: base),
              ]),
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontSize: 13.5),
            ),
          ),
          if (conflict)
            TextButton(onPressed: () => openDiff(context, repo, path: path, conflict: true), child: const Text('Resolve'))
          else if (staged)
            IconButton(icon: const Icon(Icons.remove_circle_outline), tooltip: 'Unstage', onPressed: () => fileAction(context, repo, 'unstage', path))
          else ...[
            IconButton(icon: Icon(Icons.undo, color: nx.bad), tooltip: 'Discard the changes', onPressed: () => fileAction(context, repo, 'discard', path)),
            IconButton(icon: Icon(Icons.add_circle_outline, color: nx.good), tooltip: 'Stage', onPressed: () => fileAction(context, repo, 'stage', path)),
          ],
        ]),
      ),
    );
  }
}

// ---------------------------------------------------------------- branches, remotes, tags, stashes, PRs, worktrees

class _BranchesTab extends StatefulWidget {
  const _BranchesTab({required this.repo});
  final GitRepo repo;
  @override
  State<_BranchesTab> createState() => _BranchesTabState();
}

class _BranchesTabState extends State<_BranchesTab> {
  String _filter = '';
  static final Set<String> _collapsed = {};

  GitRepo get repo => widget.repo;

  @override
  void initState() {
    super.initState();
    githubStatus.addListener(_gh);
    repo.loadWorktrees();
  }

  @override
  void dispose() {
    githubStatus.removeListener(_gh);
    super.dispose();
  }

  void _gh() {
    if (mounted) setState(() {});
  }

  bool _match(String name) => _filter.isEmpty || name.toLowerCase().contains(_filter);

  void _goto(String sha) {
    if (sha.isEmpty) return;
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => CommitPage(repo: repo, sha: sha)));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (repo.worktrees == null) repo.loadWorktrees();
    final connected = githubStatus.value['connected'] == true;
    if (repo.hasGithubRemote && connected && repo.pulls == null) repo.loadPulls();
    final items = <Widget>[];

    void section(String key, String title, Object count, List<Widget> body, List<Widget> extra) {
      final closed = _collapsed.contains(key);
      items.add(InkWell(
        onTap: () => setState(() => closed ? _collapsed.remove(key) : _collapsed.add(key)),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(8, 6, 4, 2),
          child: Row(children: [
            Icon(closed ? Icons.chevron_right : Icons.expand_more, color: nx.muted),
            Expanded(child: Text('$title  $count', style: TextStyle(fontWeight: FontWeight.w600, color: nx.text2))),
            ...extra,
          ]),
        ),
      ));
      if (!closed) items.addAll(body);
    }

    Widget item({required IconData icon, required String name, String? sub, Widget? trailing, Color? iconColor, VoidCallback? onTap, VoidCallback? onLong, bool indent = false, bool bold = false}) => ListTile(
          dense: true,
          minTileHeight: 44,
          contentPadding: EdgeInsets.only(left: indent ? 40 : 20, right: 12),
          leading: Icon(icon, size: 18, color: iconColor ?? nx.text2),
          title: Text(name, overflow: TextOverflow.ellipsis, style: TextStyle(fontWeight: bold ? FontWeight.w600 : FontWeight.normal)),
          subtitle: sub == null ? null : Text(sub, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 12, color: nx.muted)),
          trailing: trailing,
          onTap: onTap,
          onLongPress: onLong,
        );
    Widget mini(IconData icon, String tip, VoidCallback onTap) => IconButton(icon: Icon(icon, size: 20), tooltip: tip, onPressed: onTap);
    Widget badge(String t, Color c) => Padding(padding: const EdgeInsets.only(left: 4), child: Text(t, style: TextStyle(color: c, fontWeight: FontWeight.w600, fontSize: 12)));
    Widget note(String t, {bool error = false}) => Note(t, error: error, padding: const EdgeInsets.fromLTRB(24, 4, 16, 8));

    // local branches
    final local = repo.branches.where((b) => _match(str(b['name']))).toList();
    section('local', 'Local', repo.branches.length, [
      if (local.isEmpty) note('No branches yet.'),
      for (final b in local)
        item(
          icon: b['current'] == true ? Icons.check : Icons.call_split,
          iconColor: b['current'] == true ? nx.good : null,
          name: str(b['name']),
          bold: b['current'] == true,
          sub: str(b['upstream']).isEmpty ? 'not on a remote' : '→ ${b['upstream']}',
          trailing: Row(mainAxisSize: MainAxisSize.min, children: [
            if (intOf(b['ahead']) > 0) badge('↑${b['ahead']}', nx.good),
            if (intOf(b['behind']) > 0) badge('↓${b['behind']}', nx.warn),
            if (b['gone'] == true) badge('gone', nx.bad),
          ]),
          onTap: () => _goto(str(b['sha'])),
          onLong: () => branchMenu(context, repo, str(b['name'])),
        ),
    ], [
      mini(Icons.checklist, 'Select several to delete them at once', () => openManage(context, repo, tab: 'b')),
      mini(Icons.add, 'New branch', () => branchDialog(context, repo)),
    ]);

    // remotes
    final remoteRows = <Widget>[];
    for (final r in repo.remotes) {
      final name = str(r['name']);
      remoteRows.add(item(
        icon: r['github'] != null ? Icons.hub_outlined : Icons.cloud_outlined,
        name: name,
        sub: str(r['fetch']),
        onTap: () => remoteNameMenu(context, repo, name),
        onLong: () => remoteNameMenu(context, repo, name),
      ));
      for (final b in repo.remoteBranches.where((b) => b['remote'] == name && _match(str(b['name'])))) {
        remoteRows.add(item(
          icon: Icons.call_split,
          name: str(b['branch']),
          indent: true,
          onTap: () => _goto(str(b['sha'])),
          onLong: () => remoteBranchMenu(context, repo, str(b['name'])),
        ));
      }
    }
    section('remote', 'Remote', repo.remoteBranches.length, remoteRows.isEmpty ? [note('No remotes.')] : remoteRows, [
      mini(Icons.checklist, 'Select several to delete them at once', () => openManage(context, repo, tab: 'r')),
      mini(Icons.add, 'Add a remote', () => remoteDialog(context, repo)),
    ]);

    // pull requests
    if (repo.hasGithubRemote) {
      final p = repo.pulls;
      final list = asList(p?['pulls']).map(asMap).toList();
      section('prs', 'Pull requests', p == null ? '' : list.length, [
        if (!connected)
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 0, 16, 8),
            child: Row(children: [
              const Expanded(child: Text('Connect GitHub to see and open pull requests.')),
              TextButton(onPressed: () => githubDialog(context), child: const Text('Connect')),
            ]),
          )
        else if (p == null)
          note('Loading…')
        else if (p['error'] != null)
          note(str(p['error']), error: true)
        else if (list.isEmpty)
          note('No open pull requests.')
        else
          for (final pr in list)
            item(
              icon: Icons.call_merge,
              name: '#${pr['number']} ${pr['title']}',
              sub: '${pr['head']} → ${pr['base']} · ${pr['user']}',
              trailing: pr['draft'] == true ? badge('draft', nx.muted) : null,
              onTap: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => PullPage(repo: repo, number: intOf(pr['number'])))),
            ),
      ], [
        if (connected) mini(Icons.add, 'New pull request', () => newPullDialog(context, repo)),
        if (connected) mini(Icons.refresh, 'Reload', () => repo.loadPulls(force: true)),
      ]);
    }

    // tags
    final tags = repo.tags.where((t) => _match(str(t['name']))).toList();
    section('tags', 'Tags', repo.tags.length, [
      if (tags.isEmpty) note('No tags.'),
      for (final t in tags)
        item(
          icon: Icons.sell_outlined,
          name: str(t['name']),
          sub: '${short(t['sha'])}${t['annotated'] == true ? ' · annotated' : ''}',
          onTap: () => _goto(str(t['sha'])),
          onLong: () => tagMenu(context, repo, str(t['name'])),
        ),
    ], [
      mini(Icons.checklist, 'Select several to delete them at once', () => openManage(context, repo, tab: 't')),
      mini(Icons.add, 'New tag at HEAD', () => tagDialog(context, repo)),
    ]);

    // stashes
    section('stashes', 'Stashes', repo.stashes.length, [
      if (repo.stashes.isEmpty) note('No stashes.'),
      for (final s in repo.stashes)
        item(
          icon: Icons.archive_outlined,
          name: stripStash(s['message']),
          sub: '${s['ref']} · ${ago(s['date'])}',
          onTap: () => _goto(str(s['sha'])),
          onLong: () => stashMenu(context, repo, str(s['ref'])),
        ),
    ], [
      if (repo.stashes.isNotEmpty) mini(Icons.checklist, 'Select several to delete them at once', () => openManage(context, repo, tab: 's')),
    ]);

    // worktrees
    final wt = repo.worktrees;
    final wts = asList(wt?['worktrees']).map(asMap).toList();
    section('worktrees', 'Worktrees', wt == null ? '' : wts.length, [
      if (repo.isAgent && repo.worktreeOf != null)
        Padding(
          padding: const EdgeInsets.fromLTRB(24, 0, 16, 8),
          child: Row(children: [
            const Expanded(child: Text('This agent works in a worktree of another agent\'s repository.')),
            TextButton(onPressed: () => finishParallel(context, repo), child: const Text('Merge and remove…')),
          ]),
        ),
      if (wt == null)
        note('Loading…')
      else if (wt['error'] != null)
        note(str(wt['error']), error: true)
      else
        for (var i = 0; i < wts.length; i++)
          item(
            icon: i == 0 ? Icons.computer : Icons.call_split,
            name: i == 0 ? '${baseName(str(wts[i]['path']))} (main)' : baseName(str(wts[i]['path'])),
            sub: [str(wts[i]['path']), if (str(wts[i]['branch']).isNotEmpty) 'on ${wts[i]['branch']}' else if (wts[i]['detached'] == true) 'detached'].join(' · '),
            onTap: () => _goto(str(wts[i]['head'])),
            onLong: () => copyText(context, str(wts[i]['path'])),
          ),
    ], [
      if (repo.isAgent) mini(Icons.add, 'Parallel agent: a new agent on a new branch, in a worktree of this repository', () => parallelAgentDialog(context, repo)),
    ]);

    return RefreshIndicator(
      onRefresh: () async {
        repo.worktrees = null;
        if (repo.hasGithubRemote && connected) repo.loadPulls(force: true);
        await repo.refresh(log: true);
      },
      child: ListView(padding: const EdgeInsets.only(bottom: 24), children: [
        Padding(padding: const EdgeInsets.fromLTRB(12, 8, 12, 4), child: SearchField(hint: 'Filter branches, tags…', onChanged: (v) => setState(() => _filter = v.trim().toLowerCase()))),
        ...items,
      ]),
    );
  }
}
