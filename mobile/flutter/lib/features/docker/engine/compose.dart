// Compose projects (server 0.5.3, GET/POST …/compose): the Compose tab lists them from their containers' labels
// (folder, files, services); each project's menu (also on its header in Containers): Up (compose up -d) and Pull run
// the compose CLI on that host in a session of the Sessions tab (its output live, a password prompt answerable);
// Start, Stop, Restart and Down (containers and networks removed, volumes kept) go through the engine; Logs shows the
// last lines of all its containers, merged by time.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../../core/api.dart';
import '../../../core/responsive.dart';
import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import 'engine_controller.dart';
import 'engine_page.dart';
import 'net.dart';

String _url(EngineController c, String project, [String rest = '']) => '${c.base()}/compose/${Uri.encodeComponent(project)}$rest';

/// What is missing on an older server.
const _needsServer = 'Compose needs Neximus 0.5.3 on the server: update it, then try again.';

String _err(Object e) => e is ApiError && (e.status == 404 || e.status == 405) && !e.message.contains('Compose project') ? _needsServer : '$e';

void showComposeActions(BuildContext context, EngineController c, String project, {VoidCallback? changed}) {
  showActions(context, title: 'Compose project $project', actions: [
    PageAction(Icons.upload_outlined, 'Up (compose up -d)', () => composeAction(context, c, project, 'up', changed: changed)),
    PageAction(Icons.download_outlined, 'Pull the images', () => composeAction(context, c, project, 'pull', changed: changed)),
    PageAction(Icons.play_arrow, 'Start', () => composeAction(context, c, project, 'start', changed: changed)),
    PageAction(Icons.stop, 'Stop', () => composeAction(context, c, project, 'stop', changed: changed)),
    PageAction(Icons.restart_alt, 'Restart', () => composeAction(context, c, project, 'restart', changed: changed)),
    PageAction(Icons.article_outlined, 'Logs', () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => ComposeLogsPage(c: c, project: project)))),
    PageAction(Icons.delete_outline, 'Down…', () => composeAction(context, c, project, 'down', changed: changed)),
  ]);
}

const _done = {'start': 'started', 'stop': 'stopped', 'restart': 'restarted', 'down': 'removed'};

Future<void> composeAction(BuildContext context, EngineController c, String project, String action, {VoidCallback? changed}) async {
  if (action == 'down' &&
      !await confirm(context, 'Down $project?',
          message: 'Its containers are stopped and deleted, and its networks too. Its volumes and images stay; Up makes the containers again from its compose files.',
          ok: 'Down',
          danger: true)) {
    return;
  }
  final a = c.api;
  if (a == null) return;
  try {
    final r = await c.busy('compose:$project', () async {
      try {
        return await a.post(_url(c, project, '/$action'));
      } catch (e) {
        throw ApiError(_err(e));
      }
    });
    if (!context.mounted) return;
    if (r is Map && (action == 'up' || action == 'pull')) {
      // the compose CLI runs in a terminal session: shown in the Sessions tab
      Navigator.of(context).popUntil((r) => r.isFirst);
      c.showSession(r.cast<String, dynamic>());
    } else if (_done[action] != null && !c.pending.contains('compose:$project')) {
      toast(context, '$project ${_done[action]}');
    }
  } finally {
    c.refresh();
    changed?.call();
  }
}

/// The Compose tab: the projects of the chosen host.
class ComposeTab extends StatefulWidget {
  const ComposeTab({super.key, required this.c});
  final EngineController c;
  @override
  State<ComposeTab> createState() => _ComposeTabState();
}

class _ComposeTabState extends State<ComposeTab> with AutomaticKeepAliveClientMixin {
  EngineController get c => widget.c;
  List<J>? _projects;
  Object? _error;
  bool _loading = false;
  String? _loadedFor;

  @override
  bool get wantKeepAlive => true;

  @override
  void initState() {
    super.initState();
    c.addListener(_changed);
    _changed();
  }

  @override
  void dispose() {
    c.removeListener(_changed);
    super.dispose();
  }

  /// Loads again when the host or its containers changed (the engine's revision).
  void _changed() {
    final key = '${c.hostId}#${c.revision}#${c.connected}';
    if (key != _loadedFor && c.connected) {
      _loadedFor = key;
      _load();
    } else if (!c.connected && _projects != null) {
      setState(() => _projects = null);
    }
  }

  Future<void> _load() async {
    final a = c.api;
    if (a == null || _loading) return;
    _loading = true;
    try {
      final r = await a.get('${c.base()}/compose', timeout: const Duration(minutes: 1));
      if (mounted) {
        setState(() {
          _projects = asList(r);
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = _err(e));
    } finally {
      _loading = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    if (!c.connected) return OfflineView(c: c);
    final list = _projects;
    if (_error != null && list == null) return ErrorView(error: _error!, onRetry: _load);
    if (list == null) return const LoadingView(label: 'Compose projects');
    if (list.isEmpty) {
      return RefreshIndicator(
        onRefresh: _load,
        child: ListView(children: const [
          EmptyState(icon: Icons.layers_outlined, title: 'No Compose projects', message: 'Projects show up here once their containers exist (made with docker compose up or podman compose up).'),
        ]),
      );
    }
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView.builder(
        padding: const EdgeInsets.only(bottom: 88),
        itemCount: list.length,
        itemBuilder: (_, i) => _ProjectCard(c: c, p: list[i], changed: _load),
      ),
    );
  }
}

class _ProjectCard extends StatelessWidget {
  const _ProjectCard({required this.c, required this.p, required this.changed});
  final EngineController c;
  final J p;
  final VoidCallback changed;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final name = str(p['name']);
    final running = numOf(p['running']).toInt(), total = numOf(p['total']).toInt();
    final busy = c.pending.contains('compose:$name');
    final color = running == 0 ? nx.muted : (running == total ? nx.good : nx.warn);
    final files = strList(p['configFiles']);
    final dir = str(p['workingDir']);
    return Card(
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: () => showComposeActions(context, c, name, changed: changed),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(14, 10, 6, 8),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              Icon(Icons.layers_outlined, size: 18, color: nx.accent2),
              const Gap.h(8),
              Expanded(child: Text(name, style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
              if (busy) const Padding(padding: EdgeInsets.only(right: 8), child: SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2))),
              StatusChip('$running/$total running', color: color),
              IconButton(icon: const Icon(Icons.more_vert, size: 20), tooltip: 'Actions', onPressed: () => showComposeActions(context, c, name, changed: changed)),
            ]),
            if (dir.isNotEmpty) Text(dir, style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text2), overflow: TextOverflow.ellipsis),
            if (files.isNotEmpty)
              Text(files.map((f) => f.startsWith('$dir/') ? f.substring(dir.length + 1) : f).join(', '), style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted), overflow: TextOverflow.ellipsis),
            const Gap(6),
            Wrap(spacing: 6, runSpacing: 6, children: [
              for (final s in asList(p['services']))
                Tag('${str(s['name']).isEmpty ? '?' : str(s['name'])}${asList(s['containers']).length > 1 ? ' ×${asList(s['containers']).length}' : ''}'),
            ]),
            const Gap(4),
            Row(mainAxisAlignment: MainAxisAlignment.end, children: [
              TextButton.icon(onPressed: busy ? null : () => composeAction(context, c, name, 'up', changed: changed), icon: const Icon(Icons.upload_outlined, size: 18), label: const Text('Up')),
              TextButton.icon(onPressed: busy ? null : () => composeAction(context, c, name, 'restart', changed: changed), icon: const Icon(Icons.restart_alt, size: 18), label: const Text('Restart')),
              TextButton.icon(
                onPressed: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => ComposeLogsPage(c: c, project: name))),
                icon: const Icon(Icons.article_outlined, size: 18),
                label: const Text('Logs'),
              ),
            ]),
          ]),
        ),
      ),
    );
  }
}

/// The last lines of every container of a project, merged by time ("service | line"); read again every 5 s while
/// Follow is on.
class ComposeLogsPage extends StatefulWidget {
  const ComposeLogsPage({super.key, required this.c, required this.project});
  final EngineController c;
  final String project;
  @override
  State<ComposeLogsPage> createState() => _ComposeLogsPageState();
}

class _ComposeLogsPageState extends State<ComposeLogsPage> {
  String? _text;
  Object? _error;
  int _tail = 200;
  bool _follow = false;
  bool _loading = false;
  Timer? _timer;
  final _scroll = ScrollController();

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _timer?.cancel();
    _scroll.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    final a = widget.c.api;
    if (a == null || _loading) return;
    _loading = true;
    final atEnd = !_scroll.hasClients || _scroll.position.pixels >= _scroll.position.maxScrollExtent - 40;
    try {
      final r = await a.get(_url(widget.c, widget.project, '/logs'), query: {'tail': '$_tail'}, timeout: const Duration(minutes: 1));
      if (!mounted) return;
      setState(() {
        _text = str(asMap(r)['text']);
        _error = null;
      });
      if (atEnd) WidgetsBinding.instance.addPostFrameCallback((_) => _scroll.hasClients ? _scroll.jumpTo(_scroll.position.maxScrollExtent) : null);
    } catch (e) {
      if (mounted) setState(() => _error = _err(e));
    } finally {
      _loading = false;
    }
  }

  void _setFollow(bool on) {
    setState(() => _follow = on);
    _timer?.cancel();
    _timer = on ? Timer.periodic(const Duration(seconds: 5), (_) => _load()) : null;
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final text = _text;
    return NxPage(
      title: 'Logs of ${widget.project}',
      subtitle: 'last $_tail lines of each container',
      actions: [
        PageAction(_follow ? Icons.pause : Icons.play_arrow, _follow ? 'Stop following' : 'Follow (every 5 s)', () => _setFollow(!_follow), primary: _follow),
        PageAction(Icons.refresh, 'Refresh', _load),
      ],
      body: Column(children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
          child: SegmentedButton<int>(
            segments: const [
              ButtonSegment(value: 100, label: Text('100')),
              ButtonSegment(value: 200, label: Text('200')),
              ButtonSegment(value: 500, label: Text('500')),
              ButtonSegment(value: 1000, label: Text('1000')),
            ],
            selected: {_tail},
            onSelectionChanged: (s) {
              setState(() => _tail = s.first);
              _load();
            },
          ),
        ),
        Expanded(
          child: _error != null && text == null
              ? ErrorView(error: _error!, onRetry: _load)
              : text == null
                  ? const LoadingView(label: 'the logs')
                  : text.isEmpty
                      ? const EmptyState(icon: Icons.article_outlined, title: 'No log lines')
                      : Container(
                          color: nx.panel2,
                          child: SingleChildScrollView(
                            controller: _scroll,
                            padding: const EdgeInsets.all(10),
                            child: SelectableText(text, style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.text, height: 1.35)),
                          ),
                        ),
        ),
      ]),
    );
  }
}
