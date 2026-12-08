// Background tasks: the data of GET /api/tasks (src/server/api_system/tasks.rs → crate::tasks::state_json), kept by
// one model that the list and the detail (and the log page) share, and the words the web page (web/js/tasks.js) uses.
//
// GET /api/tasks?seen=MS → {at, items: [Task], history: [Task], totals, indicator: {running, failed}, notify}
// Task (crate::tasks::Task::to_json): {id "source:local", kind job|service|agent|scheduled, source, sourceLabel, title,
// subtitle, target, state queued|running|done|failed|cancelled|stopped, status, progress 0..1, doneBytes, totalBytes,
// rate, rateUnit "B"|"rows", eta (s), startedMs, finishedMs, error, pids, cpu, rss, children [{pid, ppid, name, cmd,
// cpu, rss}], canCancel, canRetry, hasLog, stopLabel, open {view, action, web, label}, nextRunMs, schedule,
// lastRuns [{at, ok, text}]}
import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/theme.dart';

/// One item of the list or of the history.
class TaskItem {
  TaskItem(this.j);
  final Map<String, dynamic> j;

  String _s(String k) => j[k] == null ? '' : '${j[k]}';
  num? _n(String k) => j[k] is num ? j[k] as num : null;
  bool _b(String k) => j[k] == true;

  String get id => _s('id');
  String get kind => _s('kind');
  String get source => _s('source');
  String get sourceLabel => _s('sourceLabel');
  String get title => _s('title');
  String get subtitle => _s('subtitle');
  String get target => _s('target');
  String get state => _s('state');
  String get status => _s('status');
  double? get progress => _n('progress')?.toDouble();
  num? get doneBytes => _n('doneBytes');
  num? get totalBytes => _n('totalBytes');
  num get rate => _n('rate') ?? 0;
  String get rateUnit => j['rateUnit'] is String ? j['rateUnit'] as String : 'B';
  num? get eta => _n('eta');
  int? get startedMs => _n('startedMs')?.toInt();
  int? get finishedMs => _n('finishedMs')?.toInt();
  String get error => _s('error');
  num? get cpu => _n('cpu');
  num? get rss => _n('rss');
  bool get canCancel => _b('canCancel');
  bool get canRetry => _b('canRetry');
  bool get hasLog => _b('hasLog');
  String get stopLabel => _s('stopLabel').isEmpty ? (kind == 'job' ? 'Cancel' : 'Stop') : _s('stopLabel');
  int? get nextRunMs => _n('nextRunMs')?.toInt();
  String get schedule => _s('schedule');
  Map<String, dynamic>? get open => j['open'] is Map ? (j['open'] as Map).cast<String, dynamic>() : null;
  String get openLabel => '${open?['label'] ?? ''}';

  List<Map<String, dynamic>> get children =>
      [for (final c in (j['children'] is List ? j['children'] as List : const [])) if (c is Map) c.cast<String, dynamic>()];
  List<Map<String, dynamic>> get lastRuns =>
      [for (final c in (j['lastRuns'] is List ? j['lastRuns'] as List : const [])) if (c is Map) c.cast<String, dynamic>()];

  bool get active => state == 'queued' || state == 'running';
  bool get selectable => canCancel || canRetry;
}

/// The data of the menu, loaded again every 3 s while one of its screens is shown (and the app in the foreground),
/// and when the server's "tasks" event changes.
class TasksModel extends ChangeNotifier {
  TasksModel(this._api);
  final Api? Function() _api;

  /// the last look at the page (the server counts the failures newer than it)
  static int seenMs = 0;

  Map<String, dynamic>? data;
  Object? error;
  bool _loading = false;
  bool _disposed = false;
  int _lastLoad = 0;
  Timer? _timer;
  final List<bool Function()> _viewers = [];

  List<TaskItem> get items => _list('items');
  List<TaskItem> get history => _list('history');
  Map<String, dynamic> get totals => data?['totals'] is Map ? (data!['totals'] as Map).cast<String, dynamic>() : const {};
  bool get notify => data?['notify'] != false;
  int? get at => data?['at'] is num ? (data!['at'] as num).toInt() : null;

  List<TaskItem> _list(String k) => [for (final v in (data?[k] is List ? data![k] as List : const [])) if (v is Map) TaskItem(v.cast<String, dynamic>())];

  TaskItem? find(String id) {
    for (final t in items) {
      if (t.id == id) return t;
    }
    for (final t in history) {
      if (t.id == id) return t;
    }
    return null;
  }

  /// A screen that shows the data: [shown] tells whether it is visible now (its TickerMode).
  void addViewer(bool Function() shown) {
    _viewers.add(shown);
    _timer ??= Timer.periodic(const Duration(seconds: 3), (_) {
      if (anyShown) load();
    });
  }

  void removeViewer(bool Function() shown) {
    _viewers.remove(shown);
    if (_viewers.isEmpty) {
      _timer?.cancel();
      _timer = null;
    }
  }

  bool get anyShown => AppState.instance.foreground && _viewers.any((f) => f());

  /// The event changed: load again (not more than every 1.5 s).
  void poke() {
    if (anyShown && DateTime.now().millisecondsSinceEpoch - _lastLoad > 1500) load();
  }

  Future<void> load() async {
    final api = _api();
    if (_loading || api == null) return;
    _loading = true;
    try {
      final r = await api.get('/api/tasks', query: {'seen': seenMs});
      if (r is Map) data = r.cast<String, dynamic>();
      error = null;
      seenMs = DateTime.now().millisecondsSinceEpoch;
    } catch (e) {
      error = e;
    } finally {
      _loading = false;
      _lastLoad = DateTime.now().millisecondsSinceEpoch;
      if (!_disposed) notifyListeners();
    }
  }

  @override
  void dispose() {
    _disposed = true;
    _timer?.cancel();
    super.dispose();
  }
}

/// A task id in a path.
String taskPath(String id, [String tail = '']) => '/api/tasks/${Uri.encodeComponent(id)}$tail';

// ---------------------------------------------------------------- sections

class TaskSection {
  const TaskSection(this.key, this.title, this.empty, this.icon);
  final String key, title, empty;
  final IconData icon;
}

const taskSections = [
  TaskSection('job', 'Long jobs', 'No long job runs now. Image pulls, file transfers, downloads, installs, backups and flow runs show here while they run.', Icons.downloading),
  TaskSection('service', 'Services', 'No background service of Neximus runs now.', Icons.settings_suggest_outlined),
  TaskSection('agent', 'AI agents', 'No agent runs now.', Icons.smart_toy_outlined),
  TaskSection('scheduled', 'Scheduled', "Nothing of Neximus runs on a schedule (Publish flows with a Schedule trigger, SQL tasks with a timer). The system's crontab is in Cron Jobs.", Icons.schedule),
  TaskSection('history', 'History (24 h)', 'Nothing finished in the last 24 hours.', Icons.history),
];

/// The items of a section (the Long jobs: the active jobs; a finished job is in the history).
List<TaskItem> sectionItems(TasksModel m, String key) {
  if (key == 'history') return m.history;
  if (key == 'job') return m.items.where((t) => t.kind == 'job' && t.active).toList();
  return m.items.where((t) => t.kind == key).toList();
}

bool taskMatches(TaskItem t, String q) =>
    q.isEmpty ||
    [t.title, t.subtitle, t.target, t.sourceLabel, t.status, stateLabels[t.state] ?? '', t.error].any((f) => f.toLowerCase().contains(q));

// ---------------------------------------------------------------- words

const stateLabels = {'queued': 'Queued', 'running': 'Running', 'done': 'Done', 'failed': 'Failed', 'cancelled': 'Cancelled', 'stopped': 'Stopped'};

String stateText(TaskItem t) {
  if (t.kind == 'scheduled' && t.state == 'queued') return 'Waiting';
  if (t.kind == 'scheduled' && t.state == 'stopped') return 'Off';
  if (t.kind == 'agent' && t.active) return t.status.isEmpty ? 'running' : t.status;
  return stateLabels[t.state] ?? t.state;
}

Color stateColor(BuildContext context, TaskItem t) {
  final nx = Nx.of(context);
  return switch (t.state) {
    'running' => t.kind == 'job' ? nx.accent2 : nx.good,
    'queued' => nx.warn,
    'done' => nx.good,
    'failed' => nx.bad,
    _ => nx.muted,
  };
}

String fmtBytes(num? b) {
  if (b == null) return '';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  var v = b.toDouble();
  var i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return i == 0 ? '${b.round()} B' : '${v >= 100 ? v.toStringAsFixed(0) : v.toStringAsFixed(1)} ${units[i]}';
}

String fmtRate(num r, String unit) {
  if (unit == 'B') return '${fmtBytes(math.max(0, r.round()))}/s';
  return r >= 1000 ? '${(r / 1000).toStringAsFixed(1)}k $unit/s' : '${r.round()} $unit/s';
}

String _two(int n) => n.toString().padLeft(2, '0');

String fmtDuration(num secs) {
  final s = math.max(0, secs.round());
  if (s < 60) return '$s s';
  if (s < 3600) return '${s ~/ 60} min ${_two(s % 60)} s';
  if (s < 86400) return '${s ~/ 3600} h ${_two((s ~/ 60) % 60)} min';
  return '${s ~/ 86400} d ${(s ~/ 3600) % 24} h';
}

String agoMs(int ms, int now) {
  final s = math.max(0, ((now - ms) / 1000).round());
  if (s < 10) return 'just now';
  if (s < 60) return '$s s ago';
  if (s < 3600) return '${s ~/ 60} min ago';
  if (s < 86400) return '${s ~/ 3600} h ago';
  return '${s ~/ 86400} d ago';
}

String untilMs(int ms, int now) {
  final s = math.max(0, ((ms - now) / 1000).round());
  if (s < 60) return 'in less than a minute';
  if (s < 3600) return 'in ${s ~/ 60} min';
  if (s < 86400) return 'in ${s ~/ 3600} h ${_two((s ~/ 60) % 60)} min';
  return 'in ${s ~/ 86400} d ${(s ~/ 3600) % 24} h';
}

const _days = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];

/// "14:05", "Tue 14:05" within the week, "3/12/2026 14:05" otherwise.
String clockMs(int ms, int now) {
  final d = DateTime.fromMillisecondsSinceEpoch(ms);
  final n = DateTime.fromMillisecondsSinceEpoch(now);
  final hm = '${_two(d.hour)}:${_two(d.minute)}';
  if (d.year == n.year && d.month == n.month && d.day == n.day) return hm;
  if ((ms - now).abs() < 6.5 * 86400000) return '${_days[d.weekday - 1]} $hm';
  return '${d.day}/${d.month}/${d.year} $hm';
}

/// The second line of a row: what it does now, how far, how fast, since when / when next.
String taskLine(TaskItem t, int now) {
  final parts = <String>[];
  if (t.kind == 'scheduled') {
    if (t.nextRunMs != null) parts.add('Next run ${untilMs(t.nextRunMs!, now)} (${clockMs(t.nextRunMs!, now)})');
    if (t.schedule.isNotEmpty) parts.add('schedule ${t.schedule}');
    if (t.status.isNotEmpty) parts.add(t.status);
    return parts.join(' · ');
  }
  if (t.status.isNotEmpty && t.kind != 'agent') parts.add(t.status);
  if (t.active) {
    if (t.doneBytes != null && t.totalBytes != null && t.rateUnit == 'B') {
      parts.add('${fmtBytes(t.doneBytes)} of ${fmtBytes(t.totalBytes)}');
    } else if ((t.doneBytes ?? 0) > 0) {
      parts.add(fmtBytes(t.doneBytes));
    }
    if (t.rate > 0) parts.add(fmtRate(t.rate, t.rateUnit));
    if (t.eta != null) parts.add('${fmtDuration(t.eta!)} left');
  }
  if (!t.active && t.finishedMs != null) {
    parts.add(t.startedMs != null
        ? 'ended ${agoMs(t.finishedMs!, now)} · took ${fmtDuration((t.finishedMs! - t.startedMs!) / 1000)}'
        : 'ended ${agoMs(t.finishedMs!, now)}');
  } else if (t.startedMs != null) {
    parts.add('${t.kind == 'job' ? 'started' : 'since'} ${clockMs(t.startedMs!, now)} (${fmtDuration((now - t.startedMs!) / 1000)})');
  }
  return parts.join(' · ');
}

/// "CPU 12% · RAM 300 MB · 4 processes" ('' before the first measure).
String taskResources(TaskItem t) {
  if (t.cpu == null || t.rss == null) return '';
  final kids = t.kind == 'agent' && t.children.isNotEmpty ? ' · ${t.children.length + 1} processes' : '';
  return 'CPU ${t.cpu!.round()}% · RAM ${fmtBytes(t.rss)}$kids';
}

/// The page an item came from, as a menu of the app (null: none). The desktop's view key first, then the web's.
String? openMenuOf(TaskItem t, Set<String> menuKeys) {
  final o = t.open;
  if (o == null) return null;
  final view = '${o['view'] ?? ''}';
  final web = '${o['web'] ?? ''}';
  if (menuKeys.contains(view)) return view;
  const webMap = {'k8s': 'services', 'guard': 'monitor', 'deps': 'help', 'agents': 'agents'};
  if (menuKeys.contains(web)) return web;
  return webMap[web] ?? webMap[view];
}

/// The icon of an item: the menu it belongs to (web/js/tasks.js iconOf).
IconData taskIcon(TaskItem t) {
  final id = t.id;
  switch (t.source) {
    case 'pull':
      return id.startsWith('pull:podman') ? Icons.view_in_ar_outlined : Icons.directions_boat_outlined;
    case 'transfer':
      return Icons.swap_vert;
    case 'vmimage':
    case 'avd':
      return Icons.computer_outlined;
    case 'deps':
    case 'depsweb':
      return Icons.extension_outlined;
    case 'sqldump':
    case 'sqltask':
      return Icons.storage;
    case 'proxy':
      return Icons.alt_route;
    case 'flow':
    case 'flowsched':
      return Icons.rocket_launch_outlined;
    case 'agent':
      return Icons.smart_toy_outlined;
    case 'proc':
      return Icons.memory;
    case 'svc':
      if (id == 'svc:vault') return Icons.lock_outline;
      if (id == 'svc:ptyd' || id.startsWith('svc:term.')) return Icons.terminal;
      if (id == 'svc:guard') return Icons.shield_outlined;
      if (id.startsWith('svc:files.')) return Icons.folder_outlined;
      if (id.startsWith('svc:dockerev')) return Icons.directions_boat_outlined;
      if (id.startsWith('svc:podmanev')) return Icons.view_in_ar_outlined;
      return Icons.settings_suggest_outlined;
  }
  return Icons.task_alt;
}
