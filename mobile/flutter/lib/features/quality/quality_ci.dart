// Quality › CI: the GitHub Actions runs of the project through gh on the server (workflows, runs, jobs and steps,
// logs, rerun / cancel, workflow_dispatch with its inputs), `gh auth login` and `act` in the "quality" terminal.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';
import 'quality_common.dart';
import 'quality_page.dart';

class CiTab extends StatefulWidget {
  const CiTab({super.key, required this.q});
  final QualityState q;
  @override
  State<CiTab> createState() => _CiTabState();
}

class _CiTabState extends State<CiTab> {
  Map<String, dynamic>? _ci;
  List<Map<String, dynamic>> _runs = [];
  int _wf = 0; // 0: all workflows
  final _branch = TextEditingController();
  String _status = '';
  bool _loading = false;

  String get folder => widget.q.folder;
  List<Map<String, dynamic>> get _workflows => asList(_ci?['workflows']).map(asMap).toList();
  bool get _ready => _ci?['gh'] == 'ready';

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  @override
  void dispose() {
    _branch.dispose();
    super.dispose();
  }

  Future<void> _refresh() async {
    setState(() {
      _loading = true;
      _status = 'Loading…';
    });
    try {
      final c = asMap(await apiOf(context).get('/api/quality/ci', query: {'folder': folder}));
      if (!mounted) return;
      setState(() {
        _ci = c;
        if (_wf > _workflows.length) _wf = 0;
        _status = '';
      });
      if (c['gh'] == 'ready' && str(c['error']).isEmpty) await _loadRuns();
    } catch (e) {
      if (mounted) setState(() => _status = '$e');
    }
    if (mounted) setState(() => _loading = false);
  }

  Future<void> _loadRuns() async {
    try {
      final wf = _wf == 0 ? '' : str(_workflows[_wf - 1]['id']);
      final r = await apiOf(context).get('/api/quality/ci/runs', query: {'folder': folder, 'workflow': wf, 'branch': _branch.text.trim()});
      if (mounted) setState(() => _runs = asList(r).map(asMap).toList());
    } catch (e) {
      if (mounted) setState(() => _status = '$e');
    }
  }

  Future<void> _dispatch() async {
    final api = apiOf(context);
    final d0 = await run(context, () => api.get('/api/quality/ci/dispatch', query: {'folder': folder}));
    if (d0 == null || !mounted) return;
    final d = asMap(d0);
    final wfs = asList(d['workflows']).map(asMap).toList();
    if (wfs.isEmpty) {
      toast(context, 'No workflow of this repository has a workflow_dispatch trigger (in the files of the folder).', error: true);
      return;
    }
    final cur = _wf == 0 ? '' : str(_workflows[_wf - 1]['id']);
    var pick = wfs.indexWhere((w) => str(w['id']) == cur);
    if (pick < 0) pick = 0;
    final ref = TextEditingController(text: str(d['branch']));
    var values = <String, String>{};
    final texts = <String, TextEditingController>{};
    void fill() {
      values = {};
      texts.clear();
      for (final inp in asList(wfs[pick]['inputs']).map(asMap)) {
        final name = str(inp['name']);
        values[name] = str(inp['default']);
        texts[name] = TextEditingController(text: str(inp['default']));
      }
    }

    fill();
    String? error;
    final started = await showForm<String>(context, title: 'Run workflow', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, setS) {
        final inputs = asList(wfs[pick]['inputs']).map(asMap).toList();
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          ChoiceField(
            label: 'Workflow',
            options: [for (final w in wfs) str(w['name'])],
            index: pick,
            onChanged: (i) => setS(() {
              pick = i;
              fill();
            }),
          ),
          const SizedBox(height: 10),
          TextField(controller: ref, decoration: const InputDecoration(labelText: 'Branch or tag')),
          for (final inp in inputs) ...[
            const SizedBox(height: 10),
            _inputField(ctx, inp, values, texts, setS),
          ],
          if (error != null) Padding(padding: const EdgeInsets.only(top: 10), child: Text(error!, style: TextStyle(color: Nx.of(ctx).bad))),
          const SizedBox(height: 14),
          Align(
            alignment: Alignment.centerRight,
            child: FilledButton.icon(
              icon: const Icon(Icons.play_arrow),
              label: const Text('Run'),
              onPressed: () async {
                final out = <String, String>{};
                for (final inp in inputs) {
                  final name = str(inp['name']);
                  final kind = str(inp['kind']);
                  final v = kind == 'boolean' || (kind == 'choice' && asList(inp['options']).isNotEmpty) ? (values[name] ?? '') : (texts[name]?.text ?? '');
                  if (inp['required'] == true && v.trim().isEmpty) {
                    setS(() => error = '$name is required.');
                    return;
                  }
                  if (v.isNotEmpty || inp['required'] == true) out[name] = v;
                }
                try {
                  await api.post('/api/quality/ci/dispatch', {'folder': folder, 'workflow': str(wfs[pick]['id']), 'ref': ref.text, 'values': out});
                  if (ctx.mounted) Navigator.pop(ctx, str(wfs[pick]['name']));
                } catch (e) {
                  setS(() => error = '$e');
                }
              },
            ),
          ),
        ]);
      });
    });
    ref.dispose();
    for (final c in texts.values) {
      c.dispose();
    }
    if (started != null && mounted) {
      toast(context, '$started started');
      Future.delayed(const Duration(seconds: 3), () {
        if (mounted) _loadRuns();
      });
    }
  }

  Widget _inputField(BuildContext ctx, Map<String, dynamic> inp, Map<String, String> values, Map<String, TextEditingController> texts, StateSetter setS) {
    final name = str(inp['name']);
    final label = '$name${inp['required'] == true ? ' *' : ''}';
    final desc = str(inp['description']);
    final kind = str(inp['kind']);
    final options = asList(inp['options']).map(str).toList();
    if (kind == 'choice' && options.isNotEmpty) {
      final i = options.indexOf(values[name] ?? '');
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        ChoiceField(label: label, options: options, index: i, onChanged: (j) => setS(() => values[name] = options[j])),
        if (desc.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 2, left: 4), child: Text(desc, style: TextStyle(color: Nx.of(ctx).muted, fontSize: 12))),
      ]);
    }
    if (kind == 'boolean') {
      return CheckboxListTile(
        contentPadding: EdgeInsets.zero,
        title: Text(label),
        subtitle: desc.isEmpty ? null : Text(desc),
        value: values[name] == 'true',
        onChanged: (v) => setS(() => values[name] = '${v == true}'),
      );
    }
    return TextField(controller: texts[name], decoration: InputDecoration(labelText: label, helperText: desc.isEmpty ? null : desc, helperMaxLines: 3));
  }

  Future<void> _act() async {
    final api = apiOf(context);
    final a0 = await run(context, () => api.get('/api/quality/ci/act', query: {'folder': folder}));
    if (a0 == null || !mounted) return;
    final a = asMap(a0);
    if (a['installed'] != true) {
      toast(context, 'act is not installed on the server: it runs GitHub Actions workflows in Docker containers.', error: true);
      return;
    }
    final files = asList(a['files']).map(str).toList();
    if (files.isEmpty) {
      toast(context, 'This folder has no .github/workflows/*.yml.', error: true);
      return;
    }
    const events = ['push', 'pull_request', 'workflow_dispatch', 'schedule'];
    var file = 0, event = 0;
    final job = TextEditingController();
    final go = await showForm<bool>(context, title: 'Run a workflow locally (act)', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, setS) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text('act runs the jobs in Docker containers on the server; the first run downloads a runner image.', style: TextStyle(color: Nx.of(ctx).text2)),
          const SizedBox(height: 12),
          ChoiceField(label: 'Workflow', options: files, index: file, onChanged: (i) => setS(() => file = i)),
          const SizedBox(height: 10),
          ChoiceField(label: 'Event', options: events, index: event, onChanged: (i) => setS(() => event = i)),
          const SizedBox(height: 10),
          TextField(controller: job, decoration: const InputDecoration(labelText: 'Job (empty: all the jobs of the event)', hintText: 'build')),
          const SizedBox(height: 14),
          Align(alignment: Alignment.centerRight, child: FilledButton.icon(icon: const Icon(Icons.play_arrow), label: const Text('Run'), onPressed: () => Navigator.pop(ctx, true))),
        ]);
      });
    });
    final jobName = job.text;
    job.dispose();
    if (go == true && mounted) await qualityInTerm(context, widget.q, '/api/quality/ci/act', {'file': files[file], 'event': events[event], 'job': jobName});
  }

  Widget _notes() {
    final c = _ci;
    if (c == null) return const SizedBox.shrink();
    if (c['gh'] == 'missing') return const Note('The GitHub CLI (gh) is not installed on the server: the runs of GitHub Actions are read with it.', error: true);
    if (c['gh'] == 'loggedOut') {
      return Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
        child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 8, children: [
          Text('gh is not logged in to GitHub (${c['who']}).', style: TextStyle(color: Nx.of(context).bad)),
          FilledButton.tonal(onPressed: () => qualityInTerm(context, widget.q, '/api/quality/ci/login', {}), child: const Text('gh auth login')),
        ]),
      );
    }
    if (str(c['error']).isNotEmpty) return Note(str(c['error']), error: true);
    return Note(str(c['who']));
  }

  Widget _runTile(Map<String, dynamic> r, void Function(int) open) {
    final nx = Nx.of(context);
    final (ic, color) = runStateMark(context, str(r['state']));
    final dur = str(r['duration']);
    return ListTile(
      leading: Icon(ic, color: color),
      title: Text(str(r['title']), maxLines: 2, overflow: TextOverflow.ellipsis),
      subtitle: Text('${r['workflow']} #${r['number']} · ${r['branch']} · ${r['event']}${dur.isNotEmpty ? ' · $dur' : ''}',
          style: TextStyle(color: nx.muted, fontSize: 12), maxLines: 2, overflow: TextOverflow.ellipsis),
      onTap: () => open(intOf(r['id'])),
    );
  }

  Widget _list(BuildContext context, void Function(int) open) {
    final wfs = _workflows;
    return RefreshIndicator(
      onRefresh: _refresh,
      child: CustomScrollView(slivers: [
        SliverToBoxAdapter(child: _notes()),
        SliverToBoxAdapter(
          child: ActionStrip(children: [
            IconButton(icon: const Icon(Icons.refresh), tooltip: 'Refresh', onPressed: _loading ? null : _refresh),
            FilledButton.tonalIcon(icon: const Icon(Icons.play_arrow), label: const Text('Run workflow…'), onPressed: _ready ? _dispatch : null),
            OutlinedButton(onPressed: _act, child: const Text('Run locally (act)…')),
          ]),
        ),
        SliverToBoxAdapter(
          child: FilterRow(breakAt: 560, children: [
            ChoiceField(
              label: 'Workflow',
              enabled: _ready,
              options: ['All workflows', for (final w in wfs) '${w['name']}${w['state'] == 'active' ? '' : ' (${str(w['state']).replaceAll('_', ' ')})'}'],
              index: _wf,
              onChanged: (i) {
                setState(() => _wf = i);
                _loadRuns();
              },
            ),
            TextField(
              controller: _branch,
              enabled: _ready,
              decoration: InputDecoration(labelText: 'Branch (all)', suffixIcon: IconButton(icon: const Icon(Icons.search), onPressed: _loadRuns)),
              onSubmitted: (_) => _loadRuns(),
            ),
          ]),
        ),
        if (_status.isNotEmpty) SliverToBoxAdapter(child: Note(_status)),
        if (_ready && _runs.isEmpty && !_loading) const SliverToBoxAdapter(child: Note('No runs.', padding: EdgeInsets.all(16))),
        SliverList.builder(itemCount: _runs.length, itemBuilder: (_, i) => _runTile(_runs[i], open)),
        const SliverToBoxAdapter(child: SizedBox(height: 24)),
      ]),
    );
  }

  @override
  Widget build(BuildContext context) {
    return ListDetail<int>(
      selected: null,
      listWidth: 380,
      detailTitle: (id) => 'Run $id',
      empty: const EmptyState(icon: Icons.play_circle_outline, title: 'No run selected', message: 'Pick a run to see its jobs and its log.'),
      list: _list,
      detail: (ctx, id) => RunView(folder: folder, id: id, onChanged: _loadRuns),
    );
  }
}

/// One workflow run: its jobs and steps, its log (the failed steps first), rerun / cancel, the GitHub link. An active
/// run is read again every 5 s while shown.
class RunView extends StatefulWidget {
  const RunView({super.key, required this.folder, required this.id, this.onChanged});
  final String folder;
  final int id;
  final VoidCallback? onChanged;
  @override
  State<RunView> createState() => _RunViewState();
}

class _RunViewState extends State<RunView> {
  Map<String, dynamic>? _view;
  String? _error;
  String _log = 'The log of the run (the failed steps first)';
  bool _full = false;
  VisibleTimer? _timer;

  @override
  void initState() {
    super.initState();
    _load(withLog: true);
    _timer = VisibleTimer(this, const Duration(seconds: 5), () {
      if (asMap(_view?['run'])['active'] == true) _load(withLog: true);
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _load({bool withLog = false}) async {
    try {
      final v = asMap(await apiOf(context).get('/api/quality/ci/run', query: {'folder': widget.folder, 'id': widget.id}));
      if (!mounted) return;
      final wasActive = asMap(_view?['run'])['active'] == true;
      setState(() {
        _view = v;
        _error = null;
      });
      final active = asMap(v['run'])['active'] == true;
      if (active) {
        setState(() => _log = 'The run is in progress: its log comes when it ends (the view follows it every few seconds).');
      } else if (withLog || wasActive) {
        _loadLog(_full);
      }
    } catch (e) {
      if (mounted) setState(() => _error = 'gh: $e');
    }
  }

  Future<void> _loadLog(bool full) async {
    setState(() {
      _full = full;
      _log = 'Loading the log…';
    });
    try {
      final r = asMap(await apiOf(context).get('/api/quality/ci/log', query: {'folder': widget.folder, 'id': widget.id, 'full': full ? 1 : 0}));
      final t = str(r['text']);
      if (mounted) setState(() => _log = t.trim().isEmpty ? '(empty log)' : t);
    } catch (e) {
      if (mounted) setState(() => _log = 'gh: $e');
    }
  }

  Future<void> _action(String what) async {
    if (what == 'cancel' && !await confirm(context, 'Cancel the run', message: 'Stop this workflow run on GitHub?', ok: 'Cancel the run', danger: true)) return;
    if (!mounted) return;
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/quality/ci/action', {'folder': widget.folder, 'id': widget.id, 'what': what}), done: what == 'cancel' ? 'Run cancelled' : 'Rerunning');
    if (r == null) return;
    Future.delayed(const Duration(seconds: 2), () => widget.onChanged?.call());
    Future.delayed(const Duration(milliseconds: 2500), () {
      if (mounted) _load();
    });
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (_view == null) return _error != null ? ErrorView(error: _error!, onRetry: () => _load(withLog: true)) : const LoadingView();
    final r = asMap(_view!['run']);
    final jobs = asList(_view!['jobs']).map(asMap).toList();
    final (ic, color) = runStateMark(context, str(r['state']));
    final dur = str(r['duration']);
    return RefreshIndicator(
      onRefresh: () => _load(withLog: true),
      child: ListView(padding: EdgeInsets.all(pagePadding(context)), children: [
        Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Padding(padding: const EdgeInsets.only(top: 2), child: Icon(ic, color: color)),
          const SizedBox(width: 8),
          Expanded(child: Text(str(r['title']), style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600))),
        ]),
        const SizedBox(height: 4),
        Text('${r['workflow']} #${r['number']} · ${r['branch']} · ${r['state']}${dur.isNotEmpty ? ' · $dur' : ''}', style: TextStyle(color: nx.muted, fontSize: 12.5)),
        if (_error != null) Note(_error!, error: true, padding: const EdgeInsets.only(top: 6)),
        const SizedBox(height: 6),
        Wrap(spacing: 8, runSpacing: 4, children: [
          OutlinedButton.icon(icon: const Icon(Icons.replay, size: 18), label: const Text('Rerun'), onPressed: () => _action('rerun')),
          OutlinedButton(onPressed: () => _action('rerun-failed'), child: const Text('Rerun failed jobs')),
          if (r['active'] == true) OutlinedButton(style: OutlinedButton.styleFrom(foregroundColor: nx.bad), onPressed: () => _action('cancel'), child: const Text('Cancel')),
          OutlinedButton(onPressed: r['active'] == true ? null : () => _loadLog(true), child: const Text('Full log')),
          if (str(r['url']).isNotEmpty) TextButton.icon(icon: const Icon(Icons.open_in_new, size: 18), label: const Text('GitHub'), onPressed: () => openLink(context, str(r['url']))),
        ]),
        const SizedBox(height: 8),
        for (final j in jobs) _job(j),
        const SizedBox(height: 8),
        Row(children: [
          Expanded(child: Text(_full ? 'Full log' : 'Log', style: const TextStyle(fontWeight: FontWeight.w600))),
          IconButton(icon: const Icon(Icons.open_in_full), tooltip: 'Open', onPressed: () => showTextSheet(context, title: str(r['title']), text: _log, subtitle: _full ? 'Full log' : 'Log')),
          IconButton(icon: const Icon(Icons.copy), tooltip: 'Copy', onPressed: () => copyText(context, _log)),
        ]),
        MonoBlock(_log.length > 200000 ? '${_log.substring(_log.length - 200000)}\n\n(the start is cut: Open or Copy shows all of it)' : _log, maxHeight: 520),
      ]),
    );
  }

  Widget _job(Map<String, dynamic> j) {
    final nx = Nx.of(context);
    final (ic, color) = runStateMark(context, str(j['state']));
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 4),
      child: Padding(
        padding: const EdgeInsets.all(10),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Row(children: [
            Icon(ic, color: color, size: 18),
            const SizedBox(width: 6),
            Expanded(child: Text(str(j['name']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
            Text(str(j['duration']), style: TextStyle(color: nx.muted, fontSize: 12)),
          ]),
          for (final s in asList(j['steps']).map(asMap))
            Padding(
              padding: const EdgeInsets.only(left: 6, top: 4),
              child: Row(children: [
                Icon(runStateMark(context, str(s['state'])).$1, size: 14, color: runStateMark(context, str(s['state'])).$2),
                const SizedBox(width: 6),
                Expanded(child: Text('${s['number']}. ${s['name']}', style: TextStyle(fontSize: 13, color: s['state'] == 'failure' ? nx.bad : nx.text2))),
              ]),
            ),
        ]),
      ),
    );
  }
}
