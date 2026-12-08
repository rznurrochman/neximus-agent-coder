// Tools › Tasks: the tasks the server finds in the project (package.json, Cargo.toml, Makefile, justfile…), any
// command, run in the user's login shell in the project folder; the runs (live and history) and the terminal of a
// run (/ws/tools/term?id=RUN) with Stop, Run again and Copy output.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';
import '../quality/quality_common.dart';

String runLabel(Map<String, dynamic> r) {
  final state = str(r['state']);
  final d = str(r['duration']);
  if (state == 'running') return '● running · $d';
  if (state == 'stopped') return '■ stopped · $d';
  return '${state == 'passed' ? '✓ passed' : '✗ failed'} · $d · exit ${r['exitCode'] ?? '?'}';
}

Color runColor(BuildContext context, String state) {
  final nx = Nx.of(context);
  return switch (state) { 'passed' => nx.good, 'failed' => nx.bad, 'running' => nx.warn, _ => nx.muted };
}

class TasksTab extends StatefulWidget {
  const TasksTab({super.key, required this.folder});
  final String folder;
  @override
  State<TasksTab> createState() => _TasksTabState();
}

class _TasksTabState extends State<TasksTab> {
  Map<String, dynamic>? _data;
  Object? _error;
  String? _shown; // the run in the right pane (wide screens)
  VisibleTimer? _timer;

  @override
  void initState() {
    super.initState();
    _load();
    // every 2 s while a run is live (the desktop view's timer)
    _timer = VisibleTimer(this, const Duration(seconds: 2), () {
      if (asList(_data?['live']).isNotEmpty) _load();
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final r = asMap(await apiOf(context).get('/api/tools/tasks', query: {'folder': widget.folder}));
      if (mounted) {
        setState(() {
          _data = r;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  bool get _wide => MediaQuery.sizeOf(context).width >= 900;

  void _show(String id) {
    if (_wide) {
      setState(() => _shown = id);
    } else {
      Navigator.of(context).push(MaterialPageRoute(
        builder: (_) => Scaffold(
          appBar: AppBar(title: const Text('Task run')),
          body: SafeArea(top: false, child: RunPanel(folder: widget.folder, runId: id, onChanged: _load)),
        ),
      ));
    }
  }

  Future<void> _runTask(Map<String, dynamic> task) async {
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/tools/tasks/run', {'folder': widget.folder, ...task}));
    if (r == null || !mounted) return;
    await _load();
    if (mounted) _show(str(asMap(r)['id']));
  }

  Future<void> _custom() async {
    final cmd = await prompt(context, 'Run a command', hint: 'npm run dev', ok: 'Run');
    if (cmd != null && cmd.trim().isNotEmpty && mounted) await _runTask({'command': cmd.trim()});
  }

  Future<void> _again(String id) async {
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/tools/runs/${Uri.encodeComponent(id)}/again'));
    if (r == null || !mounted) return;
    await _load();
    if (mounted) _show(str(asMap(r)['id']));
  }

  Future<void> _clear() async {
    if (!await confirm(context, 'Clear the runs', message: 'Forget the runs of this project?', ok: 'Clear')) return;
    if (!mounted) return;
    final api = apiOf(context);
    await run(context, () => api.post('/api/tools/runs/clear', {'folder': widget.folder}));
    _load();
  }

  Widget _list() {
    final nx = Nx.of(context);
    final d = _data!;
    final tasks = asList(d['tasks']).map(asMap).toList();
    final sources = <String>[];
    for (final t in tasks) {
      if (!sources.contains(str(t['source']))) sources.add(str(t['source']));
    }
    final live = asList(d['live']).map(asMap).toList();
    final hist = asList(d['history']).map(asMap).toList();
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(padding: const EdgeInsets.only(bottom: 24), children: [
        ListHeading('Tasks  ${tasks.length}', trailing: TextButton.icon(icon: const Icon(Icons.terminal, size: 18), label: const Text('Run a command…'), onPressed: _custom)),
        if (_error != null) Note('$_error', error: true),
        if (tasks.isEmpty)
          const Note('No tasks found here (package.json, Cargo.toml, Makefile, justfile, composer.json, deno.json, pyproject.toml / pytest, go.mod, Gradle, Maven, compose.yaml). Run a command instead.'),
        for (final src in sources)
          Card(
            child: Padding(
              padding: const EdgeInsets.fromLTRB(12, 8, 12, 10),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(src, style: TextStyle(color: nx.muted, fontSize: 12)),
                const SizedBox(height: 6),
                Wrap(spacing: 6, runSpacing: 6, children: [
                  for (final t in tasks.where((t) => str(t['source']) == src))
                    Tooltip(
                      message: str(t['command']),
                      child: OutlinedButton.icon(
                        icon: Icon(
                          t['running'] == true ? Icons.circle : (t['last'] == true ? Icons.check : (t['last'] == false ? Icons.close : Icons.play_arrow)),
                          size: 16,
                          color: t['running'] == true ? nx.warn : (t['last'] == true ? nx.good : (t['last'] == false ? nx.bad : null)),
                        ),
                        label: Text(str(t['name'])),
                        onPressed: () => _runTask({'name': t['name'], 'command': t['command'], 'source': t['source']}),
                      ),
                    ),
                ]),
              ]),
            ),
          ),
        ListHeading('Recent runs', trailing: TextButton(onPressed: hist.isEmpty && live.isEmpty ? null : _clear, child: const Text('Clear'))),
        if (live.isEmpty && hist.isEmpty) const Note('No runs yet.'),
        for (final r in live)
          ListTile(
            selected: _shown == str(r['id']),
            leading: Icon(Icons.circle, size: 14, color: nx.warn),
            title: Text(str(r['task']), overflow: TextOverflow.ellipsis),
            subtitle: Text('running · ${r['duration']}', style: TextStyle(color: nx.muted, fontSize: 12)),
            trailing: TextButton(onPressed: () => _show(str(r['id'])), child: const Text('Show')),
            onTap: () => _show(str(r['id'])),
          ),
        for (final r in hist) _histTile(r),
      ]),
    );
  }

  Widget _histTile(Map<String, dynamic> r) {
    final nx = Nx.of(context);
    final stopped = r['stopped'] == true, passed = r['passed'] == true;
    final (mark, color) = stopped ? (Icons.stop, nx.muted) : (passed ? (Icons.check, nx.good) : (Icons.close, nx.bad));
    final exit = stopped ? 'stopped' : (r['exitCode'] == null ? 'no exit code' : 'exit ${r['exitCode']}');
    final kept = r['kept'] == true;
    return ListTile(
      selected: _shown == str(r['id']),
      leading: Icon(mark, color: color),
      title: Text(str(r['task']), overflow: TextOverflow.ellipsis),
      subtitle: Text('${r['duration']} · $exit · ${fmtTime(r['startedMs'])}', style: TextStyle(color: nx.muted, fontSize: 12), overflow: TextOverflow.ellipsis),
      onTap: kept ? () => _show(str(r['id'])) : null,
      onLongPress: () => copyText(context, str(r['command'])),
      trailing: Row(mainAxisSize: MainAxisSize.min, children: [
        if (kept) IconButton(icon: const Icon(Icons.visibility_outlined), tooltip: 'Show', onPressed: () => _show(str(r['id']))),
        IconButton(icon: const Icon(Icons.replay), tooltip: 'Run again', onPressed: () => _again(str(r['id']))),
      ]),
    );
  }

  @override
  Widget build(BuildContext context) {
    if (_data == null) return _error != null ? ErrorView(error: _error!, onRetry: _load) : const LoadingView();
    if (!_wide) return _list();
    return Row(children: [
      SizedBox(width: 420, child: _list()),
      const VerticalDivider(width: 1),
      Expanded(
        child: _shown == null
            ? const EmptyState(icon: Icons.terminal, title: 'No task shown', message: 'Run a task: it runs here, in your login shell, in the project folder.')
            : RunPanel(
                key: ValueKey(_shown),
                folder: widget.folder,
                runId: _shown!,
                onChanged: _load,
                onRun: (id) => setState(() => _shown = id),
              ),
      ),
    ]);
  }
}

/// One run: its state, Stop / Run again / Copy output, and its terminal.
class RunPanel extends StatefulWidget {
  const RunPanel({super.key, required this.folder, required this.runId, this.onChanged, this.onRun});
  final String folder, runId;
  final VoidCallback? onChanged;
  /// another run started from this one (Run again); null: the panel follows it itself
  final ValueChanged<String>? onRun;
  @override
  State<RunPanel> createState() => _RunPanelState();
}

class _RunPanelState extends State<RunPanel> {
  late String _id = widget.runId;
  Map<String, dynamic>? _run;
  VisibleTimer? _timer;

  @override
  void initState() {
    super.initState();
    _load();
    _timer = VisibleTimer(this, const Duration(seconds: 2), () {
      if (_run == null || _run!['state'] == 'running') _load();
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final r = asMap(await apiOf(context).get('/api/tools/tasks', query: {'folder': widget.folder}));
      final run = asList(r['runs']).map(asMap).where((x) => str(x['id']) == _id).firstOrNull;
      if (mounted) setState(() => _run = run);
    } catch (_) {}
  }

  Future<void> _stop() async {
    final api = apiOf(context);
    await run(context, () => api.post('/api/tools/runs/${Uri.encodeComponent(_id)}/stop'));
    Timer(const Duration(milliseconds: 500), () {
      if (mounted) _load();
      widget.onChanged?.call();
    });
  }

  Future<void> _again() async {
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/tools/runs/${Uri.encodeComponent(_id)}/again'));
    if (r == null || !mounted) return;
    final id = str(asMap(r)['id']);
    widget.onChanged?.call();
    if (widget.onRun != null) {
      widget.onRun!(id);
    } else {
      setState(() {
        _id = id;
        _run = asMap(r);
      });
    }
  }

  Future<void> _copy() async {
    final api = apiOf(context);
    final r = await run(context, () => api.get('/api/tools/runs/${Uri.encodeComponent(_id)}/output'));
    if (r != null && mounted) copyText(context, str(asMap(r)['text']));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final r = _run;
    final running = r?['state'] == 'running';
    return Column(children: [
      Material(
        color: nx.surface,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 6, 6, 4),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Text(r == null ? 'Run' : str(r['task']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
            if (r != null) Text(runLabel(r), style: TextStyle(color: runColor(context, str(r['state'])), fontSize: 12.5)),
            if (r != null && str(r['command']).isNotEmpty) Text(str(r['command']), style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
            Wrap(spacing: 4, children: [
              TextButton.icon(style: TextButton.styleFrom(foregroundColor: nx.bad), icon: const Icon(Icons.stop, size: 18), label: const Text('Stop'), onPressed: running ? _stop : null),
              TextButton.icon(icon: const Icon(Icons.replay, size: 18), label: const Text('Run again'), onPressed: _again),
              TextButton.icon(icon: const Icon(Icons.copy, size: 18), label: const Text('Copy output'), onPressed: _copy),
            ]),
          ]),
        ),
      ),
      Expanded(child: ServerTerminal(key: ValueKey(_id), path: '/ws/tools/term', query: {'id': _id}, autofocus: false)),
    ]);
  }
}
