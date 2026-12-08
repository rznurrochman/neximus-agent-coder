// The state of the Redis & MongoDB menu (web/js/nosql.js): the saved connections and the SSH servers a tunnel can
// use (/api/nosql/state), the databases and collections of the connected ones, what is picked in each, connecting
// (host keys to trust, passwords asked), and the guard before a change ("read-only", "production").
import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/widgets.dart';
import '../sql/dev_shared.dart';

class NsSel {
  NsSel(this.db, [this.coll]);
  /// a Redis database index (int) or a MongoDB database name (String)
  Object db;
  String? coll;
}

class NosqlModel extends ChangeNotifier {
  NosqlModel(this.api);
  final Api api;

  List<Map<String, dynamic>> conns = [];
  List<Map<String, dynamic>> servers = [];
  bool loaded = false;
  Object? error;
  final Map<String, Map<String, dynamic>> dbsOf = {};
  final Map<String, List<Map<String, dynamic>>> collsOf = {};
  final Map<String, NsSel> _sel = {};
  final Set<String> busy = {};
  final Map<String, String> lastError = {};
  /// what the console of each kind ran (newest last)
  final Map<String, List<String>> history = {'redis': [], 'mongo': []};

  static String enc(String id) => Uri.encodeComponent(id);
  String base(String id) => '/api/nosql/c/${enc(id)}';

  Map<String, dynamic>? conn(String? id) => conns.where((c) => c['id'] == id).firstOrNull;

  NsSel sel(String id) => _sel.putIfAbsent(id, () {
        final c = conn(id);
        return c?['kind'] == 'redis' ? NsSel(int.tryParse('${c?['database'] ?? ''}') ?? 0) : NsSel('${c?['database'] ?? ''}');
      });

  Future<void> refresh() async {
    try {
      final s = asMap(await api.get('/api/nosql/state'));
      conns = asList(s['conns']).map(asMap).toList();
      servers = asList(s['servers']).map(asMap).toList();
      error = null;
      for (final c in conns) {
        if (c['connected'] == true && !dbsOf.containsKey(c['id'])) loadDbs('${c['id']}');
      }
    } catch (e) {
      error = e;
    }
    loaded = true;
    notifyListeners();
  }

  Future<void> loadDbs(String id) async {
    try {
      final d = asMap(await api.get('${base(id)}/dbs'));
      dbsOf[id] = d;
      if (conn(id)?['kind'] == 'mongo') {
        final s = sel(id);
        if ('${s.db}'.isEmpty) s.db = '${d['default'] ?? ''}';
        if (!collsOf.containsKey('$id|${s.db}')) loadColls(id, '${s.db}');
      }
    } catch (e) {
      dbsOf[id] = {'kind': conn(id)?['kind'], 'dbs': []};
      lastError[id] = '$e';
    }
    notifyListeners();
  }

  Future<void> loadColls(String id, String db) async {
    try {
      collsOf['$id|$db'] = asList(await api.get('${base(id)}/colls', query: {'db': db})).map(asMap).toList();
    } catch (e) {
      collsOf['$id|$db'] = [];
    }
    notifyListeners();
  }

  void pick(String id, {Object? db, String? coll, bool clearColl = false}) {
    final s = sel(id);
    if (db != null) s.db = db;
    if (coll != null) s.coll = coll;
    if (clearColl) s.coll = null;
    if (db != null && conn(id)?['kind'] == 'mongo' && !collsOf.containsKey('$id|$db')) loadColls(id, '$db');
    notifyListeners();
  }

  void forget(String id) {
    dbsOf.remove(id);
    collsOf.removeWhere((k, _) => k.startsWith('$id|'));
  }

  /// Connects: asks for a host key to trust or a password when the server needs one. True when connected.
  Future<bool> connect(BuildContext context, String id, [Map<String, dynamic> extra = const {}]) async {
    final c = conn(id);
    if (c == null || busy.contains(id)) return false;
    busy.add(id);
    notifyListeners();
    Map<String, dynamic> r;
    try {
      r = asMap(await api.post('${base(id)}/connect', extra));
    } catch (e) {
      busy.remove(id);
      lastError[id] = '$e';
      notifyListeners();
      if (context.mounted) toast(context, '$e', error: true);
      return false;
    }
    busy.remove(id);
    notifyListeners();
    if (!context.mounted) return false;
    if (r['hostKey'] != null) {
      final hk = asMap(r['hostKey']);
      final changed = hk['changed'] == true;
      final ok = await confirm(
        context,
        changed ? 'Host key changed' : 'Unknown host',
        message: changed
            ? 'WARNING: the host key of ${hk['host']}:${hk['port']} has CHANGED. This can mean someone is intercepting the connection, or the server was reinstalled.\n\n${hk['keyType']} ${hk['fingerprint']}\n\nTrust the new key?'
            : "The authenticity of ${hk['host']}:${hk['port']} can't be established yet.\n\n${hk['keyType']} key fingerprint:\n${hk['fingerprint']}\n\nTrust this host and connect?",
        ok: 'Trust and connect',
        danger: changed,
      );
      if (ok && context.mounted) return connect(context, id, {...extra, 'trust': [...asList(extra['trust']), hk['fingerprint']]});
      return false;
    }
    if (r['needPassword'] == true) {
      final why = '${r['error'] ?? ''}';
      final pw = await prompt(context, 'Password for ${c['name']}${why.isEmpty ? '' : ' ($why)'}', hint: '${c['userLabel'] ?? ''}'.isEmpty ? '${c['address']}' : '${c['userLabel']}@${c['address']}', ok: 'Connect', obscure: true);
      if (pw != null && context.mounted) return connect(context, id, {...extra, 'password': pw});
      return false;
    }
    if (r['ok'] == true) {
      lastError.remove(id);
      if (context.mounted) toast(context, 'Connected to ${c['name']}');
      await refresh();
      await loadDbs(id);
      return true;
    }
    return false;
  }

  Future<void> disconnect(String id) async {
    try {
      await api.post('${base(id)}/disconnect');
    } catch (_) {}
    forget(id);
    await refresh();
  }

  /// May this change data? A read-only connection refuses (the server checks again); production asks first.
  Future<bool> mayWrite(BuildContext context, String id, String what) async {
    final c = conn(id);
    if (c == null) return false;
    if (c['readOnly'] == true) {
      toast(context, 'This connection is read-only (Edit the connection to change that).', error: true);
      return false;
    }
    if (c['env'] == 'prod') return confirm(context, 'Production', message: '${c['name']} is marked as production.\n\n$what\n\nGo ahead?', ok: 'Go ahead', danger: true);
    return true;
  }

  void remember(String kind, String text) {
    final h = history[kind]!;
    h.remove(text);
    h.add(text);
    if (h.length > 100) h.removeAt(0);
  }
}

/// Runs a bulk action (POST …/bulk) on [ids] in chunks of 10, with a progress dialog; the ids that worked.
Future<Set<String>> bulkRun(BuildContext context, {required String title, required List<String> ids, required Future<List<dynamic>> Function(List<String> chunk) run}) async {
  final done = <String>{};
  final failed = <String>[];
  var cancelled = false;
  final progress = ValueNotifier<int>(0);
  showDialog<void>(
    context: context,
    barrierDismissible: false,
    builder: (ctx) => AlertDialog(
      title: Text(title),
      content: ValueListenableBuilder<int>(
        valueListenable: progress,
        builder: (ctx, n, _) => Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          LinearProgressIndicator(value: ids.isEmpty ? 1 : n / ids.length),
          const SizedBox(height: 10),
          Text('$n of ${ids.length}'),
        ]),
      ),
      actions: [TextButton(onPressed: () => cancelled = true, child: const Text('Cancel'))],
    ),
  );
  for (var i = 0; i < ids.length && !cancelled; i += 10) {
    final chunk = ids.sublist(i, i + 10 > ids.length ? ids.length : i + 10);
    try {
      for (final r in (await run(chunk)).map(asMap)) {
        if (r['ok'] == true) {
          done.add('${r['id']}');
        } else {
          failed.add('${r['error'] ?? 'failed'}');
        }
      }
    } catch (e) {
      failed.add('$e');
    }
    progress.value = (i + chunk.length).clamp(0, ids.length);
  }
  if (context.mounted) Navigator.of(context, rootNavigator: true).pop();
  if (context.mounted) {
    if (failed.isEmpty) {
      toast(context, '${done.length} done${cancelled ? ' (cancelled)' : ''}');
    } else {
      await showTextSheet(context, '${done.length} done, ${failed.length} failed', failed.toSet().join('\n'));
    }
  }
  return done;
}
