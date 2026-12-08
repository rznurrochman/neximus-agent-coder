// Accounts: the state the list and the detail share (the server's accounts view, the token usage, the agents that
// use each account, the CLIs' colours), plus small formatting helpers. Live from /ws/events 'accounts' and 'agents'.
import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';

/// The CLIs in the order the web UI shows them.
const cliOrder = ['claude', 'codex', 'gemini', 'agy', 'opencode'];

Map<String, dynamic> asMap(dynamic v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
List<dynamic> asList(dynamic v) => v is List ? v : const [];
String str(dynamic v) => v == null ? '' : '$v';

class AccountsStore extends ChangeNotifier {
  /// GET /api/accounts (or the 'accounts' event): {supported, profileRoot, continueText, notices, weekdays, clis}
  Map<String, dynamic>? data;
  /// GET /api/usage: {byAccount: {id: {h5, today, d7, d30: {total, requests...}}}}
  Map<String, dynamic>? usage;
  List<dynamic> agents = const [];
  final Map<String, Color> colors = {};
  Object? error;

  final Set<String> _seenNotices = {};
  bool _firstState = true;

  Api get api => AppState.instance.api!;

  /// Takes a new view; returns the notices to show (the ones that came after the page opened).
  List<Map<String, dynamic>> setData(dynamic v) {
    if (v is! Map) return const [];
    data = v.cast<String, dynamic>();
    error = null;
    final fresh = <Map<String, dynamic>>[];
    for (final n in asList(data!['notices'])) {
      final nm = asMap(n);
      final id = str(nm['id']);
      if (id.isEmpty || _seenNotices.contains(id)) continue;
      _seenNotices.add(id);
      if (!_firstState) fresh.add(nm);
    }
    _firstState = false;
    notifyListeners();
    return fresh;
  }

  void setUsage(dynamic v) {
    if (v is! Map) return;
    usage = v.cast<String, dynamic>();
    notifyListeners();
  }

  void setAgents(dynamic v) {
    if (v is! List) return;
    agents = v;
    notifyListeners();
  }

  void setError(Object e) {
    error = e;
    notifyListeners();
  }

  void setColors(dynamic types) {
    for (final t in asList(types)) {
      final m = asMap(t);
      final c = parseColor(str(m['color']));
      if (c != null) colors[str(m['key'])] = c;
    }
    notifyListeners();
  }

  Map<String, dynamic> get clis => asMap(data?['clis']);

  /// The CLIs shown, in order.
  List<String> get cliKeys => [for (final c in cliOrder) if (clis.containsKey(c)) c, for (final c in clis.keys) if (!cliOrder.contains(c)) c];

  Map<String, dynamic> cli(String key) => asMap(clis[key]);

  /// The accounts of a CLI, in rotation order.
  List<Map<String, dynamic>> accountsOf(String cli) => [for (final a in asList(asMap(clis[cli])['accounts'])) asMap(a)];

  Iterable<Map<String, dynamic>> get all sync* {
    for (final c in cliKeys) {
      yield* accountsOf(c);
    }
  }

  Map<String, dynamic>? account(String id) {
    for (final a in all) {
      if (a['id'] == id) return a;
    }
    return null;
  }

  int get limitedCount => all.where((a) => a['limited'] == true).length;

  /// The agents tied to an account: (name, running).
  List<({String name, bool running})> usersOf(String id) => [
        for (final ag in agents)
          if (asMap(asMap(ag)['accountView'])['id'] == id)
            (name: str(asMap(ag)['name']), running: asMap(asMap(ag)['status'])['state'] == 'running'),
      ];

  Map<String, dynamic>? usageOf(String id) {
    final u = asMap(usage?['byAccount'])[id];
    return u is Map ? u.cast<String, dynamic>() : null;
  }

  Color colorOf(String cli, Color fallback) => colors[cli] ?? fallback;

  Future<void> reload() async {
    try {
      setData(await api.get('/api/accounts'));
    } catch (e) {
      if (data == null) setError(e);
      rethrow;
    }
  }

  Future<void> loadUsage() async {
    try {
      setUsage(await api.get('/api/usage', timeout: const Duration(seconds: 100)));
    } catch (_) {
      // keep what was shown
    }
  }
}

Color? parseColor(String hex) {
  var h = hex.trim().replaceFirst('#', '');
  if (h.length == 3) h = h.split('').map((c) => '$c$c').join();
  if (h.length != 6) return null;
  final v = int.tryParse(h, radix: 16);
  return v == null ? null : Color(0xFF000000 | v);
}

/// Tokens as "12.3k" (web/js/usage.js fmtTokens).
String fmtTokens(dynamic n) {
  final v = n is num ? n.toDouble() : double.tryParse('$n') ?? 0;
  if (v == 0) return '0';
  if (v < 1000) return '${v.toInt()}';
  final (div, unit) = v >= 1e9 ? (1e9, 'B') : v >= 1e6 ? (1e6, 'M') : (1e3, 'k');
  final x = v / div;
  var s = x >= 100 ? '${x.round()}' : x.toStringAsFixed(1);
  if (s.endsWith('.0')) s = s.substring(0, s.length - 2);
  return '$s$unit';
}

/// A thousands-separated number.
String grouped(dynamic n) {
  final s = '${n is num ? n.toInt() : n ?? 0}';
  final b = StringBuffer();
  for (var i = 0; i < s.length; i++) {
    if (i > 0 && (s.length - i) % 3 == 0 && s[i - 1] != '-') b.write(',');
    b.write(s[i]);
  }
  return b.toString();
}

DateTime? timeOf(dynamic t) {
  if (t is num) return DateTime.fromMillisecondsSinceEpoch(t > 1e12 ? t.toInt() : (t * 1000).toInt());
  if (t is String && t.isNotEmpty) return DateTime.tryParse(t)?.toLocal();
  return null;
}

const weekdayNames = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
const _months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

String two(int n) => n.toString().padLeft(2, '0');

/// "Tue 14:05"
String shortWhen(dynamic t) {
  final d = timeOf(t);
  if (d == null) return '';
  return '${weekdayNames[d.weekday - 1].substring(0, 3)} ${two(d.hour)}:${two(d.minute)}';
}

/// "Tue 3 Dec 14:05"
String longWhen(dynamic t) {
  final d = timeOf(t);
  if (d == null) return '';
  return '${weekdayNames[d.weekday - 1].substring(0, 3)} ${d.day} ${_months[d.month - 1]} ${two(d.hour)}:${two(d.minute)}';
}
