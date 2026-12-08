// The Review tab (web/js/ws-extra.js reviewView): the uncommitted changes hunk by hunk, Accept (stage) or Reject
// (undo in the file), then commit what was accepted. GET /api/agents/:id/review, POST .../review/apply {patch,
// action}, POST .../review/commit {message}.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'ws_data.dart';

class AgentReviewTab extends StatefulWidget {
  const AgentReviewTab({super.key, required this.id});
  final String id;
  @override
  State<AgentReviewTab> createState() => _AgentReviewTabState();
}

class _AgentReviewTabState extends State<AgentReviewTab> {
  Json? _data;
  Object? _error;
  bool _loading = true;
  final Map<int, String> _done = {};
  int _accepted = 0;
  final _msg = TextEditingController();
  bool _committing = false;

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

  Future<void> _load() async {
    setState(() => _loading = _data == null);
    try {
      final d = asMap(await apiOf(context).get('/api/agents/${enc(widget.id)}/review'));
      if (!mounted) return;
      setState(() {
        _data = d;
        _error = null;
        _loading = false;
        _done.clear();
        _accepted = 0;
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

  Future<void> _act(int i, Json h, String what) async {
    if (_done.containsKey(i)) return;
    if (what == 'reject' && !await confirm(context, 'Reject', message: 'Undo this change in the file? It cannot be brought back.', ok: 'Reject', danger: true)) return;
    if (!mounted) return;
    final r = await run(context, () => apiOf(context).post('/api/agents/${enc(widget.id)}/review/apply', {'patch': h['patch'], 'action': what}));
    if (r == null || !mounted) return;
    setState(() {
      _done[i] = what;
      if (what == 'accept') _accepted++;
    });
  }

  Future<void> _commit() async {
    final m = _msg.text.trim();
    if (m.isEmpty) {
      toast(context, 'Write a commit message.');
      return;
    }
    setState(() => _committing = true);
    final r = await run(context, () => apiOf(context).post('/api/agents/${enc(widget.id)}/review/commit', {'message': m}), done: 'Committed the accepted changes');
    if (!mounted) return;
    setState(() => _committing = false);
    if (r != null) {
      _msg.clear();
      _load();
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (_loading) return const LoadingView();
    if (_data == null) return ErrorView(error: _error ?? 'No answer', onRetry: _load);
    final hunks = asList(_data!['hunks']);
    final staged = intOf(_data!['stagedFiles']);
    final pad = pagePadding(context);
    final head = '${hunks.isEmpty ? 'No unstaged changes' : '${hunks.length} hunk${hunks.length == 1 ? '' : 's'} not staged'} · $_accepted accepted now'
        '${staged > 0 ? ' · $staged file${staged == 1 ? '' : 's'} staged' : ''}';
    return Column(children: [
      Material(
        color: nx.panel2,
        child: Padding(
          padding: EdgeInsets.fromLTRB(pad, 4, 4, 4),
          child: Row(children: [
            Expanded(child: Text(head, style: TextStyle(color: nx.text2, fontSize: 13))),
            IconButton(tooltip: 'Read the changes again', icon: const Icon(Icons.refresh), onPressed: _load),
          ]),
        ),
      ),
      Expanded(
        child: RefreshIndicator(
          onRefresh: _load,
          child: hunks.isEmpty
              ? ListView(children: const [
                  SizedBox(height: 60),
                  EmptyState(icon: Icons.task_alt, title: 'Nothing to review', message: 'No unstaged changes in this repository.'),
                ])
              : ListView.builder(
                  padding: const EdgeInsets.only(bottom: 16),
                  itemCount: hunks.length,
                  itemBuilder: (context, i) {
                    final h = hunks[i];
                    final done = _done[i];
                    return Card(
                      child: Padding(
                        padding: const EdgeInsets.fromLTRB(12, 10, 8, 10),
                        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                          Text(str(h['file']), style: const TextStyle(fontFamily: mono, fontSize: 13, fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
                          Text(str(h['header']), style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted), overflow: TextOverflow.ellipsis),
                          const SizedBox(height: 6),
                          DiffBlock(str(h['body']).replaceAll(RegExp(r'\n$'), ''), maxHeight: 360),
                          const SizedBox(height: 6),
                          if (done != null)
                            Align(
                              alignment: Alignment.centerRight,
                              child: StatusChip(done == 'accept' ? 'Accepted (staged)' : 'Rejected', color: done == 'accept' ? nx.good : nx.bad),
                            )
                          else
                            OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
                              OutlinedButton.icon(
                                style: OutlinedButton.styleFrom(foregroundColor: nx.bad),
                                onPressed: () => _act(i, h, 'reject'),
                                icon: const Icon(Icons.undo, size: 18),
                                label: const Text('Reject'),
                              ),
                              FilledButton.icon(onPressed: () => _act(i, h, 'accept'), icon: const Icon(Icons.check, size: 18), label: const Text('Accept')),
                            ]),
                        ]),
                      ),
                    );
                  },
                ),
        ),
      ),
      Material(
        color: nx.surface,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 6, 10, 8),
          child: Row(children: [
            Expanded(child: TextField(controller: _msg, decoration: const InputDecoration(hintText: 'Commit message'), onSubmitted: (_) => _commit())),
            const SizedBox(width: 6),
            FilledButton(onPressed: _committing ? null : _commit, child: const Text('Commit accepted')),
          ]),
        ),
      ),
    ]);
  }
}

/// A unified diff, its added and removed lines coloured, scrollable both ways.
class DiffBlock extends StatelessWidget {
  const DiffBlock(this.text, {super.key, this.maxHeight});
  final String text;
  final double? maxHeight;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final lines = text.split('\n');
    final spans = <TextSpan>[];
    for (var i = 0; i < lines.length; i++) {
      final l = lines[i];
      final add = l.startsWith('+') && !l.startsWith('+++');
      final del = l.startsWith('-') && !l.startsWith('---');
      final hunk = l.startsWith('@@');
      spans.add(TextSpan(
        text: '${l.isEmpty ? ' ' : l}${i < lines.length - 1 ? '\n' : ''}',
        style: TextStyle(
          color: add ? nx.good : (del ? nx.bad : (hunk ? nx.accent2 : nx.text)),
          backgroundColor: add ? nx.good.withValues(alpha: 0.08) : (del ? nx.bad.withValues(alpha: 0.08) : null),
        ),
      ));
    }
    final body = SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      child: SelectableText.rich(TextSpan(children: spans, style: const TextStyle(fontFamily: mono, fontSize: 12, height: 1.35))),
    );
    return Container(
      constraints: maxHeight == null ? null : BoxConstraints(maxHeight: maxHeight!),
      padding: const EdgeInsets.all(8),
      decoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
      child: maxHeight == null ? body : SingleChildScrollView(child: body),
    );
  }
}
