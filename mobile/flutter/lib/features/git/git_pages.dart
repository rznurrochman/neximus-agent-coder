// The pages a repository opens (the web's panel and overlays of web/js/gitk/view.js): a commit, a file's diff (stage
// hunks or lines), its history and blame, the conflict editor, a pull request, the interactive rebase.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';
import 'git_actions.dart';
import 'git_models.dart';

void _push(BuildContext context, Widget page) => Navigator.of(context).push(MaterialPageRoute(builder: (_) => page));

// ---------------------------------------------------------------- a commit (or a stash)

class CommitPage extends StatefulWidget {
  const CommitPage({super.key, required this.repo, required this.sha});
  final GitRepo repo;
  final String sha;
  @override
  State<CommitPage> createState() => _CommitPageState();
}

class _CommitPageState extends State<CommitPage> {
  GitRepo get repo => widget.repo;

  @override
  Widget build(BuildContext context) {
    final stash = repo.stashOf(widget.sha);
    return AsyncView<Map<String, dynamic>>(
      load: () async => asMap(await repo.get('/commit', {'sha': widget.sha})),
      builder: (context, d, reload) => _page(context, d, stash),
    ).let((body) => NxPage(
          title: stash != null ? str(stash['ref']) : 'Commit ${short(widget.sha)}',
          actions: [
            if (stash != null) ...[
              PageAction(Icons.unarchive_outlined, 'Apply', () => stashAct(context, repo, 'apply', str(stash['ref']))),
              PageAction(Icons.move_up, 'Pop', () async {
                await stashAct(context, repo, 'pop', str(stash['ref']));
                if (context.mounted) Navigator.maybePop(context);
              }),
              PageAction(Icons.delete_outline, 'Delete', () => stashAct(context, repo, 'drop', str(stash['ref']))),
            ] else
              PageAction(Icons.more_vert, 'Actions', () => commitMenu(context, repo, widget.sha), primary: true),
            PageAction(Icons.copy, 'Copy the full SHA', () => copyText(context, widget.sha)),
          ],
          body: body,
        ));
  }

  Widget _page(BuildContext context, Map<String, dynamic> d, Map<String, dynamic>? stash) {
    final nx = Nx.of(context);
    final message = str(d['message']);
    final lines = message.split('\n');
    final subject = lines.first;
    final body = lines.skip(1).join('\n').trim();
    final files = asList(d['files']).map(asMap).toList();
    final adds = files.fold<int>(0, (n, f) => n + intOf(f['add']));
    final dels = files.fold<int>(0, (n, f) => n + intOf(f['del']));
    final parents = asList(d['parents']).map(str).toList();
    final showCommitter = str(d['committer']).isNotEmpty && (d['committer'] != d['author'] || (intOf(d['committerDate']) - intOf(d['date'])).abs() > 60);
    return ListView(padding: EdgeInsets.symmetric(vertical: pagePadding(context) / 2), children: [
      MaxWidth(
        child: Section(children: [
          SelectableText(subject, style: const TextStyle(fontSize: 17, fontWeight: FontWeight.w600)),
          if (body.isNotEmpty) ...[const Gap(8), SelectableText(body, style: TextStyle(color: nx.text2, fontFamily: mono, fontSize: 12.5))],
          const Gap(12),
          Row(children: [
            GitAvatar(name: str(d['author']), email: str(d['email']), size: 36),
            const Gap.h(10),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(str(d['author']), style: const TextStyle(fontWeight: FontWeight.w600)),
                Text('authored ${fullDate(d['date'])}', style: TextStyle(color: nx.muted, fontSize: 12)),
                if (showCommitter) Text('committed by ${d['committer']} · ${fullDate(d['committerDate'])}', style: TextStyle(color: nx.muted, fontSize: 12)),
              ]),
            ),
          ]),
          const Gap(10),
          Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 6, children: [
            Text(parents.isEmpty ? 'root commit' : (parents.length > 1 ? 'parents:' : 'parent:'), style: TextStyle(color: nx.muted)),
            for (final p in parents) ActionChip(label: Text(short(p), style: const TextStyle(fontFamily: mono)), onPressed: () => _push(context, CommitPage(repo: repo, sha: p))),
          ]),
        ]),
      ),
      MaxWidth(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(16, 8, 16, 4),
          child: Row(children: [
            Text(plural(files.length, 'file'), style: const TextStyle(fontWeight: FontWeight.w600)),
            const Gap.h(10),
            Text('+$adds', style: TextStyle(color: nx.good)),
            const Gap.h(6),
            Text('−$dels', style: TextStyle(color: nx.bad)),
          ]),
        ),
      ),
      for (final f in files)
        MaxWidth(
          child: ListTile(
            dense: true,
            minTileHeight: 44,
            leading: LetterChip(str(f['status'])),
            title: Text(str(f['path']), maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontSize: 13.5)),
            subtitle: str(f['from']).isEmpty ? null : Text('from ${f['from']}', style: TextStyle(color: nx.muted, fontSize: 12)),
            trailing: f['add'] == null
                ? null
                : Text.rich(TextSpan(children: [
                    TextSpan(text: '+${f['add']} ', style: TextStyle(color: nx.good)),
                    TextSpan(text: '−${f['del']}', style: TextStyle(color: nx.bad)),
                  ]), style: const TextStyle(fontSize: 12)),
            onTap: () => openDiff(context, repo, path: str(f['path']), from: str(f['from']), sha: str(d['sha'])),
            onLongPress: () => fileMenu(context, repo, path: str(f['path']), from: str(f['from']), sha: str(d['sha'])),
          ),
        ),
      const Gap(24),
    ]);
  }
}

extension _Let<T> on T {
  R let<R>(R Function(T it) f) => f(this);
}

// ---------------------------------------------------------------- a file's diff

class DiffPage extends StatefulWidget {
  const DiffPage({super.key, required this.repo, required this.path, this.from = '', this.sha = '', this.staged = false});
  final GitRepo repo;
  final String path, from, sha;
  final bool staged;
  @override
  State<DiffPage> createState() => _DiffPageState();
}

class _DiffPageState extends State<DiffPage> {
  late bool _staged = widget.staged;
  bool _full = false;
  static bool _split = false;
  Map<String, dynamic>? _data;
  ParsedDiff? _d;
  Object? _error;
  Map<int, Set<int>> _sel = {};
  (int, int)? _last;

  GitRepo get repo => widget.repo;
  bool get _wip => widget.sha.isEmpty;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final q = <String, dynamic>{'path': widget.path, 'context': _full ? '100000' : '3'};
      if (widget.from.isNotEmpty) q['from'] = widget.from;
      if (widget.sha.isNotEmpty) q['sha'] = widget.sha;
      if (_staged) q['staged'] = '1';
      final data = asMap(await repo.get('/diff', q));
      if (!mounted) return;
      final d = parseDiff(str(data['diff']));
      if (d.hunks.isEmpty && data['binary'] != true && _wip) {
        // nothing left on this side (all staged / unstaged)
        Navigator.maybePop(context);
        return;
      }
      setState(() {
        _data = data;
        _d = d;
        _sel = {};
        _last = null;
        _error = null;
      });
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  int get _selected => _sel.values.fold(0, (n, s) => n + s.length);

  Future<void> _apply(String mode, Map<int, Set<int>> selection) async {
    final patch = buildPatch(_d!, selection, mode != 'stage');
    if (patch.isEmpty) return;
    if (mode == 'discard' && !await confirm(context, 'Discard these changes?', message: 'The chosen lines go back to how they are in the index. This cannot be undone.', ok: 'Discard', danger: true)) return;
    if (!mounted) return;
    final r = await repo.act(context, 'patch', {'patch': patch, 'mode': mode}, '', true);
    if (r != null) await _load();
  }

  Future<void> _fileAct(String kind) async {
    if (!await fileAction(context, repo, kind, widget.path) || !mounted) return;
    final f = repo.files.where((x) => x['path'] == widget.path).firstOrNull;
    if (f == null) {
      Navigator.maybePop(context);
      return;
    }
    if (kind == 'stage' && f['untracked'] != true && str(f['index']) != '.') {
      _staged = true;
    } else if (kind == 'unstage' && (f['untracked'] == true || str(f['worktree']) != '.')) {
      _staged = false;
    }
    await _load();
  }

  void _pick(int h, int l, {bool range = false}) {
    final set = _sel.putIfAbsent(h, () => <int>{});
    if (range && _last != null && _last!.$1 == h) {
      final a = _last!.$2 < l ? _last!.$2 : l;
      final b = _last!.$2 < l ? l : _last!.$2;
      final lines = _d!.hunks[h].lines;
      for (var i = a; i <= b; i++) {
        if (lines[i].t == '+' || lines[i].t == '-') set.add(i);
      }
    } else if (!set.remove(l)) {
      set.add(l);
    }
    setState(() => _last = (h, l));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final (dir, base) = splitPath(widget.path);
    final wide = MediaQuery.sizeOf(context).width >= 840;
    final split = wide && _split;
    final d = _d;
    final canPart = _wip && d != null && d.partial;
    final where = widget.sha.isNotEmpty ? 'in ${short(widget.sha)}' : (_staged ? 'staged changes' : (_data?['untracked'] == true ? 'new file (not tracked yet)' : 'unstaged changes'));
    return NxPage(
      title: base,
      subtitle: '$dir${dir.isEmpty ? '' : ' · '}$where${widget.from.isNotEmpty ? ' · renamed from ${widget.from}' : ''}',
      actions: [
        if (_wip && _staged) PageAction(Icons.remove_circle_outline, 'Unstage file', () => _fileAct('unstage'), primary: true),
        if (_wip && !_staged) PageAction(Icons.add_circle_outline, 'Stage file', () => _fileAct('stage'), primary: true),
        if (_wip && !_staged) PageAction(Icons.undo, 'Discard file', () => _fileAct('discard')),
        if (wide) PageAction(split ? Icons.view_agenda_outlined : Icons.vertical_split_outlined, split ? 'Unified' : 'Split (side by side)', () => setState(() => _split = !_split)),
        PageAction(_full ? Icons.unfold_less : Icons.unfold_more, _full ? 'Changes only' : 'Full file', () {
          setState(() => _full = !_full);
          _load();
        }),
        PageAction(Icons.history, 'History', () => _push(context, HistoryPage(repo: repo, path: widget.path))),
        PageAction(Icons.person_search_outlined, 'Blame', () => _push(context, BlamePage(repo: repo, path: widget.path, rev: widget.sha))),
        if (widget.sha.isNotEmpty) PageAction(Icons.commit, 'Open the commit', () => _push(context, CommitPage(repo: repo, sha: widget.sha))),
      ],
      body: _error != null && d == null
          ? ErrorView(error: _error!, onRetry: _load)
          : d == null
              ? const LoadingView()
              : Column(children: [
                  if (_data?['cut'] == true) const Note('The diff is long: only the first part is shown.', warn: true),
                  Expanded(child: DiffBody(diff: d, split: split, selected: _sel, selectable: canPart, onPick: _pick, hunkActions: canPart ? _hunkButtons : null)),
                  if (canPart && _selected > 0)
                    Material(
                      color: nx.panel2,
                      child: SafeArea(
                        top: false,
                        child: Padding(
                          padding: const EdgeInsets.fromLTRB(12, 6, 8, 6),
                          child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 8, runSpacing: 4, children: [
                            Text('${plural(_selected, 'line')} selected', style: const TextStyle(fontWeight: FontWeight.w600)),
                            if (_staged)
                              FilledButton(onPressed: () => _apply('unstage', _sel), child: const Text('Unstage lines'))
                            else ...[
                              TextButton(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: () => _apply('discard', _sel), child: const Text('Discard lines')),
                              FilledButton(onPressed: () => _apply('stage', _sel), child: const Text('Stage lines')),
                            ],
                            TextButton(onPressed: () => setState(() => _sel = {}), child: const Text('Clear')),
                          ]),
                        ),
                      ),
                    ),
                ]),
    );
  }

  List<Widget> _hunkButtons(int hi) {
    final nx = Nx.of(context);
    return _staged
        ? [TextButton(onPressed: () => _apply('unstage', hunkSelection(_d!, hi)), child: const Text('Unstage hunk'))]
        : [
            TextButton(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: () => _apply('discard', hunkSelection(_d!, hi)), child: const Text('Discard hunk')),
            TextButton(onPressed: () => _apply('stage', hunkSelection(_d!, hi)), child: const Text('Stage hunk')),
          ];
  }
}

/// A parsed diff: one column (unified) or two (split: removed lines left, added right), lazily built.
class DiffBody extends StatelessWidget {
  const DiffBody({super.key, required this.diff, this.split = false, this.selected = const {}, this.selectable = false, this.onPick, this.hunkActions});
  final ParsedDiff diff;
  final bool split, selectable;
  final Map<int, Set<int>> selected;
  final void Function(int hunk, int line, {bool range})? onPick;
  final List<Widget> Function(int hunk)? hunkActions;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (diff.binary) return const EmptyState(icon: Icons.insert_drive_file_outlined, title: 'Binary file', message: 'No text to compare.');
    if (diff.hunks.isEmpty) return const EmptyState(icon: Icons.check, title: 'No changes in the content', message: 'Only the mode changed, or the file is empty.');
    // (hunk, line or -1 for the header, or for split: the pair index)
    final items = <(int, int, DLine?, DLine?)>[];
    for (var h = 0; h < diff.hunks.length; h++) {
      items.add((h, -1, null, null));
      final lines = diff.hunks[h].lines;
      if (!split) {
        for (var i = 0; i < lines.length; i++) {
          items.add((h, i, lines[i], null));
        }
      } else {
        var dels = <DLine>[], adds = <DLine>[];
        void flush() {
          final n = dels.length > adds.length ? dels.length : adds.length;
          for (var i = 0; i < n; i++) {
            items.add((h, -2, i < dels.length ? dels[i] : null, i < adds.length ? adds[i] : null));
          }
          dels = [];
          adds = [];
        }

        for (final l in lines) {
          if (l.t == '-') {
            dels.add(l);
          } else if (l.t == '+') {
            adds.add(l);
          } else if (l.t == ' ') {
            flush();
            items.add((h, -2, l, l));
          }
        }
        flush();
      }
    }
    const textStyle = TextStyle(fontFamily: mono, fontSize: 12, height: 1.35);
    Color? bg(String t) => t == '+' ? nx.good.withValues(alpha: 0.12) : (t == '-' ? nx.bad.withValues(alpha: 0.12) : null);
    Widget num(int? v, double w) => SizedBox(width: w, child: Text(v == null ? '' : '$v', textAlign: TextAlign.right, style: textStyle.copyWith(color: nx.muted, fontSize: 11)));
    return ListView.builder(
      itemCount: items.length,
      itemBuilder: (context, i) {
        final (h, l, a, b) = items[i];
        if (l == -1) {
          final hunk = diff.hunks[h];
          return Container(
            color: nx.accentSoft,
            padding: const EdgeInsets.fromLTRB(10, 4, 4, 4),
            child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 8, children: [
              Text(hunk.head.replaceFirst(RegExp(r'^(@@[^@]*@@).*$'), r'$1'), style: textStyle.copyWith(color: nx.accent2)),
              if (hunk.context.isNotEmpty) Text(hunk.context, style: textStyle.copyWith(color: nx.muted), overflow: TextOverflow.ellipsis),
              ...?hunkActions?.call(h),
            ]),
          );
        }
        if (l == -2) {
          Widget cell(DLine? x, bool old) {
            if (x == null) return Container(color: nx.panel2.withValues(alpha: 0.5));
            final t = x.t;
            return Container(
              color: bg(t),
              padding: const EdgeInsets.symmetric(vertical: 1),
              child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                num(old ? x.o : x.n, 40),
                const Gap.h(8),
                Expanded(child: Text(x.s.isEmpty ? ' ' : x.s, style: textStyle.copyWith(color: nx.text))),
              ]),
            );
          }

          return IntrinsicHeight(
            child: Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Expanded(child: cell(a, true)),
              VerticalDivider(width: 1, color: nx.line),
              Expanded(child: cell(b, false)),
            ]),
          );
        }
        final x = a!;
        if (x.t == '\\') {
          return Padding(padding: const EdgeInsets.fromLTRB(94, 1, 8, 1), child: Text(x.s, style: textStyle.copyWith(color: nx.muted, fontStyle: FontStyle.italic)));
        }
        final pickable = selectable && x.t != ' ';
        final on = selected[h]?.contains(l) == true;
        final row = Container(
          color: on ? nx.accent.withValues(alpha: 0.28) : bg(x.t),
          padding: const EdgeInsets.symmetric(vertical: 1),
          child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
            num(x.o, 36),
            num(x.n, 40),
            SizedBox(width: 18, child: Text(x.t == '-' ? '−' : x.t, textAlign: TextAlign.center, style: textStyle.copyWith(color: x.t == '+' ? nx.good : (x.t == '-' ? nx.bad : nx.muted)))),
            Expanded(child: Text(x.s.isEmpty ? ' ' : x.s, style: textStyle.copyWith(color: nx.text))),
          ]),
        );
        if (!pickable || onPick == null) return row;
        return InkWell(onTap: () => onPick!(h, l), onLongPress: () => onPick!(h, l, range: true), child: row);
      },
    );
  }
}

// ---------------------------------------------------------------- history and blame

class HistoryPage extends StatelessWidget {
  const HistoryPage({super.key, required this.repo, required this.path});
  final GitRepo repo;
  final String path;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return NxPage(
      title: 'History',
      subtitle: path,
      actions: [PageAction(Icons.person_search_outlined, 'Blame', () => _push(context, BlamePage(repo: repo, path: path)))],
      body: AsyncView<List<Map<String, dynamic>>>(
        load: () async => asList(asMap(await repo.get('/history', {'path': path}))['commits']).map(asMap).toList(),
        isEmpty: (l) => l.isEmpty,
        empty: const EmptyState(icon: Icons.history, title: 'No commits touch this file'),
        builder: (context, list, _) => ListView.builder(
          itemCount: list.length,
          itemBuilder: (context, i) {
            final c = list[i];
            final p = str(c['path']);
            return ListTile(
              leading: GitAvatar(name: str(c['author']), email: str(c['email'])),
              title: Text(str(c['subject']), maxLines: 2, overflow: TextOverflow.ellipsis),
              subtitle: Text('${c['author']} · ${ago(c['date'])} · ${short(c['sha'])}${p != path ? ' · as $p' : ''}', style: TextStyle(fontSize: 12, color: nx.muted)),
              trailing: LetterChip(str(c['status'])),
              onTap: () => _push(context, DiffPage(repo: repo, path: p, from: str(c['from']), sha: str(c['sha']))),
              onLongPress: () => _push(context, CommitPage(repo: repo, sha: str(c['sha']))),
            );
          },
        ),
      ),
    );
  }
}

class BlamePage extends StatelessWidget {
  const BlamePage({super.key, required this.repo, required this.path, this.rev = ''});
  final GitRepo repo;
  final String path, rev;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return NxPage(
      title: 'Blame',
      subtitle: '$path${rev.isEmpty ? '' : ' at ${short(rev)}'}',
      actions: [PageAction(Icons.history, 'History', () => _push(context, HistoryPage(repo: repo, path: path)))],
      body: AsyncView<Map<String, dynamic>>(
        load: () async => asMap(await repo.get('/blame', {'path': path, 'rev': ?(rev.isEmpty ? null : rev)})),
        builder: (context, data, _) {
          final commits = asMap(data['commits']);
          final lines = asList(data['lines']).map(asMap).toList();
          final dates = commits.values.map((c) => intOf(asMap(c)['date'])).toList();
          final oldest = dates.isEmpty ? 0 : dates.reduce((a, b) => a < b ? a : b);
          final newest = dates.isEmpty ? 0 : dates.reduce((a, b) => a > b ? a : b);
          const style = TextStyle(fontFamily: mono, fontSize: 12, height: 1.35);
          return ListView.builder(
            itemCount: lines.length,
            itemBuilder: (context, i) {
              final l = lines[i];
              final sha = str(l['sha']);
              final c = asMap(commits[sha]);
              final first = i == 0 || lines[i - 1]['sha'] != sha;
              final age = newest > oldest ? (intOf(c['date']) - oldest) / (newest - oldest) : 1.0;
              final line = Container(
                decoration: BoxDecoration(border: Border(left: BorderSide(width: 4, color: nx.accent.withValues(alpha: 0.15 + 0.85 * age)))),
                padding: const EdgeInsets.symmetric(vertical: 1),
                child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  SizedBox(width: 44, child: Text('${l['line']}', textAlign: TextAlign.right, style: style.copyWith(color: nx.muted, fontSize: 11))),
                  const Gap.h(8),
                  Expanded(child: Text(str(l['text']).isEmpty ? ' ' : str(l['text']), style: style.copyWith(color: nx.text))),
                ]),
              );
              if (!first) return line;
              return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                InkWell(
                  onTap: () => _push(context, CommitPage(repo: repo, sha: sha)),
                  child: Container(
                    color: nx.panel2,
                    padding: const EdgeInsets.fromLTRB(10, 6, 10, 6),
                    child: Text('${short(sha)}  ${c['author']} · ${ago(c['date'])} · ${c['summary']}', maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 12, color: nx.text2)),
                  ),
                ),
                line,
              ]);
            },
          );
        },
      ),
    );
  }
}

// ---------------------------------------------------------------- conflicts

class ConflictPage extends StatefulWidget {
  const ConflictPage({super.key, required this.repo, required this.path});
  final GitRepo repo;
  final String path;
  @override
  State<ConflictPage> createState() => _ConflictPageState();
}

class _ConflictPageState extends State<ConflictPage> {
  Map<String, dynamic>? _data;
  List<CPart> _parts = [];
  List<Set<String>> _choices = [];
  bool _manual = false;
  Object? _error;
  final _out = TextEditingController();

  GitRepo get repo => widget.repo;
  List<CPart> get _blocks => _parts.where((p) => !p.isText).toList();

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _out.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final d = asMap(await repo.get('/conflict', {'path': widget.path}));
      if (!mounted) return;
      setState(() {
        _data = d;
        _parts = d['working'] == null ? [] : parseConflicts(str(d['working']));
        _choices = List.generate(_blocks.length, (_) => <String>{});
        _manual = false;
        _out.text = resolveConflicts(_parts, _choices);
      });
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  void _toggle(int i, String side) {
    setState(() {
      if (!_choices[i].remove(side)) _choices[i].add(side);
      _manual = false;
      _out.text = resolveConflicts(_parts, _choices);
    });
  }

  void _all(String side) {
    setState(() {
      _choices = List.generate(_blocks.length, (_) => {side});
      _manual = false;
      _out.text = resolveConflicts(_parts, _choices);
    });
  }

  Future<void> _save() async {
    final content = _out.text;
    if (RegExp(r'^(<<<<<<<|>>>>>>>)( |$)', multiLine: true).hasMatch(content) &&
        !await confirm(context, 'Conflict markers left', message: 'The output still has conflict markers. Save it like this?', ok: 'Save anyway')) {
      return;
    }
    if (!mounted) return;
    final r = await repo.act(context, 'resolve', {'path': widget.path, 'content': content}, '${widget.path} resolved');
    if (r != null && mounted) Navigator.maybePop(context);
  }

  Future<void> _side(String side) async {
    if (side == 'delete' && !await confirm(context, 'Delete the file?', message: '${widget.path} is removed as the resolution.', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    final r = await repo.act(context, 'resolve', {'path': widget.path, 'side': side}, 'Resolved');
    if (r != null && mounted) Navigator.maybePop(context);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final d = _data;
    final blocks = _blocks;
    final done = _manual || _choices.every((c) => c.isNotEmpty);
    return NxPage(
      title: 'Resolve ${baseName(widget.path)}',
      subtitle: d == null ? widget.path : (blocks.isEmpty ? 'no conflict markers in the file' : plural(blocks.length, 'conflict')),
      actions: [
        if (blocks.isNotEmpty) ...[
          PageAction(Icons.save_outlined, 'Save & mark resolved', done ? _save : null, primary: true),
          PageAction(Icons.west, 'All ours', () => _all('ours')),
          PageAction(Icons.east, 'All theirs', () => _all('theirs')),
        ],
      ],
      body: _error != null
          ? ErrorView(error: _error!, onRetry: _load)
          : d == null
              ? const LoadingView()
              : blocks.isEmpty
                  ? ListView(padding: EdgeInsets.all(pagePadding(context)), children: [
                      const Text('This file has no conflict markers to merge line by line (it was deleted on one side, or it is binary). Choose which version to keep:'),
                      const Gap(16),
                      if (d['ours'] != null) OutlinedButton(onPressed: () => _side('ours'), child: const Text('Keep ours (current branch)')),
                      const Gap(8),
                      if (d['theirs'] != null) OutlinedButton(onPressed: () => _side('theirs'), child: const Text('Keep theirs (incoming)')),
                      const Gap(8),
                      FilledButton(style: FilledButton.styleFrom(backgroundColor: nx.bad), onPressed: () => _side('delete'), child: const Text('Delete the file')),
                    ])
                  : ListView(padding: const EdgeInsets.only(bottom: 24), children: [
                      for (var i = 0; i < blocks.length; i++) _block(nx, i, blocks[i]),
                      MaxWidth(
                        child: Section(title: 'Output', trailing: Text(_manual ? 'edited by hand' : 'tick a side for each conflict, or edit', style: TextStyle(color: nx.muted, fontSize: 12)), children: [
                          TextField(
                            controller: _out,
                            minLines: 8,
                            maxLines: 30,
                            autocorrect: false,
                            enableSuggestions: false,
                            style: const TextStyle(fontFamily: mono, fontSize: 12.5),
                            onChanged: (_) => setState(() => _manual = true),
                          ),
                          const Gap(10),
                          FilledButton(onPressed: done ? _save : null, child: const Text('Save & mark resolved')),
                        ]),
                      ),
                    ]),
    );
  }

  Widget _block(Nx nx, int i, CPart b) {
    Widget side(String which, String label, List<String> lines, Color c) {
      final on = _choices[i].contains(which);
      return InkWell(
        onTap: () => _toggle(i, which),
        child: Container(
          margin: const EdgeInsets.only(top: 6),
          decoration: BoxDecoration(color: c.withValues(alpha: on ? 0.16 : 0.05), borderRadius: BorderRadius.circular(8), border: Border.all(color: on ? c : nx.line)),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              Checkbox(value: on, onChanged: (_) => _toggle(i, which)),
              Expanded(child: Text(label, overflow: TextOverflow.ellipsis, style: TextStyle(fontWeight: FontWeight.w600, color: c))),
            ]),
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 0, 12, 10),
              child: Text(lines.isEmpty ? '(nothing)' : lines.join('\n'), style: TextStyle(fontFamily: mono, fontSize: 12, color: lines.isEmpty ? nx.muted : nx.text)),
            ),
          ]),
        ),
      );
    }

    return MaxWidth(
      child: Section(title: 'Conflict ${i + 1}', children: [
        side('ours', 'A · ours (${b.oursLabel.isEmpty ? 'HEAD' : b.oursLabel})', b.ours, nx.accent2),
        side('theirs', 'B · theirs (${b.theirsLabel.isEmpty ? 'incoming' : b.theirsLabel})', b.theirs, nx.good),
      ]),
    );
  }
}

// ---------------------------------------------------------------- a pull request

class PullPage extends StatelessWidget {
  const PullPage({super.key, required this.repo, required this.number});
  final GitRepo repo;
  final int number;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return AsyncView<Map<String, dynamic>>(
      load: () async => asMap(await repo.get('/pulls/$number')),
      builder: (context, pr, _) {
        final same = str(pr['headRepo']).isNotEmpty && pr['headRepo'] == pr['baseRepo'];
        final checks = asList(pr['checks']).map(asMap).toList();
        final reviews = asList(pr['reviews']).map(asMap).toList();
        Widget stat(String t, [Color? c]) => Text(t, style: TextStyle(color: c ?? nx.text2, fontSize: 13));
        return ListView(padding: const EdgeInsets.only(bottom: 24), children: [
          MaxWidth(
            child: Section(children: [
              Text('#${pr['number']} ${pr['title']}', style: const TextStyle(fontSize: 17, fontWeight: FontWeight.w600)),
              const Gap(6),
              Text('${pr['user']} wants to merge ${pr['head']} into ${pr['base']}', style: TextStyle(color: nx.text2)),
              const Gap(10),
              Wrap(spacing: 10, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
                StatusChip(pr['draft'] == true ? 'Draft' : str(pr['state']), color: pr['draft'] == true ? nx.muted : null),
                stat(plural(intOf(pr['commits']), 'commit')),
                stat(plural(intOf(pr['changedFiles']), 'file')),
                stat('+${pr['additions']}', nx.good),
                stat('−${pr['deletions']}', nx.bad),
                if (str(pr['mergeableState']).isNotEmpty) stat('mergeable: ${pr['mergeableState']}', nx.muted),
              ]),
              const Gap(12),
              Wrap(spacing: 8, runSpacing: 8, children: [
                FilledButton.icon(
                  icon: const Icon(Icons.output),
                  label: const Text('Check out'),
                  onPressed: () => repo.act(context, 'checkout-pr', {'remote': str(repo.pulls?['remote']).isEmpty ? repo.defaultRemote : repo.pulls!['remote'], 'number': pr['number'], 'head': pr['head'], 'sameRepo': same}),
                ),
                OutlinedButton.icon(icon: const Icon(Icons.open_in_new), label: const Text('Open on GitHub'), onPressed: () => openLink(context, str(pr['url']))),
              ]),
            ]),
          ),
          MaxWidth(child: Section(title: 'Description', children: [SelectableText(str(pr['body']).isEmpty ? 'No description.' : str(pr['body']))])),
          MaxWidth(
            child: Section(title: 'Checks', children: [
              if (checks.isEmpty) Text('No checks.', style: TextStyle(color: nx.muted)),
              for (final c in checks)
                Builder(builder: (context) {
                  final st = c['status'] != 'completed'
                      ? 'pending'
                      : c['conclusion'] == 'success'
                          ? 'ok'
                          : (c['conclusion'] == 'skipped' || c['conclusion'] == 'neutral')
                              ? 'skip'
                              : 'fail';
                  final color = st == 'ok' ? nx.good : (st == 'fail' ? nx.bad : (st == 'pending' ? nx.warn : nx.muted));
                  return ListTile(
                    dense: true,
                    contentPadding: EdgeInsets.zero,
                    leading: Icon(st == 'ok' ? Icons.check_circle : (st == 'fail' ? Icons.cancel : (st == 'pending' ? Icons.pending : Icons.remove_circle_outline)), color: color, size: 20),
                    title: Text(str(c['name'])),
                    trailing: Text(str(c['conclusion']).isEmpty ? str(c['status']) : str(c['conclusion']), style: TextStyle(color: nx.muted, fontSize: 12)),
                    onTap: str(c['url']).isEmpty ? null : () => openLink(context, str(c['url'])),
                  );
                }),
            ]),
          ),
          MaxWidth(
            child: Section(title: 'Reviews', children: [
              if (reviews.isEmpty) Text('No reviews yet.', style: TextStyle(color: nx.muted)),
              for (final r in reviews) KV(str(r['user']), str(r['state']).toLowerCase().replaceAll('_', ' ')),
            ]),
          ),
        ]);
      },
    ).let((body) => NxPage(title: 'Pull request #$number', body: body));
  }
}

// ---------------------------------------------------------------- interactive rebase

class _Step {
  _Step(this.sha, this.subject) : message = TextEditingController(text: subject);
  final String sha, subject;
  String action = 'pick';
  final TextEditingController message;
}

class RebasePage extends StatefulWidget {
  const RebasePage({super.key, required this.repo, required this.sha});
  final GitRepo repo;
  final String sha;
  @override
  State<RebasePage> createState() => _RebasePageState();
}

class _RebasePageState extends State<RebasePage> {
  static const actions = ['pick', 'reword', 'squash', 'fixup', 'drop'];
  Map<String, dynamic>? _data;
  List<_Step> _steps = [];
  Object? _error;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    for (final s in _steps) {
      s.message.dispose();
    }
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final d = asMap(await widget.repo.get('/rebase-list', {'sha': widget.sha}));
      if (!mounted) return;
      setState(() {
        _data = d;
        _steps = asList(d['commits']).map(asMap).map((c) => _Step(str(c['sha']), str(c['subject']))).toList();
      });
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  void _fixFirst() {
    if (_steps.isNotEmpty && (_steps.first.action == 'squash' || _steps.first.action == 'fixup')) _steps.first.action = 'pick';
  }

  Future<void> _start() async {
    if (_steps.every((s) => s.action == 'drop')) return toast(context, 'Keep at least one commit.', error: true);
    setState(() => _busy = true);
    try {
      final r = asMap(await widget.repo.post('/rebase-interactive', {
        'base': _data?['base'],
        'steps': [
          for (final s in _steps) {'sha': s.sha, 'action': s.action, if (s.action == 'reword') 'message': s.message.text}
        ],
      }));
      if (!mounted) return;
      toast(context, r['conflicts'] == true ? 'The rebase stopped for conflicts: resolve them, then Continue.' : 'Rebase done', error: r['conflicts'] == true);
      await widget.repo.refresh(log: true);
      if (mounted) Navigator.maybePop(context);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return NxPage(
      title: 'Interactive rebase',
      subtitle: _data == null ? null : plural(_steps.length, 'commit'),
      actions: [PageAction(Icons.play_arrow, 'Start rebase', _busy || _data == null ? null : _start, primary: true)],
      body: _error != null
          ? ErrorView(error: _error!, onRetry: _load)
          : _data == null
              ? const LoadingView()
              : Column(children: [
                  const Note('Oldest at the top; they are replayed from top to bottom. Drag to reorder. squash joins a commit into the one above (both messages), fixup too but keeps only the message above, reword changes the message, drop leaves the commit out.'),
                  if (_data!['merges'] == true) const Note('There are merge commits in this range: a rebase flattens them (their changes are kept as normal commits).', warn: true),
                  Expanded(
                    child: ReorderableListView.builder(
                      buildDefaultDragHandles: false,
                      itemCount: _steps.length,
                      onReorderItem: (a, b) => setState(() {
                        _steps.insert(b, _steps.removeAt(a));
                        _fixFirst();
                      }),
                      itemBuilder: (context, i) {
                        final s = _steps[i];
                        return Material(
                          key: ObjectKey(s),
                          color: Colors.transparent,
                          child: Padding(
                            padding: const EdgeInsets.fromLTRB(4, 4, 12, 4),
                            child: Row(children: [
                              ReorderableDragStartListener(index: i, child: const Padding(padding: EdgeInsets.all(10), child: Icon(Icons.drag_indicator))),
                              DropdownButton<String>(
                                value: s.action,
                                underline: const SizedBox.shrink(),
                                items: [for (final a in actions) DropdownMenuItem(value: a, child: Text(a))],
                                onChanged: (v) {
                                  if (v == null) return;
                                  if (i == 0 && (v == 'squash' || v == 'fixup')) {
                                    toast(context, 'The first commit has nothing above it to join into.', error: true);
                                    return;
                                  }
                                  setState(() => s.action = v);
                                },
                              ),
                              const Gap.h(8),
                              Text(short(s.sha), style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.muted)),
                              const Gap.h(8),
                              Expanded(
                                child: s.action == 'reword'
                                    ? TextField(controller: s.message, decoration: const InputDecoration(isDense: true))
                                    : Text(s.subject,
                                        maxLines: 2,
                                        overflow: TextOverflow.ellipsis,
                                        style: TextStyle(decoration: s.action == 'drop' ? TextDecoration.lineThrough : null, color: s.action == 'drop' ? nx.muted : nx.text)),
                              ),
                            ]),
                          ),
                        );
                      },
                    ),
                  ),
                  const Note('The commits get new SHAs. If they were pushed, the branch needs a force push afterwards. Uncommitted changes are stashed and put back automatically.'),
                  SafeArea(
                    top: false,
                    child: Padding(
                      padding: const EdgeInsets.fromLTRB(12, 0, 12, 10),
                      child: SizedBox(width: double.infinity, child: FilledButton(onPressed: _busy ? null : _start, child: const Text('Start rebase'))),
                    ),
                  ),
                ]),
    );
  }
}
