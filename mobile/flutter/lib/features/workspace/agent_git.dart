// The Git tab of an agent (web/js/git.js on /api/agents/:id/git…): branch, upstream, ahead / behind, the last
// commit, the changed files (tick the ones to commit, tap one for its diff), commit, fetch, pull (fast-forward,
// merge or rebase), push, and git init for a folder that is not a repository yet.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'agent_review.dart' show DiffBlock;
import 'agent_transfer.dart';
import 'ws_data.dart';

class AgentGitTab extends StatefulWidget {
  const AgentGitTab({super.key, required this.id});
  final String id;
  @override
  State<AgentGitTab> createState() => _AgentGitTabState();
}

class _AgentGitTabState extends State<AgentGitTab> {
  Json? _st;
  Object? _error;
  bool _loading = true;
  String? _busy;
  String _output = '';
  final Set<String> _ticked = {};
  bool _allTicked = true;
  final _msg = TextEditingController();

  String get _base => '/api/agents/${enc(widget.id)}/git';

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _msg.dispose();
    super.dispose();
  }

  void _apply(Json st) {
    _st = st;
    final paths = asList(st['files']).map((f) => str(f['path'])).toSet();
    if (_allTicked) {
      _ticked
        ..clear()
        ..addAll(paths);
    } else {
      _ticked.removeWhere((p) => !paths.contains(p));
    }
  }

  Future<void> _load() async {
    try {
      final st = asMap(await withSudo(context, () => apiOf(context).get(_base)));
      if (!mounted) return;
      setState(() {
        _apply(st);
        _error = null;
        _loading = false;
      });
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = e;
          _loading = false;
        });
      }
    }
  }

  /// A git command (commit, push, pull, fetch, init): its output, then the status after it.
  Future<void> _do(String what, String path, [Object? body]) async {
    setState(() => _busy = what);
    final r = await run(context, () => withSudo(context, () => apiOf(context).post('$_base$path', body)));
    if (!mounted) return;
    setState(() {
      _busy = null;
      if (r != null) {
        final m = asMap(r);
        _output = str(m['output']).trim();
        if (m['status'] is Map) _apply(asMap(m['status']));
      }
    });
  }

  Future<void> _commit() async {
    final message = _msg.text.trim();
    if (message.isEmpty) {
      toast(context, 'Write a commit message.');
      return;
    }
    final files = asList(_st?['files']).map((f) => str(f['path'])).toList();
    if (_ticked.isEmpty) {
      toast(context, 'Tick the files to commit.');
      return;
    }
    final all = _ticked.length == files.length && intOf(_st?['more']) == 0;
    await _do('commit', '/commit', {'message': message, if (!all) 'files': _ticked.toList()});
    if (_output.isNotEmpty && mounted) {
      _msg.clear();
      _allTicked = true;
      _load();
    }
  }

  Future<void> _pull() async {
    final mode = await showModalBottomSheet<String>(
      context: context,
      showDragHandle: true,
      useSafeArea: true,
      builder: (ctx) => SafeArea(
        child: Column(mainAxisSize: MainAxisSize.min, children: [
          ListTile(leading: const Icon(Icons.fast_forward), title: const Text('Fast-forward only'), subtitle: const Text('Safe: refuses when the branches went apart'), onTap: () => Navigator.pop(ctx, 'ff')),
          ListTile(leading: const Icon(Icons.call_merge), title: const Text('Merge'), onTap: () => Navigator.pop(ctx, 'merge')),
          ListTile(leading: const Icon(Icons.low_priority), title: const Text('Rebase'), onTap: () => Navigator.pop(ctx, 'rebase')),
        ]),
      ),
    );
    if (mode != null) _do('pull', '/pull', {'mode': mode});
  }

  void _diff(Json f) {
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => GitDiffPage(agentId: widget.id, path: str(f['path']))));
  }

  /// The two letters of git status (index, worktree) as a word.
  static (String, Color Function(Nx)) _kind(Json f) {
    if (f['conflict'] == true) return ('conflict', (nx) => nx.bad);
    if (f['untracked'] == true) return ('new', (nx) => nx.good);
    final i = str(f['index']), w = str(f['worktree']);
    final c = (w != '.' && w.isNotEmpty) ? w : i;
    return switch (c) {
      'A' => ('added', (nx) => nx.good),
      'D' => ('deleted', (nx) => nx.bad),
      'R' => ('renamed', (nx) => nx.accent2),
      'C' => ('copied', (nx) => nx.accent2),
      _ => ('modified', (nx) => nx.warn),
    };
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (_loading) return const LoadingView();
    final st = _st;
    if (st == null) return ErrorView(error: _error ?? 'No answer', onRetry: _load);
    final pad = pagePadding(context);
    if (st['repo'] != true) {
      return EmptyState(
        icon: Icons.merge_type,
        title: 'Not a git repository',
        message: 'This agent\'s folder is not in a git repository yet.',
        action: FilledButton.icon(onPressed: _busy != null ? null : () => _do('init', '/init'), icon: const Icon(Icons.add), label: const Text('git init')),
      );
    }
    final files = asList(st['files']);
    final last = st['lastCommit'] is Map ? asMap(st['lastCommit']) : null;
    final ahead = intOf(st['ahead']), behind = intOf(st['behind']);
    final more = intOf(st['more']);
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(padding: EdgeInsets.symmetric(vertical: 8, horizontal: pad - 12), children: [
        Section(
          title: st['branch'] == null ? 'Detached HEAD' : str(st['branch']),
          trailing: _busy != null ? const SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)) : null,
          children: [
            Wrap(spacing: 6, runSpacing: 6, children: [
              if (st['upstream'] != null) Pill('↔ ${st['upstream']}', icon: Icons.cloud_outlined),
              if (st['upstream'] == null && st['branch'] != null) Pill('not pushed yet', color: nx.warn),
              if (ahead > 0) Pill('$ahead to push', icon: Icons.arrow_upward, color: nx.accent2),
              if (behind > 0) Pill('$behind to pull', icon: Icons.arrow_downward, color: nx.warn),
              if (st['merging'] == true) Pill('merging', icon: Icons.warning_amber, color: nx.bad),
              if (files.isEmpty) Pill('clean', icon: Icons.check, color: nx.good),
            ]),
            if (last != null) ...[
              const Gap(8),
              Text('${last['subject']}', style: const TextStyle(fontWeight: FontWeight.w500), maxLines: 2, overflow: TextOverflow.ellipsis),
              Text('${last['hash']} · ${last['author']} · ${ago(last['date'])}', style: TextStyle(color: nx.muted, fontSize: 12.5, fontFamily: mono)),
            ],
            if (str(st['root']).isNotEmpty) ...[
              const Gap(4),
              Text(str(st['root']), style: TextStyle(color: nx.muted, fontSize: 12, fontFamily: mono), overflow: TextOverflow.ellipsis),
            ],
            const Gap(8),
            Wrap(spacing: 8, runSpacing: 8, children: [
              OutlinedButton.icon(onPressed: _busy != null ? null : () => _do('fetch', '/fetch'), icon: const Icon(Icons.sync, size: 18), label: const Text('Fetch')),
              OutlinedButton.icon(onPressed: _busy != null ? null : _pull, icon: const Icon(Icons.download, size: 18), label: Text(behind > 0 ? 'Pull ($behind)' : 'Pull')),
              OutlinedButton.icon(onPressed: _busy != null ? null : () => _do('push', '/push'), icon: const Icon(Icons.upload, size: 18), label: Text(ahead > 0 ? 'Push ($ahead)' : 'Push')),
              IconButton(tooltip: 'Refresh', onPressed: _load, icon: const Icon(Icons.refresh)),
            ]),
          ],
        ),
        if (_output.isNotEmpty)
          Section(
            title: 'Output',
            trailing: IconButton(tooltip: 'Hide', icon: const Icon(Icons.close), onPressed: () => setState(() => _output = '')),
            children: [MonoBlock(_output, maxHeight: 200)],
          ),
        Section(
          title: files.isEmpty ? 'No changes' : '${files.length + more} changed file${files.length + more == 1 ? '' : 's'}',
          trailing: files.isEmpty
              ? null
              : TextButton(
                  onPressed: () => setState(() {
                    if (_ticked.length == files.length) {
                      _ticked.clear();
                      _allTicked = false;
                    } else {
                      _ticked.addAll(files.map((f) => str(f['path'])));
                      _allTicked = true;
                    }
                  }),
                  child: Text(_ticked.length == files.length ? 'None' : 'All'),
                ),
          padding: const EdgeInsets.fromLTRB(4, 12, 8, 8),
          children: [
            for (final f in files)
              Builder(builder: (_) {
                final (word, color) = _kind(f);
                final p = str(f['path']);
                return ListTile(
                  contentPadding: const EdgeInsets.only(left: 0, right: 4),
                  leading: Checkbox(
                    value: _ticked.contains(p),
                    onChanged: (v) => setState(() {
                      v == true ? _ticked.add(p) : _ticked.remove(p);
                      _allTicked = _ticked.length == files.length;
                    }),
                  ),
                  title: Text(p, style: const TextStyle(fontFamily: mono, fontSize: 13), overflow: TextOverflow.ellipsis, maxLines: 2),
                  subtitle: Text('${f['from'] != null ? 'from ${f['from']} · ' : ''}$word${f['staged'] == true ? ' · staged' : ''}', style: TextStyle(color: color(nx), fontSize: 12)),
                  trailing: const Icon(Icons.difference_outlined),
                  onTap: () => _diff(f),
                );
              }),
            if (more > 0) Padding(padding: const EdgeInsets.all(12), child: Text('…and $more more (commit them all in a terminal).', style: TextStyle(color: nx.muted))),
            if (files.isNotEmpty)
              Padding(
                padding: const EdgeInsets.fromLTRB(8, 4, 8, 0),
                child: Wrap(spacing: 8, runSpacing: 8, children: [
                  OutlinedButton.icon(onPressed: () => sendChanges(context, widget.id, 'git-zip'), icon: const Icon(Icons.folder_zip_outlined, size: 18), label: const Text('Changed files (.zip)')),
                  OutlinedButton.icon(onPressed: () => sendChanges(context, widget.id, 'patch'), icon: const Icon(Icons.difference_outlined, size: 18), label: const Text('Patch (.patch)')),
                ]),
              ),
            if (files.isNotEmpty) ...[
              const Gap(8),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 8),
                child: TextField(controller: _msg, minLines: 1, maxLines: 5, decoration: const InputDecoration(hintText: 'Commit message')),
              ),
              const Gap(8),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 8),
                child: FilledButton.icon(
                  onPressed: _busy != null || _ticked.isEmpty ? null : _commit,
                  icon: const Icon(Icons.check),
                  label: Text('Commit ${_ticked.length} file${_ticked.length == 1 ? '' : 's'}'),
                ),
              ),
            ],
          ],
        ),
        if (st['identity'] == false)
          Padding(
            padding: const EdgeInsets.all(12),
            child: Text('git does not know who commits here yet (user.name / user.email): set them in a terminal.', style: TextStyle(color: nx.warn)),
          ),
        const Gap(24),
      ]),
    );
  }
}

/// The diff of one changed file against the last commit.
class GitDiffPage extends StatelessWidget {
  const GitDiffPage({super.key, required this.agentId, required this.path});
  final String agentId, path;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return NxPage(
      title: path.split('/').last,
      subtitle: path,
      body: AsyncView<Json>(
        load: () async => asMap(await withSudo(context, () => apiOf(context).get('/api/agents/${enc(agentId)}/git/diff', query: {'path': path}))),
        builder: (context, d, _) => ListView(padding: EdgeInsets.all(pagePadding(context)), children: [
          if (d['binary'] == true)
            const EmptyState(icon: Icons.insert_drive_file_outlined, title: 'A binary file', message: 'Its changes cannot be shown as text.')
          else
            DiffBlock(str(d['diff']).isEmpty ? '(no textual change)' : str(d['diff'])),
          if (d['cut'] == true) Padding(padding: const EdgeInsets.only(top: 8), child: Text('Cut: the diff is too long to show whole.', style: TextStyle(color: nx.warn))),
        ]),
      ),
    );
  }
}
