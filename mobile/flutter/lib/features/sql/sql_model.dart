// The state of the SQL menu (web/js/sql.js, sql-api.js): the saved connections, their status, the dump jobs and the
// long work of the server (the live "sql" list of /ws/events, asked for while it has not come), what is known of each
// connected database (meta, databases, schemas, objects, tables, completion), the open documents (editors, tables,
// tools) and connecting (passwords asked, SSH host keys trusted).
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../../core/widgets.dart';
import 'dev_shared.dart';

const sqlKinds = {
  'mysql': 'MySQL / MariaDB',
  'postgres': 'PostgreSQL',
  'sqlite': 'SQLite',
  'mssql': 'SQL Server',
  'duckdb': 'DuckDB',
  'clickhouse': 'ClickHouse',
  'cockroach': 'CockroachDB',
  'tidb': 'TiDB',
  'libsql': 'libSQL / Turso',
};
const sqlPorts = {'mysql': 3306, 'postgres': 5432, 'mssql': 1433, 'clickhouse': 8123, 'cockroach': 26257, 'tidb': 4000};
const sqlKindColors = {'mysql': '#38bdf8', 'postgres': '#818cf8', 'sqlite': '#a3e635', 'mssql': '#f87171', 'duckdb': '#facc15', 'clickhouse': '#fb923c', 'cockroach': '#6366f1', 'tidb': '#ef4444', 'libsql': '#2dd4bf'};
const _family = {'cockroach': 'postgres', 'tidb': 'mysql', 'libsql': 'sqlite', 'duckdb': 'postgres', 'clickhouse': 'mysql'};
String family(String? kind) => _family[kind] ?? kind ?? 'mysql';
bool isFileKind(String? kind) => kind == 'sqlite' || kind == 'duckdb';

Color hexColor(String? hex, [Color fallback = const Color(0xFF64748B)]) {
  var h = (hex ?? '').trim().replaceFirst('#', '');
  if (h.length == 3) h = h.split('').map((c) => '$c$c').join();
  final v = h.length == 6 ? int.tryParse(h, radix: 16) : null;
  return v == null ? fallback : Color(0xFF000000 | v);
}

/// A cache entry of the navigator.
class Loadable {
  dynamic data;
  String? error;
  bool loading = true;
}

/// What a document (a tab of the web page) is: an editor, a table, a tool.
abstract class SqlDoc {
  SqlDoc(this.kind, {this.connId});
  static int _n = 0;
  final String id = 'doc-${DateTime.now().microsecondsSinceEpoch.toRadixString(36)}-${++_n}';
  final String kind;
  String? connId;
  String get title;
  IconData get icon;
  bool get dirty => false;
  /// what is remembered of it when the app closes (the web keeps its editor tabs in the browser): null, not kept
  Map<String, dynamic>? state() => null;
  /// tells when [state] changes
  Listenable? get changes => null;
  /// may it close (asks about unsaved changes)? Cleans up when it does.
  Future<bool> close(BuildContext context, SqlModel m) async => true;
  Widget build(BuildContext context, SqlModel m);
}

class SqlModel extends ChangeNotifier {
  SqlModel(this.api) {
    addListener(_scheduleSave);
  }
  final Api api;

  // ----- remembered on the phone (Prefs 'sql.tabs': the editor tabs with their connection and text, as the web's
  // browser storage; 'sql.conn': the connection used last)

  Timer? _saveTimer;
  final Set<SqlDoc> _watched = {};
  String _savedTabs = '';
  /// false until the page put the remembered tabs back (nothing is written before)
  bool restored = false;

  void _scheduleSave() {
    if (!restored) return;
    for (final d in docs) {
      if (d.changes != null && _watched.add(d)) d.changes!.addListener(_scheduleSave);
    }
    for (final d in [..._watched]) {
      if (!docs.contains(d)) {
        _watched.remove(d);
        d.changes?.removeListener(_scheduleSave);
      }
    }
    _saveTimer?.cancel();
    _saveTimer = Timer(const Duration(milliseconds: 400), _saveNow);
  }

  void _saveNow() {
    final kept = [for (final d in docs) if (d.state() != null) d];
    final value = {'tabs': [for (final d in kept) d.state()], 'active': activeDoc == null ? -1 : kept.indexOf(activeDoc!)};
    final text = jsonEncode(value);
    if (text != _savedTabs) {
      _savedTabs = text;
      Prefs.setJson('sql.tabs', value);
    }
    if (currentConn != null && currentConn != Prefs.str('sql.conn')) Prefs.setStr('sql.conn', currentConn);
  }

  List<Map<String, dynamic>> connections = [];
  List<Map<String, dynamic>> jobs = [];
  List<Map<String, dynamic>> work = [];
  List<Map<String, dynamic>>? servers;
  bool loaded = false;
  Object? error;
  final Map<String, Map<String, dynamic>> metas = {};
  final Map<String, Loadable> cache = {};
  final Map<String, Future<Map<String, dynamic>>> _completions = {};
  final Map<String, Future<bool>> _connecting = {};
  String? currentConn;

  /// bumped when saved scripts / saved queries change (the side lists load again)
  int scriptsVersion = 0, savedVersion = 0;
  void changedScripts() {
    scriptsVersion++;
    notifyListeners();
  }

  void changedSaved() {
    savedVersion++;
    notifyListeners();
  }

  final List<SqlDoc> docs = [];
  SqlDoc? activeDoc;
  /// shows a document: set by the page (a pushed page on a phone, the active pane on a tablet)
  void Function(SqlDoc doc)? presenter;

  ValueNotifier<dynamic>? _events;
  ForegroundTimer? _poll;

  static String enc(String id) => Uri.encodeComponent(id);
  String base(String id) => '/api/sql/c/${enc(id)}';

  void attach(BuildContext context, bool Function() shown) {
    final ev = AppState.read(context).events;
    _events = ev.watch('sql');
    _events!.addListener(_onEvent);
    if (_events!.value != null) _onEvent();
    // without the live list (an older server, a lost socket), it is asked for while the menu shows
    _poll = ForegroundTimer(const Duration(seconds: 3), () {
      if (!ev.connected.value) refresh();
    }, shown: shown)
      ..start();
    refresh();
  }

  @override
  void dispose() {
    if (_saveTimer?.isActive ?? false) {
      _saveTimer!.cancel();
      _saveNow();
    }
    for (final d in _watched) {
      d.changes?.removeListener(_scheduleSave);
    }
    _events?.removeListener(_onEvent);
    _poll?.stop();
    super.dispose();
  }

  void _onEvent() {
    final v = _events?.value;
    if (v is Map) _apply(asMap(v));
  }

  Future<void> refresh() async {
    try {
      _apply(asMap(await api.get('/api/sql/state')));
      error = null;
    } catch (e) {
      error = e;
      loaded = true;
      notifyListeners();
    }
  }

  void _apply(Map<String, dynamic> s) {
    connections = asList(s['connections']).map(asMap).toList();
    jobs = asList(s['jobs']).map(asMap).toList();
    work = asList(s['work']).map(asMap).toList();
    for (final c in connections) {
      final id = '${c['id']}';
      if (!isConnected(id)) {
        if (metas.remove(id) != null) structureChanged(id, notify: false);
      } else if (!metas.containsKey(id)) {
        loadMeta(id);
      }
    }
    loaded = true;
    notifyListeners();
  }

  Map<String, dynamic>? conn(String? id) => connections.where((c) => c['id'] == id).firstOrNull;
  String connName(String? id) => '${conn(id)?['name'] ?? '?'}';
  String state(String? id) => '${asMap(conn(id)?['status'])['state'] ?? 'off'}';
  bool isConnected(String? id) => state(id) == 'connected';
  Map<String, dynamic>? meta(String? id) => metas[id];

  Future<void> loadMeta(String id) async {
    if (metas.containsKey(id) || !isConnected(id)) return;
    try {
      final m = asMap(await api.get('${base(id)}/meta'));
      metas[id] = {...m, 'engine': m['kind'], 'kind': m['family'] ?? m['kind']};
      notifyListeners();
    } catch (_) {}
  }

  Future<List<Map<String, dynamic>>> sshServers() async {
    if (servers != null) return servers!;
    try {
      servers = asList(await api.get('/api/sql/servers')).map(asMap).where((s) => (s['protocol'] ?? 'ssh') == 'ssh').toList();
    } catch (_) {
      servers = [];
    }
    return servers!;
  }

  // ----- the navigator's cache -----

  Loadable ensure(String key, Future<dynamic> Function() loader) {
    final have = cache[key];
    if (have != null) return have;
    final e = Loadable();
    cache[key] = e;
    loader().then((d) {
      e.data = d;
      e.error = null;
    }).catchError((Object err) {
      e.error = '$err';
    }).whenComplete(() {
      e.loading = false;
      if (cache[key] == e) notifyListeners();
    });
    return e;
  }

  void forget(String prefix) => cache.removeWhere((k, _) => k.startsWith(prefix));

  static String kDbs(String id) => 'dbs|$id';
  static String kSchemas(String id, String? db) => 'sch|$id|${db ?? ''}';
  static String kObjects(String id, String? db, String? schema) => 'obj|$id|${db ?? ''}|${schema ?? ''}';
  static String kTable(String id, String? db, String? schema, String name) => 'tbl|$id|${db ?? ''}|${schema ?? ''}|$name';

  Map<String, String> q(Map<String, dynamic> ctx) => {for (final e in ctx.entries) if (e.value != null && '${e.value}'.isNotEmpty) e.key: '${e.value}'};

  Loadable databases(String id) => ensure(kDbs(id), () => api.get('${base(id)}/databases'));
  Loadable schemas(String id, String? db) => ensure(kSchemas(id, db), () => api.get('${base(id)}/schemas', query: q({'db': db})));
  Loadable objects(String id, String? db, String? schema) => ensure(kObjects(id, db, schema), () => api.get('${base(id)}/objects', query: q({'db': db, 'schema': schema})));
  Loadable table(String id, String? db, String? schema, String name) => ensure(kTable(id, db, schema, name), () => api.get('${base(id)}/table', query: q({'db': db, 'schema': schema, 'name': name})));

  /// The databases of a connection, waiting for them.
  Future<List<Map<String, dynamic>>> loadDatabases(String id) async {
    final e = databases(id);
    while (e.loading) {
      await Future<void>.delayed(const Duration(milliseconds: 60));
    }
    if (e.error != null) throw e.error!;
    return asList(e.data).map(asMap).toList();
  }

  /// {schema: {table: [columns]}} of a database (for the builder, the AI helper and completion).
  Future<Map<String, dynamic>> completion(String id, String? db) {
    final key = '$id|${db ?? ''}';
    return _completions.putIfAbsent(key, () async {
      try {
        return asMap(await api.get('${base(id)}/completion', query: q({'db': db})));
      } catch (e) {
        _completions.remove(key);
        rethrow;
      }
    });
  }

  /// The table names the navigator knows in that place (the foreign key form).
  List<String> tableNames(String id, String? db, String? schema) => asList(asMap(cache[kObjects(id, db, schema)]?.data)['tables']).map((t) => '${asMap(t)['name']}').toList();

  void structureChanged(String id, {bool notify = true}) {
    forget('dbs|$id');
    forget('sch|$id|');
    forget('obj|$id|');
    forget('tbl|$id|');
    _completions.removeWhere((k, _) => k.startsWith('$id|'));
    if (notify) notifyListeners();
  }

  // ----- connecting -----

  Future<bool> connect(BuildContext context, String id) {
    final c = conn(id);
    if (c == null) return Future.value(false);
    if (isConnected(id)) return Future.value(true);
    return _connecting.putIfAbsent(id, () async {
      try {
        String? password;
        String? trust;
        if (!isFileKind('${c['kind']}') && c['savePassword'] == false) {
          password = await _askPassword(context, c);
          if (password == null) return false;
        }
        notifyListeners();
        for (;;) {
          try {
            await req(api, 'POST', '${base(id)}/connect', body: {'password': ?password, 'trustHostKey': ?trust});
            await refresh();
            final m = asMap(await api.get('${base(id)}/meta'));
            metas[id] = {...m, 'engine': m['kind'], 'kind': m['family'] ?? m['kind']};
            currentConn = id;
            notifyListeners();
            if (context.mounted) toast(context, 'Connected to ${c['name']}');
            return true;
          } on ReqError catch (e) {
            if (!context.mounted) return false;
            final hk = e.data?['hostKey'];
            if (hk != null) {
              final k = asMap(hk);
              final changed = k['changed'] == true;
              final ok = await confirm(
                context,
                changed ? 'Host key changed' : 'Unknown host',
                message: changed
                    ? 'WARNING: the host key of ${k['host']}:${k['port']} has CHANGED.\n\n${k['type']} ${k['fingerprint']}\n\nTrust the new key?'
                    : "The authenticity of ${k['host']}:${k['port']} can't be established yet.\n\n${k['type']} key fingerprint:\n${k['fingerprint']}\n\nTrust this host and connect?",
                ok: 'Trust and connect',
                danger: changed,
              );
              if (!ok) return false;
              trust = '${k['fingerprint']}';
              continue;
            }
            if (e.status == 401 && !isFileKind('${c['kind']}')) {
              if (!context.mounted) return false;
              password = await _askPassword(context, c, e.message);
              if (password == null) return false;
              continue;
            }
            if (context.mounted) toast(context, e.message, error: true);
            await refresh();
            return false;
          }
        }
      } finally {
        _connecting.remove(id);
        notifyListeners();
      }
    });
  }

  bool connecting(String id) => _connecting.containsKey(id) || state(id) == 'connecting';

  Future<String?> _askPassword(BuildContext context, Map<String, dynamic> c, [String note = '']) {
    if (!context.mounted) return Future.value(null);
    return prompt(context, 'Password for ${c['name']}${note.isEmpty ? '' : ' ($note)'}', hint: '${'${c['user'] ?? ''}'.isEmpty ? 'user' : c['user']}@${c['host']} · kept in memory by the server until you disconnect', ok: 'Connect', obscure: true);
  }

  Future<void> disconnect(BuildContext context, String id) async {
    final busy = docs.where((d) => d.connId == id && d.dirty).toList();
    if (busy.isNotEmpty && !await confirm(context, 'Disconnect', message: '${busy.map((d) => d.title).join(', ')} ${busy.length == 1 ? 'has' : 'have'} unsaved changes. Open transactions are rolled back.', ok: 'Disconnect', danger: true)) return;
    try {
      await api.post('${base(id)}/disconnect');
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
    await refresh();
  }

  // ----- documents -----

  void show(SqlDoc doc) {
    if (!docs.contains(doc)) docs.add(doc);
    activeDoc = doc;
    if (doc.connId != null) currentConn = doc.connId;
    notifyListeners();
    presenter?.call(doc);
  }

  void changed() => notifyListeners();

  T? findDoc<T extends SqlDoc>(bool Function(T d) test) {
    for (final d in docs) {
      if (d is T && test(d)) return d;
    }
    return null;
  }

  Future<bool> closeDoc(BuildContext context, SqlDoc doc) async {
    if (!await doc.close(context, this)) return false;
    final at = docs.indexOf(doc);
    docs.remove(doc);
    if (activeDoc == doc) activeDoc = docs.isEmpty ? null : docs[(at).clamp(0, docs.length - 1)];
    notifyListeners();
    return true;
  }

  /// Polls a long piece of work (/api/sql/work/{id}) until it ends; [onUpdate] gets each state.
  Future<Map<String, dynamic>> pollWork(String id, void Function(Map<String, dynamic> w) onUpdate, {bool Function()? alive}) async {
    for (;;) {
      final w = asMap(await api.get('/api/sql/work/${enc(id)}'));
      onUpdate(w);
      if (w['state'] != 'running' || (alive != null && !alive())) return w;
      await Future<void>.delayed(const Duration(milliseconds: 700));
    }
  }
}
