// Quality › Lint & test: the linters and test runners found in the project (clippy, cargo test, eslint, tsc, npm
// test, ruff, mypy, pytest, go vet, golangci-lint, go test, phpstan, phpunit…), run as a job; the problems they
// report, and each tool's raw output. The last run of a folder is kept by the server.
import 'package:flutter/material.dart';

import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';
import 'quality_common.dart';
import 'quality_page.dart';

const _sevOptions = ['Errors and warnings', 'Errors', 'Warnings', 'Everything'];

class LintTab extends StatefulWidget {
  const LintTab({super.key, required this.q});
  final QualityState q;
  @override
  State<LintTab> createState() => _LintTabState();
}

class _LintTabState extends State<LintTab> {
  List<Map<String, dynamic>> _plans = [];
  Set<String> _off = {};
  bool _loaded = false;
  String? _loadError;
  bool _output = false;
  int _sev = 0;
  String _filter = '';
  int _raw = 0;

  QualityState get q => widget.q;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final r = asMap(await apiOf(context).get('/api/quality/lint', query: {'folder': q.folder}));
      if (!mounted) return;
      setState(() {
        _plans = asList(r['plans']).map(asMap).toList();
        _off = asList(r['off']).map(str).toSet();
        _loaded = true;
        _loadError = null;
      });
      if (r['saved'] is Map && q.lint == null) {
        q.lint = asMap(r['saved']);
        q.changed();
      }
    } catch (e) {
      if (mounted) {
        setState(() {
          _loaded = true;
          _loadError = '$e';
        });
      }
    }
  }

  Future<void> _run() async {
    if (q.lintJob != null) return;
    final api = apiOf(context);
    final folder = q.folder;
    final off = [for (final p in _plans) if (p['missing'] == null && _off.contains(str(p['key']))) str(p['key'])];
    try {
      final r = asMap(await api.post('/api/quality/lint', {'folder': folder, 'off': off}));
      final job = DevJob(api, str(r['job']), every: const Duration(milliseconds: 700), onProgress: (p) {
        if (q.folder != folder) return;
        final m = asMap(p);
        q.lintStatus = 'Running ${m['current']}…';
        if (asList(m['runs']).isNotEmpty) q.lint = {'folder': folder, 'at': DateTime.now().millisecondsSinceEpoch, 'runs': m['runs']};
        q.changed();
      });
      q.lintJob = job;
      q.lintStatus = 'Starting…';
      q.changed();
      final end = await job.done;
      if (q.lintJob != job) return;
      q.lintJob = null;
      if (end.error != null) {
        q.lintStatus = end.error!;
      } else {
        q.lint = asMap(end.result);
        q.lintStatus = '';
        final failed = _failed(q.lint!);
        if (mounted) toast(context, failed > 0 ? '✗ ${plural(failed, 'tool')} failed' : '✓ Lint & test passed', error: failed > 0);
      }
    } catch (e) {
      if (q.folder == folder) q.lintStatus = '$e';
      q.lintJob = null;
    }
    q.changed();
  }

  int _failed(Map<String, dynamic> r) => asList(r['runs']).map(asMap).where((x) => x['status'] == 'failed' || x['status'] == 'error').length;

  bool _keepIssue(Map<String, dynamic> i) {
    final sev = str(i['severity']);
    final okSev = switch (_sev) {
      0 => sev != 'Info',
      1 => sev == 'Error',
      2 => sev == 'Warning',
      _ => true,
    };
    if (!okSev) return false;
    final f = _filter.toLowerCase();
    return f.isEmpty || '${i['file']} ${i['message']} ${i['code']}'.toLowerCase().contains(f);
  }

  Color _chipColor(String status) {
    final nx = Nx.of(context);
    return switch (status) {
      'passed' || 'ok' || 'clean' => nx.good,
      'failed' || 'error' => nx.bad,
      'issues' || 'warnings' => nx.warn,
      _ => nx.muted,
    };
  }

  String _statusLine() {
    final r = q.lint;
    if (q.lintJob != null) return q.lintStatus;
    if (r == null) {
      return q.lintStatus.isNotEmpty
          ? q.lintStatus
          : 'Check the tools to run and press Run. Rust: clippy, cargo test · JS/TS: eslint, tsc, npm test · Python: ruff, mypy, pytest · Go: go vet, golangci-lint, go test · PHP: phpstan, phpunit.';
    }
    if (q.lintStatus.isNotEmpty) return q.lintStatus;
    final runs = asList(r['runs']);
    final failed = _failed(r);
    return 'Last run ${fmtTime(r['at'])}  ·  ${plural(runs.length, 'tool')}${failed > 0 ? ', $failed failed' : ', all passed'}';
  }

  Widget _issue(Map<String, dynamic> i) {
    final nx = Nx.of(context);
    final sev = str(i['severity']);
    final color = sev == 'Error' ? nx.bad : (sev == 'Warning' ? nx.warn : nx.muted);
    final line = intOf(i['line']), col = intOf(i['col']);
    return ListTile(
      dense: true,
      leading: Icon(sev == 'Error' ? Icons.error_outline : (sev == 'Warning' ? Icons.warning_amber : Icons.info_outline), color: color, size: 20),
      title: Text(str(i['message']), maxLines: 4, overflow: TextOverflow.ellipsis),
      subtitle: Text('${i['file']}${line > 0 ? ':$line' : ''}${col > 0 ? ':$col' : ''}${str(i['code']).isNotEmpty ? '  ·  ${i['code']}' : ''}  ·  ${i['tool']}',
          style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
      onLongPress: () => copyText(context, '${i['file']}${line > 0 ? ':$line' : ''}: ${i['message']}'),
    );
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: q,
      builder: (context, _) {
        final running = q.lintJob != null;
        final r = q.lint;
        final runs = r == null ? <Map<String, dynamic>>[] : asList(r['runs']).map(asMap).toList();
        final issues = [for (final x in runs) ...asList(x['issues']).map(asMap)].where(_keepIssue).toList();
        final shownIssues = issues.length > 2000 ? issues.sublist(0, 2000) : issues;
        final rawIdx = _raw < runs.length ? _raw : 0;
        final rawRun = runs.isEmpty ? null : runs[rawIdx];
        return CustomScrollView(slivers: [
          SliverToBoxAdapter(
            child: ActionStrip(children: [
              running
                  ? FilledButton.icon(style: FilledButton.styleFrom(backgroundColor: nx.bad), icon: const Icon(Icons.stop), label: const Text('Stop'), onPressed: () => q.lintJob?.stop())
                  : FilledButton.icon(icon: const Icon(Icons.play_arrow), label: const Text('Run'), onPressed: _plans.any((p) => p['missing'] == null) ? _run : null),
              IconButton(icon: const Icon(Icons.refresh), tooltip: 'Find the tools again', onPressed: _load),
            ]),
          ),
          if (!_loaded) const SliverToBoxAdapter(child: LinearProgressIndicator()),
          if (_loadError != null) SliverToBoxAdapter(child: Note(_loadError!, error: true)),
          if (_loaded && _plans.isEmpty && _loadError == null) const SliverToBoxAdapter(child: Note('No linter or test runner found for this folder.')),
          SliverToBoxAdapter(
            child: Wrap(children: [
              for (final p in _plans)
                ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 360),
                  child: CheckboxListTile(
                    dense: true,
                    controlAffinity: ListTileControlAffinity.leading,
                    value: p['missing'] == null && !_off.contains(str(p['key'])),
                    onChanged: p['missing'] != null || running
                        ? null
                        : (v) => setState(() => v == true ? _off.remove(str(p['key'])) : _off.add(str(p['key']))),
                    title: Text('${p['label']}${p['missing'] != null ? ' (not installed)' : ''}'),
                    subtitle: Text(p['missing'] != null ? str(asMap(p['missing'])['hint']) : str(p['command']),
                        style: TextStyle(fontFamily: mono, fontSize: 11, color: nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
                  ),
                ),
            ]),
          ),
          SliverToBoxAdapter(
            child: Row(children: [
              if (running) const Padding(padding: EdgeInsets.only(left: 14), child: SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2))),
              Expanded(child: Note(_statusLine())),
            ]),
          ),
          if (runs.isNotEmpty)
            SliverToBoxAdapter(
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 2, 12, 6),
                child: Wrap(spacing: 6, runSpacing: 6, children: [
                  for (final x in runs) Pill('${x['label']}: ${str(x['summary']).isNotEmpty ? x['summary'] : x['status']}', color: _chipColor(str(x['status']))),
                ]),
              ),
            ),
          if (runs.isNotEmpty)
            SliverToBoxAdapter(
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
                child: SegmentedButton<bool>(
                  segments: const [ButtonSegment(value: false, label: Text('Problems')), ButtonSegment(value: true, label: Text('Output'))],
                  selected: {_output},
                  onSelectionChanged: (s) => setState(() => _output = s.first),
                ),
              ),
            ),
          if (runs.isNotEmpty && !_output) ...[
            SliverToBoxAdapter(
              child: FilterRow(children: [
                ChoiceField(label: 'Show', options: _sevOptions, index: _sev, onChanged: (i) => setState(() => _sev = i)),
                SearchField(hint: 'Filter files or messages', onChanged: (v) => setState(() => _filter = v)),
              ]),
            ),
            SliverToBoxAdapter(child: Note('${issues.length} shown${issues.length > 2000 ? ' (the first 2000 listed)' : ''}')),
            if (issues.isEmpty) const SliverToBoxAdapter(child: Note('Nothing to list.', padding: EdgeInsets.all(16))),
            SliverList.builder(itemCount: shownIssues.length, itemBuilder: (_, i) => _issue(shownIssues[i])),
          ],
          if (runs.isNotEmpty && _output && rawRun != null) ...[
            SliverToBoxAdapter(
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 6, 12, 4),
                child: Row(children: [
                  Expanded(child: ChoiceField(label: 'Tool', options: [for (final x in runs) str(x['label'])], index: rawIdx, onChanged: (i) => setState(() => _raw = i))),
                  IconButton(icon: const Icon(Icons.copy), tooltip: 'Copy', onPressed: () => copyText(context, str(rawRun['raw']))),
                  IconButton(icon: const Icon(Icons.open_in_full), tooltip: 'Open', onPressed: () => showTextSheet(context, title: str(rawRun['label']), subtitle: str(rawRun['command']), text: str(rawRun['raw']))),
                ]),
              ),
            ),
            SliverToBoxAdapter(child: Note(str(rawRun['command']))),
            SliverToBoxAdapter(
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 12),
                child: MonoBlock(str(rawRun['raw']).length > 200000 ? '${str(rawRun['raw']).substring(0, 200000)}\n\n(more: Copy or Open shows all of it)' : str(rawRun['raw']), maxHeight: 560),
              ),
            ),
          ],
          const SliverToBoxAdapter(child: SizedBox(height: 24)),
        ]);
      },
    );
  }
}
