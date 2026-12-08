// Branches, remote branches, tags and stashes as lists with checkboxes, deleted several at once (web/js/gitk/manage.js,
// POST /api/git/r/{repo}/bulk {action, ids, options} → {results: [{id, ok, error, detail}]}). An item's own "Delete"
// opens the same confirmation for one. Stash ids are their commit SHAs (the server drops them highest index first).
import 'package:flutter/material.dart';

import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';
import 'git_actions.dart';
import 'git_models.dart';

const _tabs = [('b', 'Local'), ('r', 'Remote'), ('t', 'Tags'), ('s', 'Stashes')];
const _what = {'b': 'branches', 'r': 'remote branches', 't': 'tags', 's': 'stashes'};
const _chunk = {'b': 2, 'r': 1, 't': 2, 's': 3};

Future<void> openManage(BuildContext context, GitRepo repo, {String tab = 'b'}) =>
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => ManagePage(repo: repo, tab: tab)));

/// The delete confirmation for one item (a branch, a remote branch, a tag, a stash by its SHA).
Future<void> deleteOne(BuildContext context, GitRepo repo, String tab, String id, {Map<String, bool> preset = const {}}) async {
  Map<String, dynamic>? merge;
  if (tab == 'b' || tab == 'r') {
    try {
      merge = asMap(await repo.post('/merge-info', {}));
    } catch (_) {}
  }
  if (!context.mounted) return;
  await Navigator.of(context).push(MaterialPageRoute(builder: (_) => BulkDeletePage(repo: repo, tab: tab, ids: [id], merge: merge, preset: preset)));
}

class ManagePage extends StatefulWidget {
  const ManagePage({super.key, required this.repo, this.tab = 'b'});
  final GitRepo repo;
  final String tab;
  @override
  State<ManagePage> createState() => _ManagePageState();
}

class _ManagePageState extends State<ManagePage> {
  late String _tab = widget.tab;
  String _filter = '';
  final Map<String, Set<String>> _sel = {for (final t in _tabs) t.$1: <String>{}};
  Map<String, dynamic>? _merge;

  GitRepo get repo => widget.repo;

  @override
  void initState() {
    super.initState();
    repo.addListener(_changed);
    _loadMerge();
  }

  @override
  void dispose() {
    repo.removeListener(_changed);
    super.dispose();
  }

  void _changed() {
    if (!mounted) return;
    // (what is gone leaves the selection)
    for (final t in _tabs) {
      final all = _rows(t.$1, '').map((r) => r.$1).toSet();
      _sel[t.$1]!.retainWhere(all.contains);
    }
    setState(() {});
  }

  Future<void> _loadMerge() async {
    try {
      final m = asMap(await repo.post('/merge-info', {}));
      if (mounted) setState(() => _merge = m);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  /// (id, label) of a list, filtered.
  List<(String, String)> _rows(String tab, String filter) {
    final f = filter.trim().toLowerCase();
    final all = switch (tab) {
      'b' => repo.branches.map((b) => (str(b['name']), str(b['name']))),
      'r' => repo.remoteBranches.map((b) => (str(b['name']), str(b['name']))),
      't' => repo.tags.map((t) => (str(t['name']), str(t['name']))),
      _ => repo.stashes.map((s) => (str(s['sha']), '${s['ref']}: ${stripStash(s['message'])}')),
    };
    return all.where((r) => f.isEmpty || r.$2.toLowerCase().contains(f)).toList();
  }

  int _count(String t) => switch (t) { 'b' => repo.branches.length, 'r' => repo.remoteBranches.length, 't' => repo.tags.length, _ => repo.stashes.length };

  Future<void> _delete(List<String> ids, {String action = 'delete'}) async {
    await Navigator.of(context).push(MaterialPageRoute(builder: (_) => BulkDeletePage(repo: repo, tab: _tab, ids: ids, merge: _merge, action: action)));
    if (mounted) {
      _sel[_tab]!.clear();
      _loadMerge();
    }
  }

  Future<void> _deleteMerged() async {
    await _loadMerge();
    final list = asList(_merge?['merged']).map(str).toList();
    if (!mounted) return;
    if (list.isEmpty) {
      return toast(context, 'No merged branches to delete: none is merged into ${str(_merge?['default']).isEmpty ? 'the default branch' : _merge!['default']} besides the current one.');
    }
    await _delete(list, action: 'delete-merged');
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final rows = _rows(_tab, _filter);
    final sel = _sel[_tab]!;
    final shownIds = rows.map((r) => r.$1).toSet();
    final allOn = shownIds.isNotEmpty && shownIds.every(sel.contains);
    final m = _merge;
    Widget muted(String t) => Text(t, overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.muted, fontSize: 12));
    Widget badge(String t, Color c) => Container(
          margin: const EdgeInsets.only(right: 6),
          padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
          decoration: BoxDecoration(color: c.withValues(alpha: 0.15), borderRadius: BorderRadius.circular(8)),
          child: Text(t, style: TextStyle(color: c, fontSize: 11, fontWeight: FontWeight.w600)),
        );
    Widget sub(String id) {
      switch (_tab) {
        case 'b':
          final b = repo.branchOf(id) ?? const {};
          var t = str(b['upstream']).isEmpty ? 'local only' : '→ ${b['upstream']}';
          if (intOf(b['ahead']) > 0) t += ' ↑${b['ahead']}';
          if (intOf(b['behind']) > 0) t += ' ↓${b['behind']}';
          if (b['gone'] == true) t += ' (gone)';
          final when = ago(b['date']);
          return Wrap(crossAxisAlignment: WrapCrossAlignment.center, children: [
            if (b['current'] == true) badge('checked out', nx.good),
            if (m != null && m['default'] == id)
              badge('default', nx.accent2)
            else if (asList(m?['mergedDefault']).contains(id))
              badge('merged', nx.muted)
            else if (str(m?['default']).isNotEmpty)
              badge('not merged', nx.warn),
            muted(when.isEmpty ? t : '$t · $when'),
          ]);
        case 'r':
          return muted(ago(repo.remoteBranches.where((x) => x['name'] == id).firstOrNull?['date']));
        case 't':
          final t = repo.tags.where((x) => x['name'] == id).firstOrNull ?? const {};
          return muted('${short(t['sha'])}${t['annotated'] == true ? ' · annotated' : ''}');
        default:
          final s = repo.stashOf(id) ?? const {};
          return muted('${s['ref']} · ${ago(s['date'])}');
      }
    }

    String nameOf(String id, String label) => _tab == 's' ? stripStash(repo.stashOf(id)?['message']) : label;

    return NxPage(
      title: 'Branches, tags and stashes',
      subtitle: 'Tick several to delete them at once',
      actions: [
        if (_tab == 'b') PageAction(Icons.cleaning_services_outlined, 'Delete merged branches…', _deleteMerged),
        PageAction(Icons.refresh, 'Refresh', () {
          repo.refresh(log: true);
          _loadMerge();
        }),
      ],
      body: Column(children: [
        SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
          child: SegmentedButton<String>(
            segments: [for (final t in _tabs) ButtonSegment(value: t.$1, label: Text('${t.$2} ${_count(t.$1)}'))],
            selected: {_tab},
            showSelectedIcon: false,
            onSelectionChanged: (s) => setState(() {
              _tab = s.first;
              _filter = '';
            }),
          ),
        ),
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 4, 12, 0),
          child: SearchField(key: ValueKey(_tab), hint: 'Filter', onChanged: (v) => setState(() => _filter = v)),
        ),
        CheckboxListTile(
          value: allOn,
          tristate: false,
          onChanged: shownIds.isEmpty
              ? null
              : (v) => setState(() {
                    if (allOn) {
                      sel.removeAll(shownIds);
                    } else {
                      sel.addAll(shownIds);
                    }
                  }),
          controlAffinity: ListTileControlAffinity.leading,
          title: Text(sel.isEmpty ? 'Select all ${rows.length}' : '${sel.length} selected'),
        ),
        const Divider(),
        Expanded(
          child: rows.isEmpty
              ? EmptyState(icon: Icons.inbox_outlined, title: _filter.trim().isEmpty ? 'No ${_what[_tab]}.' : 'No ${_what[_tab]} match.')
              : ListView.builder(
                  itemCount: rows.length,
                  itemBuilder: (context, i) {
                    final (id, label) = rows[i];
                    return CheckboxListTile(
                      value: sel.contains(id),
                      onChanged: (v) => setState(() => v == true ? sel.add(id) : sel.remove(id)),
                      controlAffinity: ListTileControlAffinity.leading,
                      title: GestureDetector(
                        onLongPress: () {
                          if (_tab == 's') {
                            final s = repo.stashOf(id);
                            if (s != null) stashMenu(context, repo, str(s['ref']));
                          } else {
                            refMenu(context, repo, {'b': 'local', 'r': 'remote', 't': 'tag'}[_tab]!, id);
                          }
                        },
                        child: Text(nameOf(id, label), overflow: TextOverflow.ellipsis),
                      ),
                      subtitle: sub(id),
                    );
                  },
                ),
        ),
        if (sel.isNotEmpty)
          Material(
            color: nx.panel2,
            child: SafeArea(
              top: false,
              child: Padding(
                padding: const EdgeInsets.fromLTRB(16, 6, 12, 6),
                child: Row(children: [
                  Expanded(child: Text('${sel.length} selected', style: const TextStyle(fontWeight: FontWeight.w600))),
                  TextButton(onPressed: () => setState(sel.clear), child: const Text('Clear')),
                  FilledButton.icon(
                    style: FilledButton.styleFrom(backgroundColor: nx.bad),
                    icon: const Icon(Icons.delete_outline),
                    label: const Text('Delete'),
                    onPressed: () => _delete(_tab == 's' ? rows.map((r) => r.$1).where(sel.contains).toList().reversed.toList() : rows.map((r) => r.$1).where(sel.contains).toList()),
                  ),
                ]),
              ),
            ),
          ),
      ]),
    );
  }
}

/// The confirmation of a delete: the options, what each item will do (or why it is skipped, with warnings), then
/// the run in chunks with each item's result.
class BulkDeletePage extends StatefulWidget {
  const BulkDeletePage({super.key, required this.repo, required this.tab, required this.ids, this.merge, this.action = 'delete', this.preset = const {}});
  final GitRepo repo;
  final String tab, action;
  final List<String> ids;
  final Map<String, dynamic>? merge;
  final Map<String, bool> preset;
  @override
  State<BulkDeletePage> createState() => _BulkDeletePageState();
}

class _BulkDeletePageState extends State<BulkDeletePage> {
  late final Map<String, bool> _o = {
    if (widget.tab == 'b' && widget.action == 'delete') 'force': false,
    if (widget.tab == 't') 'local': true,
    if (widget.tab == 't' && widget.repo.defaultRemote != null) 'remote': false,
    ...widget.preset,
  };
  final Map<String, Map<String, dynamic>> _results = {};
  bool _running = false, _cancel = false, _done = false;

  GitRepo get repo => widget.repo;
  Map<String, dynamic>? get m => widget.merge;

  String get _bulkAction => switch (widget.tab) {
        'b' => widget.action == 'delete-merged' ? 'branch.delete-merged' : 'branch.delete',
        'r' => 'remote-branch.delete',
        't' => 'tag.delete',
        _ => 'stash.drop',
      };

  bool _safe(Map<String, dynamic> b) =>
      str(b['upstream']).isNotEmpty && b['gone'] != true ? intOf(b['ahead']) == 0 : asList(m?['mergedHead']).contains(b['name']);
  String _notMerged(Map<String, dynamic> b) => str(b['upstream']).isNotEmpty && b['gone'] != true
      ? '${plural(intOf(b['ahead']), 'commit')} not on ${b['upstream']}'
      : 'not merged into ${repo.branch.isEmpty ? 'HEAD' : repo.branch}';

  /// true, or why the item is skipped
  Object _applies(String id) {
    switch (widget.tab) {
      case 'b':
        if (widget.action == 'delete-merged') {
          return asList(m?['merged']).contains(id) ? true : 'not merged into ${str(m?['default']).isEmpty ? 'the default branch' : m!['default']}, or the current branch';
        }
        final b = repo.branchOf(id);
        if (b == null) return 'gone';
        if (b['current'] == true) return 'checked out: switch to another branch first';
        if (m != null && !_safe(b) && _o['force'] != true) return '${_notMerged(b)}: tick Force to delete it anyway';
        return true;
      case 'r':
        return repo.remoteBranches.any((b) => b['name'] == id) ? true : 'gone';
      case 't':
        if (!repo.tags.any((t) => t['name'] == id)) return 'gone';
        if (_o['local'] != true && _o['remote'] != true) return 'tick where to delete it: here, on the remote, or both';
        return true;
      default:
        return repo.stashOf(id) != null ? true : 'gone';
    }
  }

  String? _warn(String id) {
    final w = <String>[];
    if (widget.tab == 'b' && widget.action == 'delete') {
      final b = repo.branchOf(id);
      if (b == null || m == null) return null;
      if (!_safe(b) && _o['force'] == true) {
        w.add('${_notMerged(b)}: its own commits are lost');
      } else if (str(m!['default']).isNotEmpty && m!['default'] != id && !asList(m!['mergedDefault']).contains(id)) {
        w.add('not merged into ${m!['default']}');
      }
      if (m!['default'] == id) w.add('the default branch');
    } else if (widget.tab == 'r') {
      final b = repo.remoteBranches.where((x) => x['name'] == id).firstOrNull;
      if (b == null) return null;
      if (str(m?['default']).isNotEmpty && m!['default'] == b['branch']) w.add("the repository's default branch");
      final followers = repo.branches.where((x) => x['upstream'] == id).map((x) => str(x['name'])).toList();
      if (followers.isNotEmpty) w.add('followed by local ${followers.join(', ')}');
    }
    return w.isEmpty ? null : w.join('; ');
  }

  String _detail(String id) {
    switch (widget.tab) {
      case 'b':
        final b = repo.branchOf(id);
        if (b == null) return '';
        if (widget.action == 'delete-merged') return '${str(m?['default']).isEmpty ? '' : 'in ${m!['default']} · '}${str(b['upstream']).isEmpty ? 'local only' : '${b['upstream']} stays'}';
        return str(b['upstream']).isEmpty ? 'local only' : '→ ${b['upstream']}';
      case 'r':
        return ago(repo.remoteBranches.where((x) => x['name'] == id).firstOrNull?['date']);
      case 't':
        final t = repo.tags.where((x) => x['name'] == id).firstOrNull;
        return t == null ? '' : '${short(t['sha'])}${t['annotated'] == true ? ' · annotated' : ''}';
      default:
        return ago(repo.stashOf(id)?['date']);
    }
  }

  String _name(String id) => widget.tab == 's' ? '${repo.stashOf(id)?['ref'] ?? short(id)}: ${stripStash(repo.stashOf(id)?['message'])}' : id;

  List<String> get _notes {
    final n = <String>[];
    if (widget.tab == 'r') {
      final remotes = widget.ids.map((i) => i.split('/').first).toSet();
      if (remotes.isNotEmpty) n.add('Each one is a push to ${remotes.join(', ')}: it needs the network and your login there.');
    }
    if (widget.tab == 't' && _o['remote'] == true) {
      n.add('Deleting on ${repo.defaultRemote} is a push for each tag; ${_o['local'] == true ? 'one that was never pushed is just deleted here' : 'the tags here stay'}.');
    }
    return n;
  }

  String get _subtitle => switch (widget.tab) {
        'b' => widget.action == 'delete-merged'
            ? 'Local branches whose commits are all in the default branch: nothing is lost. The current and the default branch are never in this list.'
            : 'Deleted branches can only be found again through the reflog. Their remote branches stay.',
        'r' => 'Deletes the branches on the remote for everyone (git push --delete). Local branches stay.',
        't' => 'Tags pushed to a remote stay there unless that option is ticked.',
        _ => 'The stashed changes are deleted. This cannot be undone here.',
      };

  Future<void> _run() async {
    final ids = widget.ids.where((id) => _applies(id) == true).toList();
    if (ids.isEmpty) return;
    setState(() {
      _running = true;
      _cancel = false;
    });
    final size = _chunk[widget.tab] ?? 1;
    for (var i = 0; i < ids.length && !_cancel; i += size) {
      final part = ids.sublist(i, i + size > ids.length ? ids.length : i + size);
      try {
        final r = asMap(await repo.post('/bulk', {'action': _bulkAction, 'ids': part, 'options': _o}));
        for (final x in asList(r['results']).map(asMap)) {
          _results[str(x['id'])] = x;
        }
      } catch (e) {
        for (final id in part) {
          _results[id] = {'id': id, 'ok': false, 'error': '$e'};
        }
      }
      if (mounted) setState(() {});
    }
    if (!mounted) return;
    setState(() {
      _running = false;
      _done = true;
    });
    final ok = _results.values.where((r) => r['ok'] == true).length;
    final failed = _results.length - ok;
    toast(context, failed == 0 ? 'Deleted ${plural(ok, widget.tab == 's' ? 'stash' : (widget.tab == 't' ? 'tag' : 'branch'), widget.tab == 's' ? 'stashes' : (widget.tab == 't' ? 'tags' : 'branches'))}' : '$ok deleted, $failed failed', error: failed > 0);
    await repo.refresh(log: true, quiet: true);
    repo.changed();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final ids = widget.ids;
    final applying = ids.where((id) => _applies(id) == true).length;
    final one = {'b': 'branch', 'r': 'remote branch', 't': 'tag', 's': 'stash'}[widget.tab]!;
    final many = {'b': 'branches', 'r': 'remote branches', 't': 'tags', 's': 'stashes'}[widget.tab]!;
    Widget opt(String key, String label, String tip) => SwitchListTile(
          value: _o[key] == true,
          onChanged: _running || _done ? null : (v) => setState(() => _o[key] = v),
          title: Text(label),
          subtitle: Text(tip, style: TextStyle(fontSize: 12, color: nx.muted)),
        );
    return NxPage(
      title: 'Delete ${ids.length == 1 ? one : plural(ids.length, one, many)}',
      body: Column(children: [
        Expanded(
          child: ListView(children: [
            Note(_subtitle, padding: const EdgeInsets.fromLTRB(16, 12, 16, 4)),
            if (_o.containsKey('force')) opt('force', 'Force: also unmerged ones (-D)', 'Without it, branches with commits that are on no other branch are skipped'),
            if (_o.containsKey('local')) opt('local', 'Delete them here', 'git tag -d'),
            if (_o.containsKey('remote')) opt('remote', 'Also delete them on ${repo.defaultRemote}', 'git push --delete: for everyone who fetches from there'),
            for (final n in _notes) Note(n, warn: true, padding: const EdgeInsets.fromLTRB(16, 4, 16, 4)),
            const Divider(),
            for (final id in ids)
              Builder(builder: (context) {
                final res = _results[id];
                final a = _applies(id);
                final w = _warn(id);
                final IconData icon;
                final Color color;
                String sub;
                if (res != null) {
                  final ok = res['ok'] == true;
                  icon = ok ? Icons.check_circle : Icons.error;
                  color = ok ? nx.good : nx.bad;
                  sub = ok ? (str(res['detail']).isEmpty ? 'done' : str(res['detail'])) : str(res['error']);
                } else if (a != true) {
                  icon = Icons.remove_circle_outline;
                  color = nx.muted;
                  sub = 'skipped: $a';
                } else {
                  icon = w == null ? Icons.delete_outline : Icons.warning_amber;
                  color = w == null ? nx.text2 : nx.warn;
                  final d = _detail(id);
                  sub = [if (d.isNotEmpty) d, ?w].join(' · ');
                }
                return ListTile(
                  dense: true,
                  leading: Icon(icon, color: color),
                  title: Text(_name(id), overflow: TextOverflow.ellipsis),
                  subtitle: sub.isEmpty ? null : Text(sub, style: TextStyle(fontSize: 12, color: res == null && a == true && w == null ? nx.muted : color)),
                );
              }),
          ]),
        ),
        Material(
          color: nx.panel2,
          child: SafeArea(
            top: false,
            child: Padding(
              padding: const EdgeInsets.fromLTRB(16, 8, 12, 8),
              child: Row(children: [
                Expanded(
                  child: Text(
                    _done ? '${_results.values.where((r) => r['ok'] == true).length} of ${_results.length} deleted' : (_running ? 'Deleting… ${_results.length} of $applying' : '$applying of ${ids.length} will be deleted'),
                    style: const TextStyle(fontWeight: FontWeight.w600),
                  ),
                ),
                if (_running) TextButton(onPressed: () => setState(() => _cancel = true), child: const Text('Cancel')),
                if (_done)
                  FilledButton(onPressed: () => Navigator.maybePop(context), child: const Text('Close'))
                else
                  FilledButton(
                    style: FilledButton.styleFrom(backgroundColor: nx.bad),
                    onPressed: _running || applying == 0 ? null : _run,
                    child: const Text('Delete'),
                  ),
              ]),
            ),
          ),
        ),
      ]),
    );
  }
}
