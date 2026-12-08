// Background tasks: the actions of an item (Log, Open, Retry, Cancel / Stop, stop one process of an agent), its detail
// page and its log (followed while it runs).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import '../../shell/menus.dart';
import 'tasks_model.dart';

final Set<String> _menuKeys = {for (final m in menus) m.key};

String? openMenu(TaskItem t) => openMenuOf(t, _menuKeys);

/// POST an action, a toast, the list again.
Future<void> taskCall(BuildContext context, TasksModel m, String path, String done) async {
  await run(context, () => apiOf(context).post(path), done: done);
  await m.load();
}

Future<void> cancelTask(BuildContext context, TasksModel m, TaskItem t) async {
  final (title, message) = switch (t.kind) {
    'job' => ('Cancel ${t.title}?', '${[t.sourceLabel, t.target].where((s) => s.isNotEmpty).join(' · ')}. The job stops; what it did so far may stay.'),
    'agent' => ('Stop the agent ${t.title}?', 'Its CLI and everything it started (builds, tests, servers) are stopped.'),
    'scheduled' => ('Cancel the run of ${t.title}?', 'The run in progress stops; the schedule stays.'),
    'service' => ('${t.stopLabel} ${t.title}?', '${t.sourceLabel} · ${t.subtitle.isNotEmpty ? t.subtitle : t.target}'),
    _ => ('Stop ${t.title}?', ''),
  };
  if (!await confirm(context, title, message: message.isEmpty ? null : message, ok: t.stopLabel, danger: true)) return;
  if (!context.mounted) return;
  await taskCall(context, m, taskPath(t.id, '/cancel'), t.kind == 'job' ? 'Cancelling…' : 'Stopping…');
}

Future<void> retryTask(BuildContext context, TasksModel m, TaskItem t) => taskCall(context, m, taskPath(t.id, '/retry'), 'Started again.');

Future<void> stopChild(BuildContext context, TasksModel m, TaskItem t, Map<String, dynamic> c) async {
  final pid = c['pid'];
  final cmd = '${(c['cmd'] ?? '').toString().isNotEmpty ? c['cmd'] : c['name'] ?? ''}';
  if (!await confirm(context, 'Stop process $pid?', message: '$cmd\n\nIt gets SIGTERM, as from the terminal. The agent keeps running.', ok: 'Stop', danger: true)) return;
  if (!context.mounted) return;
  await taskCall(context, m, taskPath(t.id, '/children/$pid/stop'), 'Process $pid stopped.');
}

void openTaskSource(BuildContext context, TaskItem t) {
  final key = openMenu(t);
  if (key == null) return;
  // an agent: its own page in Workspace (web: openTarget('agent:ID'))
  if (t.kind == 'agent' && t.id.startsWith('agent:')) return Shell.open(context, 'agents', target: t.id.substring('agent:'.length));
  Shell.open(context, key);
}

void showTaskLog(BuildContext context, TasksModel m, TaskItem t) {
  Navigator.of(context).push(MaterialPageRoute(builder: (_) => TaskLogPage(model: m, id: t.id, title: '${t.sourceLabel} · ${t.title}')));
}

/// The actions of an item, for its ⋮ / long-press sheet and its detail.
List<PageAction> taskActions(BuildContext context, TasksModel m, TaskItem t, {VoidCallback? onSelect, VoidCallback? onDetail}) {
  final open = openMenu(t);
  return [
    if (onDetail != null) PageAction(Icons.info_outline, 'Details', onDetail),
    if (t.hasLog) PageAction(Icons.article_outlined, 'Log', () => showTaskLog(context, m, t)),
    if (open != null) PageAction(Icons.open_in_new, 'Open ${t.openLabel.isNotEmpty ? t.openLabel : menuOf(open).title}', () => openTaskSource(context, t)),
    if (t.canRetry) PageAction(Icons.replay, 'Retry', () => retryTask(context, m, t)),
    if (onSelect != null && t.selectable) PageAction(Icons.checklist, 'Select', onSelect),
    PageAction(Icons.copy, 'Copy name', () => copyText(context, t.title)),
    if (t.canCancel) PageAction(t.kind == 'job' ? Icons.cancel_outlined : Icons.stop_circle_outlined, t.stopLabel, () => cancelTask(context, m, t), primary: true),
  ];
}

// ---------------------------------------------------------------- detail

class TaskDetail extends StatefulWidget {
  const TaskDetail({super.key, required this.model, required this.id});
  final TasksModel model;
  final String id;
  @override
  State<TaskDetail> createState() => _TaskDetailState();
}

class _TaskDetailState extends State<TaskDetail> {
  bool _shown() => mounted && TickerMode.valuesOf(context).enabled;

  @override
  void initState() {
    super.initState();
    widget.model.addViewer(_shown);
  }

  @override
  void dispose() {
    widget.model.removeViewer(_shown);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.model,
      builder: (context, _) {
        final m = widget.model;
        final t = m.find(widget.id);
        if (t == null) {
          return const EmptyState(icon: Icons.task_alt, title: 'Not listed any more', message: 'This item ended and left the list (the history keeps 24 hours).');
        }
        return _body(context, m, t);
      },
    );
  }

  Widget _body(BuildContext context, TasksModel m, TaskItem t) {
    final nx = Nx.of(context);
    final now = DateTime.now().millisecondsSinceEpoch;
    final color = stateColor(context, t);
    final line = taskLine(t, now);
    final res = taskResources(t);
    final open = openMenu(t);
    final buttons = <Widget>[
      if (t.hasLog) FilledButton.tonalIcon(onPressed: () => showTaskLog(context, m, t), icon: const Icon(Icons.article_outlined), label: const Text('Log')),
      if (open != null) FilledButton.tonalIcon(onPressed: () => openTaskSource(context, t), icon: const Icon(Icons.open_in_new), label: const Text('Open')),
      if (t.canRetry) FilledButton.tonalIcon(onPressed: () => retryTask(context, m, t), icon: const Icon(Icons.replay), label: const Text('Retry')),
      if (t.canCancel)
        FilledButton.icon(
          style: FilledButton.styleFrom(backgroundColor: nx.bad, foregroundColor: Colors.white),
          onPressed: () => cancelTask(context, m, t),
          icon: Icon(t.kind == 'job' ? Icons.cancel_outlined : Icons.stop_circle_outlined),
          label: Text(t.stopLabel),
        ),
    ];
    final pad = pagePadding(context);
    return MaxWidth(
      child: ListView(padding: EdgeInsets.fromLTRB(0, pad, 0, pad + 16), children: [
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16),
          child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Container(
              padding: const EdgeInsets.all(10),
              decoration: BoxDecoration(color: color.withValues(alpha: 0.14), borderRadius: BorderRadius.circular(12)),
              child: Icon(taskIcon(t), color: color),
            ),
            const Gap.h(12),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(t.title, style: const TextStyle(fontSize: 18, fontWeight: FontWeight.w600)),
                const Gap(4),
                Wrap(spacing: 6, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  StatusChip(stateText(t), color: color),
                  if (t.sourceLabel.isNotEmpty) Text(t.sourceLabel, style: TextStyle(color: nx.text2, fontSize: 13)),
                ]),
              ]),
            ),
          ]),
        ),
        const Gap(12),
        if (buttons.isNotEmpty)
          Padding(padding: const EdgeInsets.symmetric(horizontal: 16), child: Wrap(spacing: 8, runSpacing: 8, children: buttons)),
        const Gap(8),
        if (t.kind == 'job' && t.active)
          Section(title: 'Progress', children: [
            ClipRRect(
              borderRadius: BorderRadius.circular(4),
              child: LinearProgressIndicator(value: t.progress, minHeight: 8, backgroundColor: nx.panel2),
            ),
            const Gap(6),
            if (t.progress != null) Text('${(t.progress! * 100).round()}%', style: TextStyle(color: nx.text2)),
            if (line.isNotEmpty) Text(line, style: TextStyle(color: nx.text2, fontSize: 13)),
          ]),
        Section(title: 'Details', children: [
          if (t.target.isNotEmpty) KV('Target', t.target),
          if (t.subtitle.isNotEmpty) KV('About', t.subtitle),
          if (t.status.isNotEmpty) KV('Status', t.status),
          KV('Kind', switch (t.kind) { 'job' => 'Long job', 'service' => 'Service', 'agent' => 'AI agent', 'scheduled' => 'Scheduled', _ => t.kind }),
          if (t.kind == 'scheduled' && t.schedule.isNotEmpty) KV('Schedule', t.schedule, mono: true),
          if (t.nextRunMs != null) KV('Next run', '${clockMs(t.nextRunMs!, now)} (${untilMs(t.nextRunMs!, now)})'),
          if (t.doneBytes != null && t.totalBytes != null && t.rateUnit == 'B') KV('Transferred', '${fmtBytes(t.doneBytes)} of ${fmtBytes(t.totalBytes)}'),
          if (t.active && t.rate > 0) KV('Rate', fmtRate(t.rate, t.rateUnit)),
          if (t.active && t.eta != null) KV('Time left', fmtDuration(t.eta!)),
          if (t.startedMs != null) KV(t.kind == 'job' ? 'Started' : 'Since', '${clockMs(t.startedMs!, now)} · ${agoMs(t.startedMs!, now)}'),
          if (t.finishedMs != null) KV('Ended', '${clockMs(t.finishedMs!, now)} · ${agoMs(t.finishedMs!, now)}'),
          if (t.startedMs != null) KV(t.finishedMs != null ? 'Took' : 'Running for', fmtDuration(((t.finishedMs ?? now) - t.startedMs!) / 1000)),
          if (res.isNotEmpty) KV('Resources', res),
          if (t.j['pids'] is List && (t.j['pids'] as List).isNotEmpty) KV('PIDs', (t.j['pids'] as List).join(', '), mono: true),
          KV('Id', t.id, mono: true, copy: true),
        ]),
        if (t.error.isNotEmpty) Section(title: 'Error', children: [MonoBlock(t.error, maxHeight: 240)]),
        if (t.lastRuns.isNotEmpty)
          Section(title: 'Last runs', children: [
            for (final r in t.lastRuns)
              ListTile(
                contentPadding: EdgeInsets.zero,
                dense: true,
                leading: Icon(r['ok'] == true ? Icons.check_circle_outline : Icons.cancel_outlined, color: r['ok'] == true ? nx.good : nx.bad),
                title: Text(r['at'] is num ? '${clockMs((r['at'] as num).toInt(), now)} · ${agoMs((r['at'] as num).toInt(), now)}' : ''),
                subtitle: '${r['text'] ?? ''}'.isEmpty ? null : Text('${r['text']}', maxLines: 3, overflow: TextOverflow.ellipsis),
              ),
          ]),
        if (t.kind == 'agent' && t.children.isNotEmpty)
          Section(title: 'Processes (${t.children.length})', children: [
            for (final c in t.children)
              ListTile(
                contentPadding: EdgeInsets.zero,
                title: Text('${(c['cmd'] ?? '').toString().isNotEmpty ? c['cmd'] : c['name'] ?? ''}',
                    maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontFamily: mono, fontSize: 12.5)),
                subtitle: Text('PID ${c['pid']} · CPU ${c['cpu'] is num ? '${(c['cpu'] as num).round()}%' : '–'} · RAM ${fmtBytes(c['rss'] as num?)}'),
                trailing: t.canCancel
                    ? IconButton(
                        tooltip: 'Stop this process',
                        icon: Icon(Icons.stop_circle_outlined, color: nx.bad),
                        onPressed: () => stopChild(context, m, t, c),
                      )
                    : null,
              ),
          ]),
      ]),
    );
  }
}

// ---------------------------------------------------------------- log

/// The end of an item's log; reloaded every 2 s while it runs and "Follow" is on.
class TaskLogPage extends StatefulWidget {
  const TaskLogPage({super.key, required this.model, required this.id, required this.title});
  final TasksModel model;
  final String id, title;
  @override
  State<TaskLogPage> createState() => _TaskLogPageState();
}

class _TaskLogPageState extends State<TaskLogPage> {
  String _text = '';
  Object? _error;
  bool _loaded = false, _follow = true, _wrap = true, _loading = false;
  Timer? _timer;
  final _scroll = ScrollController();
  bool _shown() => mounted && TickerMode.valuesOf(context).enabled;

  @override
  void initState() {
    super.initState();
    widget.model.addViewer(_shown);
    _load();
    _timer = Timer.periodic(const Duration(seconds: 2), (_) {
      final t = widget.model.find(widget.id);
      if (_follow && (t?.active ?? false) && AppState.instance.foreground && _shown()) _load();
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    widget.model.removeViewer(_shown);
    _scroll.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    if (_loading) return;
    _loading = true;
    try {
      final r = await apiOf(context).get(taskPath(widget.id, '/log'));
      if (!mounted) return;
      final text = r is Map ? '${r['text'] ?? ''}' : '${r ?? ''}';
      final changed = text != _text;
      setState(() {
        _text = text;
        _error = null;
        _loaded = true;
      });
      if (changed && _follow) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (_scroll.hasClients) _scroll.jumpTo(_scroll.position.maxScrollExtent);
        });
      }
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = e;
          _loaded = true;
        });
      }
    } finally {
      _loading = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: widget.model,
      builder: (context, _) {
        final running = widget.model.find(widget.id)?.active ?? false;
        Widget body;
        if (!_loaded) {
          body = const LoadingView();
        } else if (_error != null && _text.isEmpty) {
          body = ErrorView(error: _error!, onRetry: _load);
        } else {
          final text = SelectableText(_text.isEmpty ? '(empty)' : _text,
              style: TextStyle(fontFamily: mono, fontSize: 12, height: 1.35, color: nx.text));
          body = RefreshIndicator(
            onRefresh: _load,
            child: Scrollbar(
              controller: _scroll,
              child: SingleChildScrollView(
                controller: _scroll,
                physics: const AlwaysScrollableScrollPhysics(),
                padding: const EdgeInsets.all(12),
                child: _wrap ? text : SingleChildScrollView(scrollDirection: Axis.horizontal, child: text),
              ),
            ),
          );
        }
        return NxPage(
          title: 'Log',
          subtitle: widget.title,
          actions: [
            if (running)
              PageAction(_follow ? Icons.pause_circle_outline : Icons.play_circle_outline, _follow ? 'Stop following' : 'Follow', () => setState(() => _follow = !_follow), primary: true),
            PageAction(Icons.copy, 'Copy', () => copyText(context, _text)),
            PageAction(Icons.refresh, 'Refresh', _load),
            PageAction(_wrap ? Icons.wrap_text : Icons.notes, _wrap ? 'No line wrap' : 'Wrap lines', () => setState(() => _wrap = !_wrap)),
            PageAction(Icons.vertical_align_bottom, 'Go to the end', () {
              if (_scroll.hasClients) _scroll.jumpTo(_scroll.position.maxScrollExtent);
            }),
          ],
          body: Container(color: nx.field, child: body),
        );
      },
    );
  }
}
