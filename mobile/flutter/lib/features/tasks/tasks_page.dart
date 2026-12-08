// Background tasks (web/js/tasks.js): what the Neximus server does in the background, in five sections: long jobs
// (pulls, transfers, downloads, installs, backups, flow runs), its own services, the AI agents with their process
// trees, what it runs on a schedule (Publish flows, SQL tasks) and the history of the last 24 h. Totals of CPU / RAM
// on top, a search, a filter by section, "Notify when a long job ends", "Clear finished".
// Each item: Log (followed while it runs), Open (the menu it came from), Retry, Cancel / Stop (asks first); one
// process of an agent can be stopped alone. Select mode: Retry / Cancel-Stop several at once.
// Live: loaded again when /ws/events "tasks" changes and every 3 s while shown. Phones: cards that open a detail page;
// tablets: list and detail side by side.
import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'tasks_detail.dart';
import 'tasks_model.dart';

class TasksPage extends StatefulWidget {
  const TasksPage({super.key});
  @override
  State<TasksPage> createState() => _TasksPageState();
}

class _TasksPageState extends State<TasksPage> {
  late final TasksModel _m = TasksModel(() => AppState.instance.api);
  bool _shown() => mounted && TickerMode.valuesOf(context).enabled;
  final ValueNotifier<dynamic> _event = AppState.instance.events.watch('tasks');

  String _q = '';
  /// the section shown and the folded sections: remembered (Prefs 'tasks.show', 'tasks.folded')
  String _show = Prefs.str('tasks.show') ?? 'all';
  final Set<String> _folded = {for (final f in (Prefs.json('tasks.folded') as List? ?? const [])) '$f'};
  bool _selecting = false;
  final Set<String> _picked = {};
  String? _current;

  @override
  void initState() {
    super.initState();
    _m.addViewer(_shown);
    _m.addListener(_changed);
    _event.addListener(_m.poke);
    _m.load();
  }

  @override
  void dispose() {
    _event.removeListener(_m.poke);
    _m.removeListener(_changed);
    _m.removeViewer(_shown);
    _m.dispose();
    super.dispose();
  }

  void _changed() {
    if (!mounted) return;
    // what was picked and cannot be acted on any more leaves the selection
    _picked.removeWhere((id) => !(_m.find(id)?.selectable ?? false));
    setState(() {});
  }

  // ---------------------------------------------------------------- page actions

  Future<void> _setNotify(bool on) async {
    final r = await run(context, () => apiOf(context).put('/api/tasks/notify', {'on': on}),
        done: on ? 'A notification when a long job ends.' : 'No notifications of background tasks.');
    if (r != null) await _m.load();
  }

  Future<void> _clear() async {
    if (!await confirm(context, 'Clear finished?',
        message: 'Empties the history and forgets the finished jobs the menus keep (finished transfers, pulls, backups…). What runs is not touched.', ok: 'Clear')) {
      return;
    }
    if (!mounted) return;
    await taskCall(context, _m, '/api/tasks/history/clear', 'Cleared.');
  }

  void _toggleSelect([String? first]) => setState(() {
        _selecting = !_selecting || first != null;
        _picked.clear();
        if (first != null) _picked.add(first);
      });

  Future<void> _bulk(String what) async {
    final items = [for (final id in _picked) ?_m.find(id)];
    final can = items.where((t) => what == 'retry' ? t.canRetry : t.canCancel).toList();
    final skipped = items.length - can.length;
    if (can.isEmpty) {
      toast(context, what == 'retry' ? 'None of the selected can be run again.' : 'None of the selected runs.', error: true);
      return;
    }
    final agents = can.where((t) => t.kind == 'agent').length;
    final ok = await confirm(
      context,
      what == 'retry' ? 'Retry ${can.length} item${can.length == 1 ? '' : 's'}?' : 'Cancel / stop ${can.length} item${can.length == 1 ? '' : 's'}?',
      message: [
        if (what != 'retry') 'Jobs are cancelled (what they did so far may stay); services, agents and processes are stopped.',
        if (what != 'retry' && agents > 0) '$agents agent${agents == 1 ? '' : 's'}: its CLI and everything it started stop.',
        if (skipped > 0) '$skipped selected item${skipped == 1 ? '' : 's'} cannot be ${what == 'retry' ? 'run again' : 'stopped'} and stay as they are.',
        for (final t in can.take(8)) '• ${t.title}${t.sourceLabel.isNotEmpty ? ' (${t.sourceLabel})' : ''}',
        if (can.length > 8) '… and ${can.length - 8} more',
      ].join('\n'),
      ok: what == 'retry' ? 'Retry' : 'Cancel / Stop',
      danger: what != 'retry',
    );
    if (!ok || !mounted) return;
    final api = apiOf(context);
    final errors = <String>[];
    for (final t in can) {
      try {
        await api.post(taskPath(t.id, what == 'retry' ? '/retry' : '/cancel'));
      } catch (e) {
        errors.add('${t.title}: $e');
      }
    }
    if (!mounted) return;
    if (errors.isEmpty) {
      toast(context, what == 'retry' ? 'Started again: ${can.length}.' : 'Stopping: ${can.length}.');
    } else {
      toast(context, '${can.length - errors.length} of ${can.length} done. ${errors.first}', error: true);
    }
    setState(() {
      _selecting = false;
      _picked.clear();
    });
    await _m.load();
  }

  // ---------------------------------------------------------------- build

  @override
  Widget build(BuildContext context) {
    final at = _m.at;
    final notify = _m.notify;
    return NxPage(
      title: _selecting ? '${_picked.length} selected' : 'Background tasks',
      subtitle: _selecting || at == null ? null : 'updated ${clockMs(at, DateTime.now().millisecondsSinceEpoch)}',
      actions: _selecting
          ? [
              PageAction(Icons.replay, 'Retry selected', _picked.isEmpty ? null : () => _bulk('retry'), primary: true),
              PageAction(Icons.stop_circle_outlined, 'Cancel / Stop selected', _picked.isEmpty ? null : () => _bulk('cancel'), primary: true),
              PageAction(Icons.select_all, 'Select all shown', () => setState(() => _picked.addAll(_shownItems().where((t) => t.selectable).map((t) => t.id)))),
              PageAction(Icons.close, 'Done', () => _toggleSelect()),
            ]
          : [
              PageAction(Icons.refresh, 'Refresh', _m.load, primary: true),
              PageAction(Icons.checklist, 'Select', () => _toggleSelect()),
              PageAction(notify ? Icons.notifications_active_outlined : Icons.notifications_off_outlined,
                  notify ? 'Notify when a long job ends: on' : 'Notify when a long job ends: off', _m.data == null ? null : () => _setNotify(!notify)),
              PageAction(Icons.cleaning_services_outlined, 'Clear finished', _clear),
            ],
      body: ListDetail<String>(
        selected: null,
        listWidth: 400,
        detailTitle: (id) => _m.find(id)?.title ?? 'Task',
        empty: const EmptyState(icon: Icons.task_alt, title: 'Select an item', message: 'Its details, log and actions show here.'),
        list: (context, open) => _list(context, (id) {
          setState(() => _current = id);
          open(id);
        }),
        detail: (context, id) => TaskDetail(model: _m, id: id),
      ),
    );
  }

  List<TaskItem> _shownItems() => [
        for (final s in taskSections)
          if ((_show == 'all' || _show == s.key) && !_folded.contains(s.key)) ...sectionItems(_m, s.key).where((t) => taskMatches(t, _q)),
      ];

  Widget _list(BuildContext context, void Function(String id) open) {
    if (_m.data == null) {
      if (_m.error != null) return ErrorView(error: _m.error!, onRetry: _m.load);
      return const LoadingView();
    }
    final nx = Nx.of(context);
    final now = DateTime.now().millisecondsSinceEpoch;
    final wide = MediaQuery.sizeOf(context).width >= 720;
    final slivers = <Widget>[
      SliverToBoxAdapter(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 12, 4),
          child: SearchField(hint: 'Search name, host, state…', onChanged: (v) => setState(() => _q = v.trim().toLowerCase())),
        ),
      ),
      SliverToBoxAdapter(child: _filters(context)),
      SliverToBoxAdapter(child: _totals(context)),
      if (_m.error != null)
        SliverToBoxAdapter(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 4),
            child: Row(children: [
              Icon(Icons.cloud_off, size: 16, color: nx.warn),
              const Gap.h(6),
              Expanded(child: Text('Could not refresh: ${_m.error}', style: TextStyle(color: nx.warn, fontSize: 12.5), maxLines: 2, overflow: TextOverflow.ellipsis)),
            ]),
          ),
        ),
    ];
    for (final s in taskSections) {
      if (_show != 'all' && _show != s.key) continue;
      final list = sectionItems(_m, s.key).where((t) => taskMatches(t, _q)).toList();
      final folded = _folded.contains(s.key);
      slivers.add(SliverToBoxAdapter(
        child: InkWell(
          onTap: () {
            setState(() => folded ? _folded.remove(s.key) : _folded.add(s.key));
            Prefs.setJson('tasks.folded', _folded.toList());
          },
          child: Padding(
            padding: const EdgeInsets.fromLTRB(16, 14, 12, 6),
            child: Row(children: [
              Icon(folded ? Icons.chevron_right : Icons.expand_more, size: 20, color: nx.muted),
              const Gap.h(4),
              Expanded(
                child: Text(s.title.toUpperCase(),
                    style: TextStyle(fontSize: 12, letterSpacing: 1, color: nx.muted, fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
              ),
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
                decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(10)),
                child: Text('${list.length}', style: TextStyle(fontSize: 12, color: nx.text2)),
              ),
            ]),
          ),
        ),
      ));
      if (folded) continue;
      if (list.isEmpty) {
        slivers.add(SliverToBoxAdapter(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(20, 2, 20, 8),
            child: Text(_q.isNotEmpty ? 'Nothing matches the search.' : s.empty, style: TextStyle(color: nx.muted, fontSize: 13)),
          ),
        ));
        continue;
      }
      slivers.add(SliverList.builder(
        itemCount: list.length,
        itemBuilder: (context, i) {
          final t = list[i];
          return _TaskCard(
            key: ValueKey('${s.key}/${t.id}'),
            t: t,
            now: now,
            current: wide && _current == t.id,
            selecting: _selecting,
            picked: _picked.contains(t.id),
            onTap: () {
              if (_selecting) {
                if (t.selectable) setState(() => _picked.contains(t.id) ? _picked.remove(t.id) : _picked.add(t.id));
              } else {
                open(t.id);
              }
            },
            onMore: () => showActions(context,
                title: t.title,
                actions: taskActions(context, _m, t, onSelect: () => _toggleSelect(t.id), onDetail: () => open(t.id))),
            onRetry: () => retryTask(context, _m, t),
            onCancel: () => cancelTask(context, _m, t),
          );
        },
      ));
    }
    slivers.add(const SliverToBoxAdapter(child: Gap(80)));
    return RefreshIndicator(onRefresh: _m.load, child: CustomScrollView(physics: const AlwaysScrollableScrollPhysics(), slivers: slivers));
  }

  Widget _filters(BuildContext context) {
    final options = [('all', 'Everything'), for (final s in taskSections) (s.key, s.title)];
    return SizedBox(
      height: 52,
      child: ListView(
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
        children: [
          for (final (key, label) in options)
            Padding(
              padding: const EdgeInsets.only(right: 6),
              child: ChoiceChip(
                label: Text(key == 'all' ? label : '$label  ${sectionItems(_m, key).length}'),
                selected: _show == key,
                onSelected: (_) {
                  setState(() => _show = key);
                  Prefs.setStr('tasks.show', key);
                },
              ),
            ),
        ],
      ),
    );
  }

  Widget _totals(BuildContext context) {
    final nx = Nx.of(context);
    final t = _m.totals;
    int n(String k) => t[k] is num ? (t[k] as num).toInt() : 0;
    final failed = _m.history.where((h) => h.state == 'failed').length;
    Widget chip(String text, {Color? color, IconData? icon}) => StatusChip(text, color: color ?? nx.text2, icon: icon);
    final cpu = t['cpu'];
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 4),
      child: Wrap(spacing: 6, runSpacing: 6, children: [
        chip('${n('jobs')} job${n('jobs') == 1 ? '' : 's'} running', color: n('jobs') > 0 ? nx.accent2 : null, icon: Icons.downloading),
        chip('${n('services')} service${n('services') == 1 ? '' : 's'}', icon: Icons.settings_suggest_outlined),
        chip('${n('agents')} agent${n('agents') == 1 ? '' : 's'}', color: n('agents') > 0 ? nx.good : null, icon: Icons.smart_toy_outlined),
        chip('${n('scheduled')} scheduled', icon: Icons.schedule),
        if (failed > 0) chip('$failed failed (24 h)', color: nx.bad, icon: Icons.error_outline),
        chip(cpu is num ? 'CPU ${cpu.round()}% · RAM ${fmtBytes(t['rss'] as num?)} · ${n('processes')} processes' : 'CPU / RAM: measuring…', icon: Icons.memory),
      ]),
    );
  }
}

/// One item: icon, title and state, where it acts, what it does now, progress, CPU / RAM, error; Retry and
/// Cancel / Stop at hand, everything else in ⋮ / long press.
class _TaskCard extends StatelessWidget {
  const _TaskCard({
    super.key,
    required this.t,
    required this.now,
    required this.current,
    required this.selecting,
    required this.picked,
    required this.onTap,
    required this.onMore,
    required this.onRetry,
    required this.onCancel,
  });
  final TaskItem t;
  final int now;
  final bool current, selecting, picked;
  final VoidCallback onTap, onMore, onRetry, onCancel;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final color = stateColor(context, t);
    final meta = [t.sourceLabel, t.target].where((s) => s.isNotEmpty).join(' · ');
    final line = taskLine(t, now);
    final res = taskResources(t);
    final small = TextStyle(color: nx.text2, fontSize: 12.5);
    final quick = <Widget>[
      if (!selecting && t.canRetry) TextButton.icon(onPressed: onRetry, icon: const Icon(Icons.replay, size: 18), label: const Text('Retry')),
      if (!selecting && t.canCancel)
        TextButton.icon(
          style: TextButton.styleFrom(foregroundColor: nx.bad),
          onPressed: onCancel,
          icon: Icon(t.kind == 'job' ? Icons.cancel_outlined : Icons.stop_circle_outlined, size: 18),
          label: Text(t.stopLabel),
        ),
    ];
    return Card(
      color: current || picked ? nx.accentSoft : null,
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        onTap: onTap,
        onLongPress: selecting ? null : onMore,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 4, 8),
          child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
            if (selecting)
              SizedBox(
                width: 40,
                child: Checkbox(value: picked, onChanged: t.selectable ? (_) => onTap() : null),
              )
            else
              Container(
                margin: const EdgeInsets.only(top: 2),
                padding: const EdgeInsets.all(8),
                decoration: BoxDecoration(color: color.withValues(alpha: 0.14), borderRadius: BorderRadius.circular(10)),
                child: Icon(taskIcon(t), color: color, size: 20),
              ),
            const Gap.h(10),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Expanded(
                    child: Padding(
                      padding: const EdgeInsets.only(top: 2),
                      child: Text(t.title, maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 14.5)),
                    ),
                  ),
                  const Gap.h(6),
                  Flexible(child: Padding(padding: const EdgeInsets.only(top: 2), child: StatusChip(stateText(t), color: color))),
                ]),
                if (meta.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 2), child: Text(meta, style: small, maxLines: 1, overflow: TextOverflow.ellipsis)),
                if (t.subtitle.isNotEmpty) Text(t.subtitle, style: TextStyle(color: nx.muted, fontSize: 12.5), maxLines: 1, overflow: TextOverflow.ellipsis),
                if (t.kind == 'job' && t.active)
                  Padding(
                    padding: const EdgeInsets.only(top: 6, right: 8),
                    child: Row(children: [
                      Expanded(
                        child: ClipRRect(
                          borderRadius: BorderRadius.circular(3),
                          child: LinearProgressIndicator(value: t.progress, minHeight: 6, backgroundColor: nx.panel2),
                        ),
                      ),
                      if (t.progress != null) ...[const Gap.h(8), Text('${(t.progress! * 100).round()}%', style: small)],
                    ]),
                  ),
                if (line.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 4), child: Text(line, style: small, maxLines: 2, overflow: TextOverflow.ellipsis)),
                if (res.isNotEmpty) Text(res, style: TextStyle(color: nx.muted, fontSize: 12, fontFamily: mono), maxLines: 1, overflow: TextOverflow.ellipsis),
                if (t.error.isNotEmpty)
                  Padding(padding: const EdgeInsets.only(top: 4), child: Text(t.error, style: TextStyle(color: nx.bad, fontSize: 12.5), maxLines: 2, overflow: TextOverflow.ellipsis)),
                if (t.lastRuns.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.only(top: 4),
                    child: Wrap(spacing: 8, runSpacing: 2, children: [
                      for (final r in t.lastRuns.take(5))
                        Text('${r['ok'] == true ? '✓' : '✕'} ${r['at'] is num ? agoMs((r['at'] as num).toInt(), now) : ''}',
                            style: TextStyle(fontSize: 12, color: r['ok'] == true ? nx.good : nx.bad)),
                    ]),
                  ),
                if (t.kind == 'agent' && t.children.isNotEmpty)
                  Text('${t.children.length} child process${t.children.length == 1 ? '' : 'es'} · open to stop one', style: TextStyle(color: nx.muted, fontSize: 12)),
                if (quick.isNotEmpty) Wrap(spacing: 4, children: quick),
              ]),
            ),
            if (!selecting) IconButton(icon: const Icon(Icons.more_vert), tooltip: 'Actions', onPressed: onMore),
          ]),
        ),
      ),
    );
  }
}
