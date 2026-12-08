// The SQL menu's tools (web/js/sql-tools.js and the backup / tasks / monitor parts of sql-extra.js): statements to
// confirm, export and CSV import, the plan viewer, the long work of the server, Sessions, Users and privileges,
// Backup / Restore (built-in engine with remote destinations and encryption, restore with a preview, the classic dump
// tools, the jobs), saved Tasks with their schedules, and the Monitor.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'dev_shared.dart';
import 'sql_grid.dart';
import 'sql_model.dart';

/// "These statements will run": shows them; true when [ok] was pressed (no [ok]: only Close).
Future<bool> showStatements(BuildContext context, {required String title, String? intro, required List<String> statements, String? ok, bool danger = false, String? note}) async {
  final text = statements.isEmpty ? '-- nothing to change' : statements.map((s) => '${s.replaceAll(RegExp(r';\s*$'), '')};').join('\n\n');
  final r = await showForm<bool>(context, title: title, builder: (ctx) {
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      if (intro != null) Padding(padding: const EdgeInsets.only(bottom: 8), child: Text(intro)),
      MonoBlock(text, maxHeight: MediaQuery.sizeOf(ctx).height * 0.45),
      if (note != null) Note(note),
      Buttons([
        TextButton(onPressed: () => copyText(ctx, text), child: const Text('Copy')),
        TextButton(onPressed: () => Navigator.pop(ctx, false), child: Text(ok == null || statements.isEmpty ? 'Close' : 'Cancel')),
        if (ok != null && statements.isNotEmpty)
          FilledButton(style: danger ? FilledButton.styleFrom(backgroundColor: Nx.of(ctx).bad) : null, onPressed: () => Navigator.pop(ctx, true), child: Text(ok)),
      ], end: true),
    ]);
  });
  return r == true;
}

// ---------------------------------------------------------------- export

/// source: {sql} or {table: {db, schema, name}, where, orderBy}.
Future<void> exportDialog(BuildContext context, SqlModel m, {required String connId, String? db, required Map<String, dynamic> source, String? name}) async {
  var format = 'csv';
  var delimiter = ',';
  var header = true;
  var bom = false;
  final nullText = TextEditingController();
  final table = TextEditingController();
  final t = asMap(source['table']);
  final r = await formSheet<Map<String, dynamic>>(
    context,
    title: 'Export',
    ok: 'Export',
    fields: (ctx, set) => [
      Note(t.isNotEmpty ? 'Table ${t['name']}${'${source['where'] ?? ''}'.isNotEmpty ? ', with the current filter' : ', all rows'}.' : 'All rows of the query (it runs again for the export, without the row limit).'),
      Pick<String>(label: 'Format', value: format, items: const [('csv', 'CSV'), ('xlsx', 'Excel (.xlsx)'), ('json', 'JSON'), ('sql', 'SQL INSERT statements')], onChanged: (v) => set(() => format = v)),
      if (format == 'csv') ...[
        Pick<String>(label: 'Delimiter', value: delimiter, items: const [(',', 'Comma ,'), (';', 'Semicolon ;'), ('tab', 'Tab'), ('|', 'Pipe |')], onChanged: (v) => set(() => delimiter = v)),
        Field('NULL is written as', nullText, hint: '(empty)'),
        Check('First line has the column names', header, (v) => set(() => header = v)),
        Check('Add a byte order mark (older Excel then reads UTF-8 right)', bom, (v) => set(() => bom = v)),
      ],
      if (format == 'sql') Field('Table name in the INSERT statements', table, hint: '${t['name'] ?? 'table_name'}', mono: true),
    ],
    submit: (ctx) async {
      final options = format == 'csv' ? {'delimiter': delimiter, 'nullText': nullText.text, 'header': header, 'bom': bom} : format == 'sql' ? {'table': table.text} : <String, dynamic>{};
      return asMap(await req(m.api, 'POST', '${m.base(connId)}/export', body: {'db': ?db, 'source': source, 'format': format, 'options': options, 'name': ?name}));
    },
  );
  if (r == null || !context.mounted) return;
  await downloadAndSave(context, '/api/sql/download/${Uri.encodeComponent('${r['token']}')}', fallback: '${r['filename']}');
}

// ---------------------------------------------------------------- CSV import

Future<void> importDialog(BuildContext context, SqlModel m, {required String connId, String? db, String? schema, required String table, required List<Map<String, dynamic>> columns, VoidCallback? onDone}) async {
  Map<String, dynamic>? upload;
  Map<String, dynamic>? preview;
  var delimiter = '';
  var header = true;
  var emptyAsNull = true;
  var emptyFirst = false;
  final mapping = <String, int>{};
  String? error;
  Future<void> loadPreview(StateSetter set) async {
    if (upload == null) return;
    try {
      preview = asMap(await req(m.api, 'POST', '/api/sql/import/preview', body: {'token': upload!['token'], if (delimiter.isNotEmpty) 'delimiter': delimiter, 'header': header}));
      final lower = asList(preview!['columns']).map((c) => '$c'.toLowerCase()).toList();
      for (var i = 0; i < columns.length; i++) {
        final guess = lower.indexOf('${columns[i]['name']}'.toLowerCase());
        mapping['${columns[i]['name']}'] = guess >= 0 ? guess : (!header && i < lower.length ? i : -1);
      }
      error = null;
    } catch (e) {
      error = '$e';
    }
    set(() {});
  }

  final done = await formSheet<Map<String, dynamic>>(
    context,
    title: 'Import CSV into $table',
    ok: 'Import',
    fields: (ctx, set) {
      final pv = preview;
      final csvCols = asList(pv?['columns']).map((c) => '$c').toList();
      final rows = asList(pv?['rows']).map(asList).toList();
      return [
        Buttons([
          OutlinedButton.icon(
            onPressed: () async {
              final f = await pickFile(ctx, maxBytes: 1 << 30);
              if (f == null) return;
              set(() {
                error = null;
                preview = null;
              });
              if (upload != null) m.api.delete('/api/sql/import/${upload!['token']}').catchError((_) => null);
              try {
                upload = asMap(await m.api.upload('/api/sql/import/upload', f.bytes, query: {'name': f.name}, method: 'PUT'));
                await loadPreview(set);
              } catch (e) {
                set(() => error = '$e');
              }
            },
            icon: const Icon(Icons.attach_file, size: 18),
            label: Text(upload == null ? 'CSV file...' : '${upload!['name']}'),
          ),
        ]),
        Pick<String>(label: 'Delimiter', value: delimiter, items: const [('', 'Detect'), (',', 'Comma ,'), (';', 'Semicolon ;'), ('tab', 'Tab'), ('|', 'Pipe |')], onChanged: (v) {
          delimiter = v;
          loadPreview(set);
        }),
        Check('First line has names', header, (v) {
          header = v;
          loadPreview(set);
        }),
        if (pv == null) const Note('Choose a file to see its columns.'),
        if (pv != null) ...[
          Note('${pv['name']} · ${humanBytes(pv['size'] as num?)} · ${pv['partial'] == true ? 'more than ${rows.length} rows (the first part of the file)' : plural(rows.length, 'row')} read for this preview'),
          for (final col in columns)
            Pick<int>(
              label: '${col['name']} (${col['type'] ?? ''}) gets',
              value: mapping['${col['name']}'] ?? -1,
              items: [(-1, '(skip: use the default)'), for (var n = 0; n < csvCols.length; n++) (n, '${csvCols[n]}  ·  ${rows.take(3).map((r) => n < r.length && '${r[n]}'.isNotEmpty ? '${r[n]}' : '∅').join(' · ')}')],
              onChanged: (v) => set(() => mapping['${col['name']}'] = v),
            ),
        ],
        Check('An empty value becomes NULL', emptyAsNull, (v) => set(() => emptyAsNull = v)),
        Check('Delete every row of $table first', emptyFirst, (v) => set(() => emptyFirst = v)),
        const Note('The whole file is imported in one transaction: if a row fails, nothing is imported.'),
        if (error != null) Note(error!, error: true),
      ];
    },
    submit: (ctx) async {
      if (upload == null || preview == null) throw 'Choose a CSV file first.';
      final map = [for (final e in mapping.entries) if (e.value >= 0) {'column': e.key, 'index': e.value}];
      if (map.isEmpty) throw 'Map at least one CSV column to a table column.';
      final r = asMap(await req(m.api, 'POST', '${m.base(connId)}/import', body: {'token': upload!['token'], 'db': ?db, 'schema': ?schema, 'table': table, 'delimiter': preview!['delimiter'], 'header': header, 'mapping': map, 'emptyAsNull': emptyAsNull, 'emptyFirst': emptyFirst}));
      upload = null;
      return r;
    },
  );
  if (upload != null) m.api.delete('/api/sql/import/${upload!['token']}').catchError((_) => null);
  if (done != null && context.mounted) {
    toast(context, 'Imported ${plural(((done['inserted'] as num?) ?? 0).toInt(), 'row')} into $table');
    onDone?.call();
  }
}

// ---------------------------------------------------------------- the plan

class PlanView extends StatelessWidget {
  const PlanView({super.key, required this.plan});
  final Map<String, dynamic> plan;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final cols = asList(plan['columns']).map((c) => '$c').toList();
    final rows = asList(plan['rows']).map(asMap).toList();
    return ListView(padding: const EdgeInsets.all(10), children: [
      Note('${plan['analyzed'] == true ? 'Measured: the statement was run' : 'Estimated: the statement was not run'}${plan['rolledBack'] == true ? ', and what it changed was rolled back' : ''}.'),
      if ('${plan['text'] ?? ''}'.isNotEmpty && cols.length > 1) Note('${plan['text']}'),
      if (cols.length <= 1 && '${plan['text'] ?? ''}'.isNotEmpty) MonoBlock('${plan['text']}'),
      for (final r in rows)
        Padding(
          padding: EdgeInsets.only(left: 4.0 + ((r['depth'] as num?) ?? 0) * 14, bottom: 6),
          child: Container(
            padding: const EdgeInsets.all(8),
            decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(6), border: Border.all(color: nx.line)),
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text('${((r['depth'] as num?) ?? 0) > 0 ? '└ ' : ''}${asList(r['cells']).firstOrNull ?? ''}', style: const TextStyle(fontWeight: FontWeight.w600, fontFamily: 'JetBrainsMono', fontSize: 12.5)),
              for (var i = 1; i < cols.length && i < asList(r['cells']).length; i++)
                if ('${asList(r['cells'])[i] ?? ''}'.isNotEmpty) Text('${cols[i]}: ${asList(r['cells'])[i]}', style: TextStyle(fontSize: 12, color: nx.text2)),
            ]),
          ),
        ),
    ]);
  }
}

// ---------------------------------------------------------------- the long work of the server

class WorkController extends ChangeNotifier {
  WorkController(this.m);
  final SqlModel m;
  Map<String, dynamic>? w;
  String? id;
  String? error;
  bool _alive = true;

  /// Starts work ([start] answers {id}) and follows it; its result, or throws its error.
  Future<dynamic> run(Future<dynamic> Function() start) async {
    error = null;
    w = null;
    notifyListeners();
    try {
      id = '${asMap(await start())['id']}';
    } catch (e) {
      error = '$e';
      notifyListeners();
      rethrow;
    }
    final end = await m.pollWork(id!, (x) {
      w = x;
      if (_alive) notifyListeners();
    }, alive: () => _alive);
    if (end['state'] != 'done') throw '${end['error'] ?? end['state']}';
    return end['result'];
  }

  Future<void> cancel() async {
    if (id == null) return;
    try {
      await m.api.post('/api/sql/work/${SqlModel.enc(id!)}/cancel');
    } catch (_) {}
  }

  void clear() {
    w = null;
    error = null;
    notifyListeners();
  }

  @override
  void dispose() {
    _alive = false;
    super.dispose();
  }
}

class WorkView extends StatelessWidget {
  const WorkView({super.key, required this.c});
  final WorkController c;
  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: c,
      builder: (context, _) {
        final nx = Nx.of(context);
        final w = c.w;
        if (c.error != null) return Note(c.error!, error: true);
        if (w == null) return const SizedBox.shrink();
        final st = '${w['state']}';
        final p = w['progress'] as num?;
        final color = st == 'error' ? nx.bad : st == 'done' ? nx.good : st == 'cancelled' ? nx.muted : nx.warn;
        return Card(
          margin: const EdgeInsets.symmetric(vertical: 6),
          child: Padding(
            padding: const EdgeInsets.all(10),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Row(children: [
                StatusChip(st, color: color),
                const Gap.h(8),
                Expanded(child: Text('${w['title']}', style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
                if (st == 'running') TextButton(onPressed: c.cancel, child: Text('Stop', style: TextStyle(color: nx.bad))),
              ]),
              if ('${w['status'] ?? ''}'.isNotEmpty || w['endedAt'] != null)
                Text('${w['status'] ?? ''}${w['endedAt'] != null ? ' · ${fmtMs(((w['endedAt'] as num) - ((w['startedAt'] as num?) ?? 0)))}' : ''}', style: TextStyle(fontSize: 12, color: nx.muted)),
              if (st == 'running' || p != null) Padding(padding: const EdgeInsets.symmetric(vertical: 6), child: LinearProgressIndicator(value: p?.toDouble())),
              if (w['error'] != null) Note('${w['error']}', error: true),
              if ('${w['log'] ?? ''}'.isNotEmpty) MonoBlock('${w['log']}', maxHeight: 220),
            ]),
          ),
        );
      },
    );
  }
}

/// A document of a tool: a title, a scrolling body, "Not connected" with Connect when it needs the connection.
abstract class ToolDoc extends SqlDoc {
  ToolDoc(super.kind, {super.connId, this.db});
  String? db;
}

Widget offline(BuildContext context, SqlModel m, String? connId, VoidCallback after) => EmptyState(
      icon: Icons.link_off,
      title: m.connName(connId),
      message: 'Not connected.',
      action: FilledButton(
        onPressed: () async {
          if (await m.connect(context, connId!)) after();
        },
        child: const Text('Connect'),
      ),
    );

// ---------------------------------------------------------------- sessions

class SessionsDoc extends ToolDoc {
  SessionsDoc({required super.connId}) : super('sessions');
  bool auto = false;
  @override
  String get title => 'Sessions';
  @override
  IconData get icon => Icons.people_outline;
  @override
  Widget build(BuildContext context, SqlModel m) => _Sessions(doc: this, m: m);
}

class _Sessions extends StatefulWidget {
  const _Sessions({required this.doc, required this.m});
  final SessionsDoc doc;
  final SqlModel m;
  @override
  State<_Sessions> createState() => _SessionsState();
}

class _SessionsState extends State<_Sessions> {
  Map<String, dynamic>? _data;
  String? _error;
  Timer? _timer;
  SqlModel get m => widget.m;
  String get id => widget.doc.connId!;

  @override
  void initState() {
    super.initState();
    _load();
    _sync();
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  void _sync() {
    _timer?.cancel();
    if (widget.doc.auto) {
      _timer = Timer.periodic(const Duration(seconds: 5), (_) {
        if (mounted && TickerMode.valuesOf(context).enabled) _load(quiet: true);
      });
    }
  }

  Future<void> _load({bool quiet = false}) async {
    if (!m.isConnected(id)) return setState(() {});
    try {
      final d = asMap(await m.api.get('${m.base(id)}/sessions'));
      if (mounted) {
        setState(() {
          _data = d;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted && !quiet) setState(() => _error = '$e');
    }
  }

  Future<void> _act(String pid, bool cancel) async {
    if (!cancel && !await confirm(context, 'Kill session', message: 'End session $pid? Its open transaction is rolled back.', ok: 'Kill session', danger: true)) return;
    if (!mounted) return;
    final ok = await run(context, () => m.api.post('${m.base(id)}/sessions/kill', {'pid': num.tryParse(pid) ?? pid, 'cancel': cancel}), done: cancel ? 'Asked session $pid to stop its statement' : 'Session $pid was killed');
    if (ok != null) Future<void>.delayed(const Duration(milliseconds: 400), () => _load(quiet: true));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (!m.isConnected(id)) return offline(context, m, id, _load);
    final d = _data;
    final cols = asList(d?['columns']).map((c) => '$c').toList();
    final rows = asList(d?['rows']).map(asList).toList();
    final own = asList(d?['own']).map((x) => '$x').toSet();
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 24), children: [
        Row(children: [
          Expanded(child: Text('${m.connName(id)} · ${plural(rows.length, 'session')}', style: const TextStyle(fontWeight: FontWeight.w600))),
          IntrinsicWidth(child: Check('Every 5 s', widget.doc.auto, (v) {
            setState(() => widget.doc.auto = v);
            _sync();
          })),
          IconButton(onPressed: _load, icon: const Icon(Icons.refresh)),
        ]),
        if (_error != null) Note(_error!, error: true),
        if (d == null && _error == null) const Padding(padding: EdgeInsets.all(30), child: LoadingView()),
        for (final r in rows)
          Card(
            margin: const EdgeInsets.symmetric(vertical: 4),
            child: Padding(
              padding: const EdgeInsets.all(10),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Row(children: [
                  Expanded(child: Text('${cols.isNotEmpty ? cols[0] : 'id'} ${r.isNotEmpty ? r[0] : ''}', style: const TextStyle(fontWeight: FontWeight.w600))),
                  if (own.contains('${r.isNotEmpty ? r[0] : ''}')) StatusChip('Neximus', color: nx.accent2),
                ]),
                for (var i = 1; i < cols.length && i < r.length; i++)
                  if (r[i] != null && '${r[i]}'.isNotEmpty)
                    Text('${cols[i]}: ${'${r[i]}'.length > 300 ? '${'${r[i]}'.substring(0, 300)}…' : r[i]}', style: TextStyle(fontSize: 12.5, fontFamily: i == cols.length - 1 ? 'JetBrainsMono' : null, color: nx.text2)),
                Buttons([
                  if (d?['canCancel'] == true) TextButton(onPressed: () => _act('${r[0]}', true), child: const Text('Cancel query')),
                  TextButton(onPressed: () => _act('${r[0]}', false), child: Text('Kill', style: TextStyle(color: nx.bad))),
                ], end: true),
              ]),
            ),
          ),
      ]),
    );
  }
}

// ---------------------------------------------------------------- users

class UsersDoc extends ToolDoc {
  UsersDoc({required super.connId, super.db}) : super('users');
  @override
  String get title => 'Users';
  @override
  IconData get icon => Icons.manage_accounts_outlined;
  @override
  Widget build(BuildContext context, SqlModel m) => _Users(doc: this, m: m);
}

class _Users extends StatefulWidget {
  const _Users({required this.doc, required this.m});
  final UsersDoc doc;
  final SqlModel m;
  @override
  State<_Users> createState() => _UsersState();
}

class _UsersState extends State<_Users> {
  Map<String, dynamic>? _data;
  String? _error;
  SqlModel get m => widget.m;
  String get id => widget.doc.connId!;
  Map<String, dynamic> get meta => m.meta(id) ?? {};
  String get noun => meta['kind'] == 'postgres' ? 'role' : meta['kind'] == 'mssql' ? 'login' : 'user';

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    if (!m.isConnected(id)) return setState(() {});
    try {
      final d = asMap(await m.api.get('${m.base(id)}/users', query: m.q({'db': widget.doc.db})));
      if (mounted) {
        setState(() {
          _data = d;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  /// Shows the statements (passwords hidden), then runs them.
  Future<bool> _apply(String action, Map<String, dynamic> input, String title) async {
    final body = {'db': widget.doc.db, 'action': action, 'input': input};
    final r = asMap(await req(m.api, 'POST', '${m.base(id)}/users/action', body: body));
    if (!mounted) return false;
    if (!await showStatements(context, title: title, statements: asList(r['statements']).map((x) => '$x').toList(), ok: 'Run', danger: action == 'drop')) return false;
    await req(m.api, 'POST', '${m.base(id)}/users/action', body: {...body, 'apply': true});
    return true;
  }

  Future<void> _create() async {
    final kind = '${meta['kind']}';
    final name = TextEditingController();
    final host = TextEditingController(text: '%');
    final pw = TextEditingController();
    var login = true, createdb = false, createrole = false, superuser = false, dbUser = true;
    final done = await formSheet<bool>(
      context,
      title: 'New $noun',
      ok: 'Continue',
      fields: (ctx, set) => [
        Field('Name', name, mono: true),
        if (kind == 'mysql') Field('May connect from (host)', host, mono: true),
        Field('Password${kind == 'postgres' ? ' (empty: a role that cannot log in with a password)' : ''}', pw, obscure: true),
        if (kind == 'postgres') ...[
          Check('Can log in', login, (v) => set(() => login = v)),
          Check('Can create databases', createdb, (v) => set(() => createdb = v)),
          Check('Can create roles', createrole, (v) => set(() => createrole = v)),
          Check('Superuser', superuser, (v) => set(() => superuser = v)),
        ],
        if (kind == 'mssql') Check('Also create a user for it in the database ${widget.doc.db ?? meta['defaultDb']}', dbUser, (v) => set(() => dbUser = v)),
      ],
      submit: (ctx) async => await _apply('create', {'name': name.text.trim(), 'password': pw.text, 'host': host.text, 'login': login, 'createdb': createdb, 'createrole': createrole, 'superuser': superuser, 'dbUser': dbUser}, 'Create $noun') ? true : null,
    );
    if (done == true && mounted) {
      toast(context, 'Created the $noun');
      _load();
    }
  }

  Future<void> _password(String uid) async {
    final pw = TextEditingController();
    final done = await formSheet<bool>(
      context,
      title: 'Password of $uid',
      ok: 'Continue',
      fields: (ctx, set) => [Field('New password', pw, obscure: true)],
      submit: (ctx) async => await _apply('password', {'id': uid, 'password': pw.text}, 'Change password') ? true : null,
    );
    if (done == true && mounted) toast(context, 'Password changed');
  }

  Future<void> _drop(String uid) async {
    var owned = false;
    final pg = meta['kind'] == 'postgres';
    final done = await formSheet<bool>(
      context,
      title: 'Drop $noun',
      ok: 'Continue',
      danger: true,
      fields: (ctx, set) => [
        Text('Drop $uid?'),
        if (pg) ...[
          Check('First remove its privileges and drop what it owns in the database ${widget.doc.db ?? meta['defaultDb']} (DROP OWNED BY)', owned, (v) => set(() => owned = v)),
          const Note('PostgreSQL refuses to drop a role that still has privileges or owns objects.'),
        ],
      ],
      submit: (ctx) async => await _apply('drop', {'id': uid, 'owned': owned}, 'Drop $noun') ? true : null,
    );
    if (done == true && mounted) {
      toast(context, 'Dropped $uid');
      _load();
    }
  }

  Future<void> _grants(String uid) async {
    final u = asMap(meta['users']);
    final levels = asList(u['levels']).map((x) => '$x').toList();
    const labels = {'global': 'Everything (*.*)', 'database': 'A database', 'schema': 'A schema', 'tables': 'All tables of a schema', 'table': 'One table'};
    var level = levels.isEmpty ? 'database' : levels.first;
    final privileges = TextEditingController();
    final db = TextEditingController(text: '${widget.doc.db ?? meta['defaultDb'] ?? ''}');
    final schema = TextEditingController(text: '${meta['defaultSchema'] ?? ''}');
    final table = TextEditingController();
    final role = TextEditingController();
    var withGrant = false;
    String grants = 'Loading...';
    String? error;
    final kind = '${meta['kind']}';
    Future<void> load(StateSetter set) async {
      try {
        final d = asMap(await req(m.api, 'POST', '${m.base(id)}/users/detail', body: {'db': widget.doc.db, 'user': uid}));
        grants = asList(d['grants']).isEmpty ? '(no privileges)' : asList(d['grants']).join('\n');
      } catch (e) {
        grants = '$e';
      }
      set(() {});
    }

    var first = true;
    await showForm<void>(context, title: 'Privileges of $uid', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, set) {
        if (first) {
          first = false;
          load(set);
        }
        final parts = {
          'db': (level == 'database' || (level == 'table' && kind == 'mysql')) && kind != 'mssql',
          'schema': ['schema', 'tables'].contains(level) || (level == 'table' && kind != 'mysql'),
          'table': level == 'table',
        };
        Future<void> act(String what) async {
          final isRole = what.endsWith('-role');
          final input = isRole
              ? {'id': uid, 'role': role.text.trim()}
              : {'id': uid, 'privileges': privileges.text, 'withGrant': withGrant, 'scope': {'level': level, 'db': db.text.trim(), 'schema': schema.text.trim(), 'table': table.text.trim()}};
          try {
            if (isRole && role.text.trim().isEmpty) throw 'Type the role.';
            if (await _apply(what.startsWith('grant') ? 'grant' : 'revoke', input, what.startsWith('grant') ? 'Grant' : 'Revoke')) {
              if (ctx.mounted) toast(ctx, 'Done');
              error = null;
              load(set);
            }
          } catch (e) {
            set(() => error = '$e');
          }
        }

        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          MonoBlock(grants, maxHeight: 200),
          const Heading('Grant or revoke'),
          Field('Privileges', privileges, hint: asList(u['privileges']).take(6).join(', '), mono: true),
          Pick<String>(label: 'On', value: level, items: [for (final l in levels) (l, labels[l] ?? l)], onChanged: (v) => set(() => level = v)),
          if (parts['db']!) Field('Database', db, mono: true),
          if (parts['schema']!) Field('Schema', schema, mono: true),
          if (parts['table']!) Field('Table', table, mono: true),
          Check('May grant these to others (WITH GRANT OPTION)', withGrant, (v) => set(() => withGrant = v)),
          Buttons([FilledButton(onPressed: () => act('grant'), child: const Text('Grant…')), OutlinedButton(onPressed: () => act('revoke'), child: const Text('Revoke…'))]),
          if (u['roles'] == true || u['dbRoles'] != null) ...[
            Heading(u['dbRoles'] != null ? 'Database role' : 'Role membership'),
            Field('Role', role, mono: true, hint: asList(u['dbRoles']).take(4).join(', ')),
            Buttons([FilledButton(onPressed: () => act('grant-role'), child: const Text('Add to role…')), OutlinedButton(onPressed: () => act('revoke-role'), child: const Text('Remove from role…'))]),
          ],
          if (error != null) Note(error!, error: true),
          Buttons([TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close'))], end: true),
        ]);
      });
    });
    _load();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (!m.isConnected(id)) return offline(context, m, id, _load);
    final d = _data;
    final cols = asList(d?['columns']).map((c) => '$c').toList();
    final rows = asList(d?['rows']).map(asMap).toList();
    String show(Object? v) => v is bool ? (v ? 'yes' : '') : '${v ?? ''}';
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 24), children: [
        Row(children: [
          Expanded(child: Text('${m.connName(id)} · ${plural(rows.length, noun)}${meta['kind'] == 'mssql' ? ' · database ${widget.doc.db ?? meta['defaultDb']}' : ''}', style: const TextStyle(fontWeight: FontWeight.w600))),
          FilledButton.tonalIcon(onPressed: _create, icon: const Icon(Icons.add, size: 18), label: Text(noun)),
          IconButton(onPressed: _load, icon: const Icon(Icons.refresh)),
        ]),
        if (_error != null) Note(_error!, error: true),
        if (d == null && _error == null) const Padding(padding: EdgeInsets.all(30), child: LoadingView()),
        for (final r in rows)
          Card(
            margin: const EdgeInsets.symmetric(vertical: 4),
            child: Padding(
              padding: const EdgeInsets.all(10),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Text(show(asList(r['cells']).firstOrNull), style: const TextStyle(fontWeight: FontWeight.w600)),
                for (var i = 1; i < cols.length && i < asList(r['cells']).length; i++)
                  if (show(asList(r['cells'])[i]).isNotEmpty) Text('${cols[i]}: ${show(asList(r['cells'])[i])}', style: TextStyle(fontSize: 12.5, color: nx.text2)),
                Buttons([
                  TextButton(onPressed: () => _grants('${r['id']}'), child: const Text('Privileges')),
                  TextButton(onPressed: () => _password('${r['id']}'), child: const Text('Password')),
                  TextButton(onPressed: () => _drop('${r['id']}'), child: Text('Drop', style: TextStyle(color: nx.bad))),
                ], end: true),
              ]),
            ),
          ),
      ]),
    );
  }
}

// ---------------------------------------------------------------- backup options and destinations

class DestForm {
  DestForm(Map<String, dynamic> d) {
    final s3 = asMap(d['s3']);
    kind = '${d['kind'] ?? 'local'}';
    if (kind != 'sftp' && kind != 's3') kind = 'local';
    dir.text = '${d['dir'] ?? ''}';
    server = '${d['serverId'] ?? ''}';
    remote.text = '${d['remoteDir'] ?? ''}';
    keepLocal = d['keepLocal'] == true;
    endpoint.text = '${s3['endpoint'] ?? ''}';
    region.text = '${s3['region'] ?? ''}';
    bucket.text = '${s3['bucket'] ?? ''}';
    prefix.text = '${s3['prefix'] ?? ''}';
    access.text = '${s3['accessKey'] ?? ''}';
    pathStyle = s3['pathStyle'] == true;
    secretSet = s3['secretSet'] == true;
  }
  late String kind;
  String server = '';
  bool keepLocal = false, pathStyle = false, secretSet = false;
  final dir = TextEditingController(), remote = TextEditingController(), endpoint = TextEditingController(), region = TextEditingController();
  final bucket = TextEditingController(), prefix = TextEditingController(), access = TextEditingController(), secret = TextEditingController();

  Map<String, dynamic> toJson() => {
        'kind': kind,
        'dir': dir.text.trim(),
        'serverId': server,
        'remoteDir': remote.text.trim(),
        'keepLocal': keepLocal,
        's3': {'endpoint': endpoint.text.trim(), 'region': region.text.trim(), 'bucket': bucket.text.trim(), 'prefix': prefix.text.trim(), 'accessKey': access.text.trim(), 'secret': secret.text, 'pathStyle': pathStyle},
      };

  List<Widget> fields(StateSetter set, List<Map<String, dynamic>> servers) => [
        Pick<String>(label: 'Destination', value: kind, items: const [('local', 'A folder on the server'), ('sftp', 'An SSH server (SFTP)'), ('s3', 'S3-compatible storage')], onChanged: (v) => set(() => kind = v)),
        if (kind == 'local') Field('Folder', dir, hint: '/home/me/backups', mono: true),
        if (kind == 'sftp') ...[
          Pick<String>(label: 'SSH server', value: server, items: servers.isEmpty ? [('', '(no SSH servers saved)')] : [for (final s in servers) ('${s['id']}', '${s['name']}')], onChanged: (v) => set(() => server = v)),
          Field('Folder there', remote, hint: '/var/backups', mono: true),
        ],
        if (kind == 's3') ...[
          Field('Endpoint', endpoint, hint: 'https://s3.amazonaws.com', mono: true),
          Field('Region', region, hint: 'us-east-1'),
          Field('Bucket', bucket, mono: true),
          Field('Prefix (folder)', prefix, mono: true),
          Field('Access key', access, mono: true),
          Field('Secret key', secret, obscure: true, hint: secretSet ? '(saved - leave empty to keep it)' : null),
          Check('Bucket in the path (MinIO and most self-hosted servers)', pathStyle, (v) => set(() => pathStyle = v)),
        ],
        if (kind != 'local') Check('Keep a copy on the server too', keepLocal, (v) => set(() => keepLocal = v)),
      ];
}

class BackupOptsForm {
  BackupOptsForm(Map<String, dynamic> o, this.fam) {
    engine = '${o['engine'] ?? 'native'}';
    content = '${o['content'] ?? 'both'}';
    compression = '${o['compression'] ?? 'gzip'}';
    layout = '${o['layout'] ?? 'file'}';
    pgFormat = '${o['pgFormat'] ?? 'plain'}';
    passphraseSet = o['passphraseSet'] == true;
    name.text = '${o['name'] ?? ''}';
    tables.text = asList(o['tables']).join(', ');
    dest = DestForm(asMap(o['dest']).isEmpty ? {'kind': 'local'} : asMap(o['dest']));
  }
  final String fam;
  late String engine, content, compression, layout, pgFormat;
  bool passphraseSet = false;
  final passphrase = TextEditingController(), name = TextEditingController(), tables = TextEditingController();
  late DestForm dest;

  Map<String, dynamic> toJson(String? db) => {
        'db': db ?? '',
        'engine': engine,
        'content': content,
        'compression': compression,
        'layout': layout,
        'pgFormat': pgFormat,
        'passphrase': passphrase.text,
        'name': name.text.trim(),
        'tables': [for (final t in tables.text.split(',')) if (t.trim().isNotEmpty) t.trim()],
        'dest': dest.toJson(),
      };

  List<Widget> fields(StateSetter set) {
    final tool = fam == 'mysql' || fam == 'postgres';
    return [
      Pick<String>(label: 'Engine', value: engine, items: [('native', 'Built-in (any database, no tools needed)'), if (tool) ('tool', fam == 'mysql' ? 'mysqldump' : 'pg_dump')], onChanged: (v) => set(() => engine = v)),
      Pick<String>(label: 'Content', value: content, items: const [('both', 'Structure and rows'), ('schema', 'Structure only'), ('data', 'Rows only')], onChanged: (v) => set(() => content = v)),
      Pick<String>(label: 'Compression', value: compression, items: const [('gzip', 'gzip'), ('zstd', 'zstd'), ('none', 'None')], onChanged: (v) => set(() => compression = v)),
      Pick<String>(label: 'Layout', value: layout, items: const [('file', 'One file'), ('folder', 'A folder (a file per table)'), ('tar', 'A tar archive')], onChanged: (v) => set(() => layout = v)),
      if (fam == 'postgres' && engine == 'tool') Pick<String>(label: 'pg_dump format', value: pgFormat, items: const [('plain', 'SQL script'), ('custom', 'Custom archive'), ('directory', 'Directory')], onChanged: (v) => set(() => pgFormat = v)),
      Field('Encrypt with a passphrase (optional)', passphrase, obscure: true, hint: passphraseSet ? '(saved - leave empty to keep it)' : 'AES-256-GCM'),
      Field("File name start (empty: the database's name)", name, mono: true),
      Field('Only these tables (comma separated, empty: all)', tables, mono: true),
    ];
  }
}

// ---------------------------------------------------------------- backup / restore

class BackupDoc extends ToolDoc {
  BackupDoc({required super.connId, super.db}) : super('backup');
  String mode = 'backup';
  @override
  String get title => 'Backup';
  @override
  IconData get icon => Icons.backup_outlined;
  @override
  Widget build(BuildContext context, SqlModel m) => _Backup(doc: this, m: m);
}

class _Backup extends StatefulWidget {
  const _Backup({required this.doc, required this.m});
  final BackupDoc doc;
  final SqlModel m;
  @override
  State<_Backup> createState() => _BackupState();
}

class _BackupState extends State<_Backup> {
  SqlModel get m => widget.m;
  String get id => widget.doc.connId!;
  Map<String, dynamic>? _tools;
  List<Map<String, dynamic>> _servers = [];
  List<String> _dbs = [];
  String _home = '';
  String? _error;
  bool _loaded = false;
  // backup
  String _db = '';
  BackupOptsForm? _opts;
  String? _bError;
  // restore
  String _from = 'local';
  final _path = TextEditingController();
  Map<String, dynamic>? _upload;
  final DestForm _rdest = DestForm({'kind': 'sftp'});
  List<Map<String, dynamic>> _remoteList = [];
  String _remoteName = '';
  final _rpass = TextEditingController();
  Map<String, dynamic>? _pv;
  final Map<String, bool> _tables = {};
  String _target = 'new';
  final _targetDb = TextEditingController();
  final _confirm = TextEditingController();
  bool _cont = false, _ignoreSum = false;
  String? _rError;
  // classic
  String _action = 'backup';
  String _where = 'local';
  final _file = TextEditingController();
  bool _touched = false;
  String _format = '';
  bool _schemaOnly = false, _dataOnly = false;
  PickedFile? _classicUpload;
  String? _cError;
  final Map<String, bool> _logs = {};

  Map<String, dynamic> get meta => m.meta(id) ?? {};

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    if (!m.isConnected(id)) return setState(() {});
    try {
      final t = asMap(await m.api.get('${m.base(id)}/dump/tools'));
      final dbs = meta['hasDatabases'] == true ? (await m.loadDatabases(id)).map((d) => '${d['name']}').toList() : <String>[];
      final servers = await m.sshServers();
      var home = '';
      try {
        home = '${asMap(await m.api.get('/api/local/home'))['path'] ?? ''}';
      } catch (_) {}
      if (!mounted) return;
      setState(() {
        _tools = t;
        _dbs = dbs;
        _servers = servers;
        _home = home;
        _db = widget.doc.db ?? '${meta['defaultDb'] ?? ''}';
        _opts = BackupOptsForm({'dest': {'kind': 'local', 'dir': home.isEmpty ? '' : '$home/backups'}}, '${meta['kind']}');
        _targetDb.text = meta['hasDatabases'] == true ? '${_db.isEmpty ? 'restored' : _db}_restored' : '';
        _format = meta['kind'] == 'postgres' ? 'plain' : meta['kind'] == 'sqlite' ? 'db' : '';
        _loaded = true;
        _error = null;
      });
      _suggest();
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  String _stamp() {
    final d = DateTime.now();
    String p(int n) => n.toString().padLeft(2, '0');
    return '${d.year}${p(d.month)}${p(d.day)}-${p(d.hour)}${p(d.minute)}';
  }

  void _suggest() {
    final kind = '${meta['kind']}';
    if (_action == 'backup') {
      final name = _db.isNotEmpty ? _db : m.connName(id).replaceAll(RegExp(r'[^\w.-]+'), '_');
      final ext = kind == 'mssql' ? 'bak' : _format == 'custom' ? 'dump' : _format == 'db' ? 'db' : 'sql';
      final dir = kind == 'mssql' ? '/var/opt/mssql/data' : _where == 'server' ? '/tmp' : _home;
      _file.text = '$dir/$name-${_stamp()}.$ext';
    } else if (!_touched) {
      _file.text = '';
    }
  }

  Future<void> _startBackup() async {
    setState(() => _bError = null);
    try {
      await req(m.api, 'POST', '${m.base(id)}/backup', body: _opts!.toJson(_db));
      if (mounted) toast(context, 'Backup started');
      m.refresh();
    } catch (e) {
      if (mounted) setState(() => _bError = '$e');
    }
  }

  Map<String, dynamic> _source() {
    if (_from == 'upload') return {'upload': _upload?['token']};
    if (_from == 'remote') {
      final dest = _rdest.toJson();
      return {'kind': dest['kind'], 'path': _remoteName, 'dest': dest};
    }
    return {'kind': 'local', 'path': _path.text.trim()};
  }

  Future<void> _preview() async {
    setState(() {
      _pv = {'loading': true};
      _rError = null;
    });
    try {
      final p = asMap(await req(m.api, 'POST', '${m.base(id)}/restore/preview', body: {'source': _source(), 'passphrase': _rpass.text}));
      _tables
        ..clear()
        ..addAll({for (final t in asList(p['tables']).map(asMap)) '${t['name']}': true});
      setState(() => _pv = p);
    } catch (e) {
      setState(() {
        _pv = null;
        _rError = '$e';
      });
    }
  }

  Future<void> _restore() async {
    final all = _tables.keys.toList();
    final tables = all.isNotEmpty && _tables.values.any((v) => !v) ? [for (final e in _tables.entries) if (e.value) e.key] : <String>[];
    final body = {'source': _source(), 'passphrase': _rpass.text, 'target': _target, 'targetDb': _targetDb.text.trim(), 'confirm': _confirm.text.trim(), 'tables': tables, 'continueOnError': _cont, 'ignoreChecksum': _ignoreSum};
    if (_target != 'new' && !await confirm(context, 'Restore', message: '${_target == 'replace' ? 'Replace' : 'Restore on top of'} ${_targetDb.text}? What is there now is overwritten.', ok: 'Restore', danger: true)) return;
    setState(() => _rError = null);
    try {
      await req(m.api, 'POST', '${m.base(id)}/restore', body: body);
      if (mounted) toast(context, 'Restore started');
      m.refresh();
    } catch (e) {
      if (mounted) setState(() => _rError = '$e');
    }
  }

  Future<void> _classic() async {
    final kind = '${meta['kind']}';
    final body = <String, dynamic>{
      'action': _action,
      'db': _db,
      'where': _where,
      'file': _file.text.trim(),
      'options': {'format': _format, 'schemaOnly': _schemaOnly, 'dataOnly': _dataOnly},
    };
    setState(() => _cError = null);
    if (_action == 'restore' && _where == 'local' && _classicUpload != null) {
      try {
        final up = asMap(await m.api.upload('/api/sql/import/upload', _classicUpload!.bytes, query: {'name': _classicUpload!.name}, method: 'PUT'));
        body['upload'] = up['token'];
        body['file'] = _classicUpload!.name;
      } catch (e) {
        setState(() => _cError = '$e');
        return;
      }
    }
    if (!mounted) return;
    if (_action == 'restore' && !await confirm(context, 'Restore', message: 'Restore ${_db.isNotEmpty ? _db : m.connName(id)} from ${body['file']}?\n\n${kind == 'mssql' || kind == 'sqlite' ? 'The current content is replaced.' : 'The file runs on top of the current content.'}', ok: 'Restore', danger: true)) return;
    for (;;) {
      try {
        await req(m.api, 'POST', '${m.base(id)}/dump', body: body);
        break;
      } on ReqError catch (e) {
        if (e.data?['exists'] == true && mounted && await confirm(context, 'File exists', message: '${e.message} Overwrite it?', ok: 'Overwrite', danger: true)) {
          asMap(body['options'])['overwrite'] = true;
          continue;
        }
        if (e.data?['exists'] != true && mounted) setState(() => _cError = e.message);
        return;
      }
    }
    if (mounted) toast(context, '${_action == 'backup' ? 'Backup' : 'Restore'} started');
    m.refresh();
  }

  Widget _jobs() {
    final nx = Nx.of(context);
    final jobs = m.jobs.where((j) => j['connId'] == id).toList().reversed.toList();
    if (jobs.isEmpty) return const Note('No backups or restores yet in this session. They run in the Neximus server, so they keep going when you close the app.');
    final colors = {'running': nx.warn, 'done': nx.good, 'error': nx.bad, 'cancelled': nx.muted};
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Heading('Jobs', trailing: TextButton(onPressed: () => run(context, () => m.api.post('/api/sql/jobs/clear')), child: const Text('Clear finished'))),
      for (final j in jobs)
        Builder(builder: (context) {
          final jid = '${j['id']}';
          final st = '${j['state']}';
          final open = _logs[jid] ?? (st == 'running' || st == 'error');
          final outputs = asList(j['outputs']).isNotEmpty ? asList(j['outputs']) : [j['file']];
          return Card(
            margin: const EdgeInsets.symmetric(vertical: 4),
            child: Padding(
              padding: const EdgeInsets.all(10),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Row(children: [
                  StatusChip(st, color: colors[st]),
                  const Gap.h(8),
                  Expanded(child: Text('${j['action'] == 'backup' ? 'Backup' : 'Restore'}${'${j['db'] ?? ''}'.isNotEmpty ? ' of ${j['db']}' : ''}', style: const TextStyle(fontWeight: FontWeight.w600))),
                ]),
                Text('${j['file']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 11.5), maxLines: 2, overflow: TextOverflow.ellipsis),
                Text('${when(j['startedAt'] as num?)}${j['endedAt'] != null ? ' · ${fmtMs((j['endedAt'] as num) - ((j['startedAt'] as num?) ?? 0))}' : ''}${j['size'] != null ? ' · ${humanBytes(j['size'] as num)}' : ''}', style: TextStyle(fontSize: 12, color: nx.muted)),
                if (st == 'running' && j['progress'] != null) Padding(padding: const EdgeInsets.symmetric(vertical: 6), child: LinearProgressIndicator(value: (j['progress'] as num).toDouble())),
                Buttons([
                  if (st == 'running') TextButton(onPressed: () => run(context, () => m.api.post('/api/sql/jobs/${SqlModel.enc(jid)}/cancel')), child: Text('Cancel', style: TextStyle(color: nx.bad))),
                  if (st == 'done' && j['action'] == 'backup' && j['where'] != 'server')
                    for (var i = 0; i < outputs.length; i++)
                      TextButton(onPressed: () => downloadAndSave(context, '/api/sql/jobs/${SqlModel.enc(jid)}/download', query: {'i': i}, fallback: 'backup'), child: Text('Download${outputs.length > 1 ? ' ${i + 1}' : ''}')),
                  TextButton(onPressed: () => setState(() => _logs[jid] = !open), child: Text(open ? 'Hide log' : 'Log')),
                ], end: true),
                if (open) MonoBlock('${'${j['log'] ?? ''}'.isEmpty ? '...' : j['log']}', maxHeight: 220),
              ]),
            ),
          );
        }),
    ]);
  }

  List<Widget> _backupForm() => [
        if (meta['hasDatabases'] == true) Pick<String>(label: 'Database', value: _db, items: [for (final d in _dbs) (d, d)], onChanged: (v) => setState(() => _db = v)),
        ..._opts!.fields(setState),
        ..._opts!.dest.fields(setState, _servers),
        if (_bError != null) Note(_bError!, error: true),
        Buttons([
          FilledButton(onPressed: _startBackup, child: const Text('Start backup')),
          OutlinedButton(
            onPressed: () async {
              setState(() => _bError = null);
              try {
                final r = asMap(await req(m.api, 'POST', '/api/sql/backup/test', body: {'dest': _opts!.dest.toJson()}));
                if (mounted) toast(context, '${r['message']}');
              } catch (e) {
                if (mounted) setState(() => _bError = '$e');
              }
            },
            child: const Text('Test destination'),
          ),
          OutlinedButton(onPressed: () => backupTaskDialog(context, m, connId: id, config: _opts!.toJson(_db)), child: const Text('Save as task…')),
        ]),
        Note(_opts!.dest.kind == 'local' ? 'A finished backup on the server can be downloaded from its job below.' : 'The backup is written on the server, then sent to the destination.'),
      ];

  List<Widget> _restoreForm() {
    final nx = Nx.of(context);
    final pv = _pv;
    return [
      Pick<String>(label: 'From', value: _from, items: const [('local', 'A file or folder on the server'), ('upload', 'A file from this phone'), ('remote', 'A destination (SFTP / S3)')], onChanged: (v) => setState(() => _from = v)),
      if (_from == 'local') Field('Path on the server', _path, mono: true),
      if (_from == 'upload')
        Buttons([
          OutlinedButton.icon(
            onPressed: () async {
              final f = await pickFile(context, maxBytes: 2 << 30);
              if (f == null) return;
              setState(() => _rError = 'Uploading ${f.name}…');
              try {
                final up = asMap(await m.api.upload('/api/sql/import/upload', f.bytes, query: {'name': f.name}, method: 'PUT'));
                setState(() {
                  _upload = up;
                  _rError = null;
                });
                if (mounted) toast(context, 'Uploaded ${f.name} (${humanBytes(f.bytes.length)})');
              } catch (e) {
                setState(() => _rError = '$e');
              }
            },
            icon: const Icon(Icons.upload_file, size: 18),
            label: Text(_upload == null ? 'Backup file...' : '${_upload!['name']}'),
          ),
        ]),
      if (_from == 'remote') ...[
        ..._rdest.fields(setState, _servers),
        Buttons([
          OutlinedButton(
            onPressed: () async {
              try {
                final l = asList(await req(m.api, 'POST', '/api/sql/backup/list', body: {'dest': _rdest.toJson()})).map(asMap).where((x) => !'${x['name']}'.endsWith('.sha256')).toList();
                setState(() {
                  _remoteList = l;
                  _remoteName = l.isEmpty ? '' : '${l.first['name']}';
                });
              } catch (e) {
                setState(() => _rError = '$e');
              }
            },
            child: const Text('List backups'),
          ),
        ]),
        Pick<String>(label: 'Backup', value: _remoteName, items: _remoteList.isEmpty ? [('', '(list the destination first)')] : [for (final x in _remoteList) ('${x['name']}', '${x['name']}${x['dir'] == true ? '/' : ' (${humanBytes(x['size'] as num?)})'}')], onChanged: (v) => setState(() => _remoteName = v)),
      ],
      Field('Passphrase (encrypted backups)', _rpass, obscure: true),
      Buttons([OutlinedButton(onPressed: _preview, child: const Text('Preview'))]),
      if (pv?['loading'] == true) const Note('Reading the backup…'),
      if (pv != null && pv['loading'] != true) ...[
        Note('${pv['source']} · ${pv['layers']}${pv['checksum'] == true ? ' · checksum matches' : pv['checksum'] == false ? ' · checksum does NOT match' : ''}${pv['native'] == true && pv['complete'] != true ? ' · incomplete' : ''}', error: pv['checksum'] == false),
        for (final n in asList(pv['notes'])) Note('$n'),
        if (_tables.isNotEmpty) ...[
          Check('All ${_tables.length} tables', _tables.values.every((v) => v), (v) => setState(() => _tables.updateAll((_, _) => v))),
          Wrap(children: [
            for (final t in asList(pv['tables']).map(asMap))
              IntrinsicWidth(child: Check('${t['name']}${t['rows'] != null ? ' (${fmtCount(t['rows'] as num)})' : ''}', _tables['${t['name']}'] ?? true, (v) => setState(() => _tables['${t['name']}'] = v))),
          ]),
        ],
        if (asList(pv['objects']).isNotEmpty) Note('Also: ${asList(pv['objects']).map(asMap).take(40).map((o) => '${o['kind']} ${o['name']}').join(', ')}${asList(pv['objects']).length > 40 ? '…' : ''}'),
      ],
      Pick<String>(label: 'Restore into', value: _target, items: [('new', 'A new ${meta['hasDatabases'] == true ? 'database' : 'database file'}'), ('existing', 'The existing one (on top)'), ('replace', 'Replace it entirely')], onChanged: (v) => setState(() => _target = v)),
      Field(meta['hasDatabases'] == true ? 'Database' : 'Database file', _targetDb, mono: true),
      if (_target != 'new') Field('Type the name to confirm', _confirm, mono: true),
      Check('Continue after a failed statement', _cont, (v) => setState(() => _cont = v)),
      Check('Restore although the checksum does not match', _ignoreSum, (v) => setState(() => _ignoreSum = v)),
      if (_rError != null) Note(_rError!, error: true),
      Buttons([FilledButton(style: FilledButton.styleFrom(backgroundColor: nx.bad), onPressed: _restore, child: const Text('Start restore'))]),
    ];
  }

  List<Widget> _classicForm() {
    final kind = '${meta['kind']}';
    final t = _tools ?? {};
    final set = asMap(_where == 'server' ? t['server'] : t['local']);
    final need = _action == 'backup' ? ['dump'] : kind == 'postgres' ? ['restore', 'restoreCustom'] : ['restore'];
    final missing = need.where((k) => set[k] == null).toList();
    final names = asMap(t['names']);
    String? hint;
    if (kind == 'mssql') {
      hint = _action == 'backup' ? 'BACKUP DATABASE writes the file on the machine SQL Server runs on; its service account needs write access to the folder.' : 'RESTORE DATABASE replaces the database with the backup. Every connection to it is closed first.';
    } else if (_action == 'restore') {
      hint = kind == 'sqlite' ? 'An SQL script is run on this database; a database file replaces it (the current file is kept next to it).' : kind == 'postgres' ? 'A custom archive is restored with pg_restore, an SQL script with psql. Both run on top of the database as it is.' : 'The script is run with the mysql client, on top of the database as it is.';
    }
    return [
      Pick<String>(label: 'Action', value: _action, items: const [('backup', 'Backup (dump) a database to a file'), ('restore', 'Restore a database from a file')], onChanged: (v) {
        setState(() => _action = v);
        _suggest();
      }),
      if (meta['hasDatabases'] == true) Pick<String>(label: 'Database', value: _db, items: [for (final d in _dbs) (d, d)], onChanged: (v) {
        setState(() => _db = v);
        _suggest();
      }),
      if (t['builtIn'] != true && (kind == 'mysql' || kind == 'postgres')) ...[
        Pick<String>(label: 'Run the tools on', value: _where, items: [('local', 'This machine'), if (t['server'] != null) ('server', '${t['serverName']} (the SSH server of the tunnel)')], onChanged: (v) {
          setState(() => _where = v);
          _suggest();
        }),
        Note(missing.isNotEmpty
            ? 'Not found ${_where == 'server' ? 'on ${t['serverName']}' : 'on this machine'}: ${missing.map((k) => names[k] ?? k).join(', ')}. Install the ${kind == 'mysql' ? 'MySQL or MariaDB' : 'PostgreSQL'} client tools${_where == 'local' && t['server'] != null ? ', or run them on the SSH server' : ''}.'
            : 'Uses ${need.map((k) => set[k]).join(' and ')}.', error: missing.isNotEmpty),
      ],
      Field(kind == 'mssql' ? 'File on the SQL Server machine' : _where == 'server' ? 'File on ${t['serverName']}' : 'File on this machine', _file, mono: true, onChanged: (_) => _touched = true),
      if (_action == 'restore' && _where == 'local' && kind != 'mssql')
        Buttons([
          OutlinedButton.icon(
            onPressed: () async {
              final f = await pickFile(context, maxBytes: 2 << 30);
              setState(() => _classicUpload = f);
            },
            icon: const Icon(Icons.upload_file, size: 18),
            label: Text(_classicUpload == null ? '…or a file from this phone' : _classicUpload!.name),
          ),
        ]),
      if (hint != null) Note(hint),
      if (_action == 'backup') ...[
        if (kind == 'postgres') Pick<String>(label: 'Format', value: _format, items: const [('plain', 'SQL script (.sql), restored with psql'), ('custom', 'Custom archive (.dump), restored with pg_restore')], onChanged: (v) {
          setState(() => _format = v);
          _suggest();
        }),
        if (kind == 'sqlite') Pick<String>(label: 'Format', value: _format, items: const [('db', 'A copy of the database file (VACUUM INTO)'), ('sql', 'SQL script')], onChanged: (v) {
          setState(() => _format = v);
          _suggest();
        }),
        if (kind != 'mssql') ...[
          Check('Structure only (no rows)', _schemaOnly, (v) => setState(() => _schemaOnly = v)),
          Check('Rows only (no structure)', _dataOnly, (v) => setState(() => _dataOnly = v)),
        ],
      ],
      if (_cError != null) Note(_cError!, error: true),
      Buttons([FilledButton(style: _action == 'restore' ? FilledButton.styleFrom(backgroundColor: Nx.of(context).bad) : null, onPressed: _classic, child: Text(_action == 'backup' ? 'Start backup' : 'Start restore'))]),
    ];
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: m,
      builder: (context, _) {
        if (!m.isConnected(id)) return offline(context, m, id, _load);
        if (_error != null) return ErrorView(error: _error!, onRetry: _load);
        if (!_loaded) return const LoadingView();
        final mode = widget.doc.mode;
        return ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
          Text('${m.connName(id)} · Backup and restore', style: const TextStyle(fontWeight: FontWeight.w600)),
          const Gap(8),
          Segments<String>(value: mode, items: const [('backup', 'Backup'), ('restore', 'Restore'), ('classic', 'Classic (dump tools)')], onChanged: (v) => setState(() => widget.doc.mode = v)),
          const Gap(10),
          ...switch (mode) { 'restore' => _restoreForm(), 'classic' => _classicForm(), _ => _backupForm() },
          const Divider(height: 30),
          _jobs(),
        ]);
      },
    );
  }
}

// ---------------------------------------------------------------- tasks

Future<Map<String, dynamic>?> backupTaskDialog(BuildContext context, SqlModel m, {Map<String, dynamic>? task, String? connId, Map<String, dynamic> config = const {}}) async {
  final servers = await m.sshServers();
  if (!context.mounted) return null;
  var cid = '${task?['connId'] ?? connId ?? (m.connections.isNotEmpty ? m.connections.first['id'] : '')}';
  final cfg = task != null ? asMap(task['config']) : config;
  final fam = '${m.meta(cid)?['kind'] ?? family('${m.conn(cid)?['kind']}')}';
  final opts = BackupOptsForm(cfg, fam);
  final name = TextEditingController(text: '${task?['name'] ?? 'Backup of ${m.connName(cid)}'}');
  final db = TextEditingController(text: '${cfg['db'] ?? ''}');
  final sched = TextEditingController(text: '${task?['schedule'] ?? ''}');
  final keepLast = TextEditingController(text: '${task?['keepLast'] ?? ''}');
  final keepDays = TextEditingController(text: '${task?['keepDays'] ?? ''}');
  var on = task == null || task['scheduled'] == true;
  final done = await formSheet<Map<String, dynamic>>(
    context,
    title: task != null ? 'Edit ${task['name']}' : 'New backup task',
    ok: task != null ? 'Save' : 'Create task',
    fields: (ctx, set) => [
      Field('Name', name),
      Pick<String>(label: 'Connection', value: cid, items: [for (final c in m.connections) ('${c['id']}', '${c['name']}')], onChanged: (v) => set(() => cid = v)),
      Field('Database (empty: the default)', db, mono: true),
      Field('Schedule (systemd calendar)', sched, hint: 'daily · Mon..Fri *-*-* 02:00', mono: true),
      Field('Keep the last N backups', keepLast, number: true),
      Field('Keep the backups of the last N days', keepDays, number: true),
      Check("Run on its schedule (a systemd timer of the server's user)", on, (v) => set(() => on = v)),
      ...opts.fields(set),
      ...opts.dest.fields(set, servers),
    ],
    submit: (ctx) async {
      final body = {
        'kind': 'backup',
        'name': name.text.trim(),
        'connId': cid,
        'schedule': sched.text.trim(),
        'scheduled': on && sched.text.trim().isNotEmpty,
        'keepLast': int.tryParse(keepLast.text),
        'keepDays': int.tryParse(keepDays.text),
        'config': opts.toJson(db.text.trim()),
      };
      return asMap(task != null ? await req(m.api, 'PUT', '/api/sql/tasks/${SqlModel.enc('${task['id']}')}', body: body) : await req(m.api, 'POST', '/api/sql/tasks', body: body));
    },
  );
  if (done != null && context.mounted) toast(context, 'Saved the task ${done['name']}');
  return done;
}

/// Saves a transfer or a compare as a task.
Future<void> saveAsTask(BuildContext context, SqlModel m, String kind, String connId, Map<String, dynamic> config, String name) async {
  final n = TextEditingController(text: name);
  final sched = TextEditingController();
  final done = await formSheet<Map<String, dynamic>>(
    context,
    title: 'Save as task',
    ok: 'Save task',
    fields: (ctx, set) => [
      Field('Name', n),
      Field('Schedule (systemd calendar, optional)', sched, hint: 'daily, Mon *-*-* 02:00, *-*-* 03:30:00', mono: true),
      const Note('A scheduled task runs on the server even when no page is open. Manage tasks in the Tasks tab.'),
    ],
    submit: (ctx) async => asMap(await req(m.api, 'POST', '/api/sql/tasks', body: {'kind': kind, 'name': n.text.trim(), 'connId': connId, 'config': config, 'schedule': sched.text.trim(), 'scheduled': sched.text.trim().isNotEmpty})),
  );
  if (done != null && context.mounted) toast(context, 'Saved the task ${done['name']}');
}

class TasksDoc extends ToolDoc {
  TasksDoc() : super('tasks');
  @override
  String get title => 'Tasks';
  @override
  IconData get icon => Icons.schedule;
  @override
  Widget build(BuildContext context, SqlModel m) => _Tasks(m: m);
}

class _Tasks extends StatefulWidget {
  const _Tasks({required this.m});
  final SqlModel m;
  @override
  State<_Tasks> createState() => _TasksState();
}

class _TasksState extends State<_Tasks> {
  List<Map<String, dynamic>>? _list;
  String? _error;
  late final WorkController _work = WorkController(widget.m);
  SqlModel get m => widget.m;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _work.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final l = asList(await m.api.get('/api/sql/tasks')).map(asMap).toList();
      if (mounted) {
        setState(() {
          _list = l;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _act(String a, Map<String, dynamic> t) async {
    final tid = SqlModel.enc('${t['id']}');
    try {
      switch (a) {
        case 'run':
          await _work.run(() => m.api.post('/api/sql/tasks/$tid/run'));
          if (mounted) toast(context, '${t['name']} finished');
        case 'log':
          final r = asMap(await m.api.get('/api/sql/tasks/$tid/log'));
          if (mounted) await showTextSheet(context, 'Log of ${t['name']}', '${'${r['log'] ?? ''}'.isEmpty ? '(empty)' : r['log']}');
        case 'edit':
          await backupTaskDialog(context, m, task: t);
        case 'del':
          if (!await confirm(context, 'Delete task', message: 'Delete ${t['name']}, its schedule and its log?', ok: 'Delete', danger: true)) return;
          await m.api.delete('/api/sql/tasks/$tid');
      }
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    _load();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final list = _list;
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
        Row(children: [
          const Expanded(child: Note('Saved backups, transfers and compares; with a schedule they run on the server on their own.')),
          FilledButton.tonalIcon(
            onPressed: () async {
              if (await backupTaskDialog(context, m) != null) _load();
            },
            icon: const Icon(Icons.add, size: 18),
            label: const Text('Backup task'),
          ),
        ]),
        if (_error != null) Note(_error!, error: true),
        WorkView(c: _work),
        if (list == null && _error == null) const Padding(padding: EdgeInsets.all(30), child: LoadingView()),
        if (list != null && list.isEmpty) const Note('No tasks yet. Make a backup task here, or save a transfer or a compare as a task from its tab.'),
        for (final t in list ?? const <Map<String, dynamic>>[])
          Card(
            margin: const EdgeInsets.symmetric(vertical: 4),
            child: Padding(
              padding: const EdgeInsets.all(10),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Text('${t['name']}', style: const TextStyle(fontWeight: FontWeight.w600)),
                Text('${t['kind']} · ${m.connName('${t['connId']}')}', style: TextStyle(fontSize: 12.5, color: nx.muted)),
                if ('${t['schedule'] ?? ''}'.isNotEmpty)
                  Check(
                    'On its schedule: ${t['schedule']}',
                    t['scheduled'] == true,
                    (v) async {
                      await run(context, () => m.api.post('/api/sql/tasks/${SqlModel.enc('${t['id']}')}/schedule', {'on': v}), done: v ? '${t['name']} runs on its schedule' : '${t['name']} no longer runs on its own');
                      _load();
                    },
                  )
                else
                  Text('by hand', style: TextStyle(fontSize: 12.5, color: nx.muted)),
                if (t['lastRun'] != null)
                  Text('${asMap(t['lastRun'])['ok'] == true ? 'ok' : 'failed'} ${when(asMap(t['lastRun'])['at'] as num?)}${'${asMap(t['lastRun'])['message'] ?? ''}'.isNotEmpty ? ' · ${asMap(t['lastRun'])['message']}' : ''}', style: TextStyle(fontSize: 12.5, color: asMap(t['lastRun'])['ok'] == true ? nx.good : nx.bad))
                else
                  Text('never run', style: TextStyle(fontSize: 12.5, color: nx.muted)),
                Buttons([
                  FilledButton.tonal(onPressed: () => _act('run', t), child: const Text('Run now')),
                  TextButton(onPressed: () => _act('log', t), child: const Text('Log')),
                  if (t['kind'] == 'backup') TextButton(onPressed: () => _act('edit', t), child: const Text('Edit')),
                  TextButton(onPressed: () => _act('del', t), child: Text('Delete', style: TextStyle(color: nx.bad))),
                ], end: true),
              ]),
            ),
          ),
      ]),
    );
  }
}

// ---------------------------------------------------------------- monitor

class MonitorDoc extends ToolDoc {
  MonitorDoc({required super.connId}) : super('monitor');
  bool sizes = false;
  @override
  String get title => 'Monitor';
  @override
  IconData get icon => Icons.monitor_heart_outlined;
  @override
  Widget build(BuildContext context, SqlModel m) => _Monitor(doc: this, m: m);
}

class _Monitor extends StatefulWidget {
  const _Monitor({required this.doc, required this.m});
  final MonitorDoc doc;
  final SqlModel m;
  @override
  State<_Monitor> createState() => _MonitorState();
}

class _MonitorState extends State<_Monitor> {
  Map<String, dynamic>? _s, _last;
  double? _rate;
  String? _error;
  Timer? _timer;
  SqlModel get m => widget.m;
  String get id => widget.doc.connId!;

  @override
  void initState() {
    super.initState();
    _tick();
    _timer = Timer.periodic(const Duration(seconds: 3), (_) {
      if (mounted && TickerMode.valuesOf(context).enabled && AppState.instance.foreground) _tick();
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _tick() async {
    if (!m.isConnected(id)) return setState(() {});
    try {
      final s = asMap(await m.api.get('${m.base(id)}/monitor', query: {if (widget.doc.sizes) 'sizes': 1}));
      final o = asMap(s['overview']);
      final p = _last;
      _rate = null;
      if (p != null && o['queries'] != null && asMap(p['overview'])['queries'] != null) {
        final dt = (((s['at'] as num) - (p['at'] as num)) / 1000).clamp(0.001, 1e9);
        _rate = (((o['queries'] as num) - (asMap(p['overview'])['queries'] as num)) / dt).clamp(0, double.infinity).toDouble();
      }
      _last = s;
      if (mounted) {
        setState(() {
          _s = s;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _kill(String pid, bool cancel) async {
    if (!cancel && !await confirm(context, 'Kill session', message: 'End session $pid? Its open transaction is rolled back.', ok: 'Kill session', danger: true)) return;
    if (!mounted) return;
    await run(context, () => m.api.post('${m.base(id)}/sessions/kill', {'pid': pid, 'cancel': cancel}), done: cancel ? 'Asked it to stop' : 'Killed');
    _tick();
  }

  Widget _part(String title, Map<String, dynamic> p) {
    if (p['state'] == 'rows') {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Heading(title),
        TextTable(columns: asList(p['columns']).map((c) => '$c').toList(), rows: [for (final r in asList(p['rows']).map(asList)) [for (final v in r) fullText(v).length > 200 ? fullText(v).substring(0, 200) : fullText(v)]]),
      ]);
    }
    if (p['state'] == 'error') return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [Heading(title), Note('${p['error']}', error: true)]);
    return const SizedBox.shrink();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (!m.isConnected(id)) return offline(context, m, id, _tick);
    final s = _s;
    final o = asMap(s?['overview']);
    final running = asList(s?['running']).map(asMap).toList();
    return ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
      Row(children: [
        Expanded(child: Text('${m.connName(id)} · every 3 s', style: const TextStyle(fontWeight: FontWeight.w600))),
        IntrinsicWidth(child: Check('Table and index sizes', widget.doc.sizes, (v) {
          setState(() => widget.doc.sizes = v);
          _tick();
        })),
        IconButton(onPressed: _tick, icon: const Icon(Icons.refresh)),
      ]),
      if (_error != null) Note(_error!, error: true),
      if (s == null && _error == null) const Padding(padding: EdgeInsets.all(30), child: LoadingView()),
      if (s != null) ...[
        if (o['error'] != null)
          Note('${o['error']}', error: true)
        else
          Wrap(spacing: 8, runSpacing: 8, children: [
            Tile('Version', '${o['version'] ?? '–'}'),
            Tile('Up', o['uptime'] != null ? fmtMs(((o['uptime'] as num) * 1000).round()) : '–'),
            Tile('Connections', o['connections'] != null ? '${fmtCount(o['connections'] as num)}${o['maxConnections'] != null ? ' / ${fmtCount(o['maxConnections'] as num)}' : ''}' : '–'),
            Tile(s['tps'] == true ? 'Transactions / s' : 'Queries / s', _rate != null ? _rate!.toStringAsFixed(1) : '–'),
            Tile('Cache hits', o['cacheHit'] != null ? '${((o['cacheHit'] as num) * 100).toStringAsFixed(1)} %' : '–'),
          ]),
        if (asList(s['chains']).isNotEmpty) ...[const Heading('Blocking'), for (final c in asList(s['chains'])) Note('$c', warn: true)],
        if (s['runningState'] == 'rows') ...[
          Heading('Running statements (${running.length})'),
          for (final r in running)
            Card(
              margin: const EdgeInsets.symmetric(vertical: 4),
              child: Padding(
                padding: const EdgeInsets.all(10),
                child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                  Text('${r['id']} · ${r['user'] ?? ''} · ${r['db'] ?? ''}', style: const TextStyle(fontWeight: FontWeight.w600)),
                  Text('${r['state'] ?? ''}${'${r['wait'] ?? ''}'.isNotEmpty ? ' (${r['wait']})' : ''}${r['ms'] != null ? ' · ${fmtMs(r['ms'] as num)}' : ''}', style: TextStyle(fontSize: 12.5, color: nx.muted)),
                  Text('${r['query'] ?? ''}'.length > 300 ? '${'${r['query']}'.substring(0, 300)}…' : '${r['query'] ?? ''}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12)),
                  if (r['canKill'] == true)
                    Buttons([
                      TextButton(onPressed: () => _kill('${r['id']}', true), child: const Text('Cancel')),
                      TextButton(onPressed: () => _kill('${r['id']}', false), child: Text('Kill', style: TextStyle(color: nx.bad))),
                    ], end: true),
                ]),
              ),
            ),
        ],
        _part('Sessions', asMap(s['sessions'])),
        _part('Locks', asMap(s['locks'])),
        _part('Biggest tables', asMap(s['tables'])),
        _part('Biggest indexes', asMap(s['indexes'])),
        if (asMap(s['sessions'])['state'] == 'na' && s['runningState'] == 'na') const Note('This database has no sessions or running statements to show.'),
      ],
    ]);
  }
}
