// Migrate whole database (the desktop's src/sql/ui/migration.rs, the server's /api/sql/migration calls of
// src/server/api_sql/migration.rs): a database to another connection, across engines, as a wizard on one page:
// 1 source and target (a new database, or an existing one checked for emptiness), 2 what to migrate, 3 Analyze (the
// tables with the type of every column on the target, editable; every index, key, view, routine, trigger and
// sequence with how it converts, each can be left out, its SQL shown), 4 Dry run / Migrate with progress, 5 the
// report (by status, the verification, what needs a hand exported as .sql, Rollback). Also Verify on its own,
// minimal downtime (catch-up per table by key or updated-at column, the lag, catch up once or until the lag is
// small, the cutover with the source made read-only), past runs (open, roll back, delete) and Save as task.
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'dev_shared.dart';
import 'sql_extra.dart';
import 'sql_gen_shared.dart';
import 'sql_model.dart';
import 'sql_tools.dart';

String _s(Object? v) => v == null ? '' : '$v';
int _n(Object? v) => (v as num?)?.toInt() ?? 0;

extension SqlMigrationOpen on SqlModel {
  /// Migrate the database of this connection (and the database / schema of [ctx]).
  void openMigration(String connId, Map<String, dynamic> ctx) {
    final have = findDoc<MigrationDoc>((d) => d.matches(connId, ctx));
    show(have ?? MigrationDoc(this, connId: connId, ctx: ctx));
  }
}

const migObjects = [('data', 'Rows (data)'), ('indexes', 'Indexes'), ('foreignKeys', 'Foreign keys'), ('checks', 'Check constraints'), ('views', 'Views'), ('routines', 'Functions / procedures'), ('triggers', 'Triggers'), ('sequences', 'Sequences')];
const migStatusLabels = {'pending': 'to do', 'created': 'created', 'notes': 'converted with notes', 'not_converted': 'not converted', 'failed': 'failed', 'skipped': 'left out'};

Color migStatusColor(BuildContext context, String status) {
  final nx = Nx.of(context);
  return switch (status) {
    'created' => nx.good,
    'notes' => nx.warn,
    'not_converted' || 'failed' => nx.bad,
    _ => nx.muted,
  };
}

/// What making the source read-only means, by its engine (src/sql/migration/catchup.rs read_only_sql).
String readOnlyMeaning(String family) => switch (family) {
      'postgres' => 'new sessions of the database are read-only (sessions open now are not: restart the application)',
      'mysql' => 'the WHOLE server is read-only for users without SUPER / CONNECTION_ADMIN',
      'mssql' => 'open transactions of the database are rolled back',
      _ => '',
    };

// ---------------------------------------------------------------- the model

class MigCol {
  MigCol(Map<String, dynamic> c)
      : source = _s(c['source']),
        sourceType = _s(c['sourceType']),
        note = _s(c['note']),
        include = c['include'] != false {
    target.text = _s(c['target']).isEmpty ? source : _s(c['target']);
    type.text = _s(c['type']);
  }
  final String source, sourceType, note;
  bool include;
  final target = TextEditingController();
  final type = TextEditingController();
  Map<String, dynamic> toJson() => {'source': source, 'sourceType': sourceType, 'target': target.text.trim().isEmpty ? source : target.text.trim(), 'type': type.text.trim(), 'include': include};
}

class MigTable {
  MigTable(Map<String, dynamic> t)
      : source = _s(t['source']),
        rows = (t['rows'] as num?)?.toInt(),
        exists = t['exists'] == true,
        notes = asList(t['notes']).map((x) => '$x').toList(),
        key = asList(t['key']).map((x) => '$x').toList(),
        timeColumns = asList(t['timeColumns']).map((x) => '$x').toList(),
        cols = [for (final c in asList(t['columns']).map(asMap)) MigCol(c)] {
    target.text = _s(t['target']).isEmpty ? source : _s(t['target']);
  }
  final String source;
  final int? rows;
  final bool exists;
  final List<String> notes, key, timeColumns;
  final List<MigCol> cols;
  bool picked = true;
  bool open = false;
  final target = TextEditingController();
  /// catch-up: "" by key, else an updated-at column
  String catchup = '';

  Map<String, dynamic> toJson() => {'source': source, 'target': target.text.trim().isEmpty ? source : target.text.trim(), 'columns': [for (final c in cols) c.toJson()]};

  void dispose() {
    target.dispose();
    for (final c in cols) {
      c.target.dispose();
      c.type.dispose();
    }
  }
}

class MigrationCtl extends ChangeNotifier {
  MigrationCtl(this.m, {required String connId, String? db, String? schema}) : src = Place(conn: connId, db: db, schema: schema) {
    final others = m.connections.where((c) => c['id'] != connId).toList();
    final other = others.where((c) => m.isConnected('${c['id']}')).firstOrNull ?? others.firstOrNull;
    dst = Place(conn: '${other?['id'] ?? connId}');
    work = WorkController(m);
  }
  final SqlModel m;
  final Place src;
  late final Place dst;
  late final WorkController work;

  bool newDb = false;
  final newName = TextEditingController();
  Map<String, dynamic>? targetState;
  String? targetError;

  final Map<String, bool> objects = {for (final o in migObjects) o.$1: true};
  bool backup = true, replaceExisting = false, verifyAfter = true;
  final batch = TextEditingController(text: '1000');

  Map<String, dynamic>? plan;
  String? planError;
  List<MigTable> tables = [];
  List<Map<String, dynamic>> items = [];
  final Set<String> skip = {};

  bool running = false;
  String? runError;
  String? info;
  Map<String, dynamic>? report;
  Map<String, dynamic>? verifyResult;
  Map<String, dynamic>? lag;
  Map<String, dynamic>? cutoverResult;
  List<Map<String, dynamic>>? runs;
  String? runsError;

  final untilLag = TextEditingController(text: '0');
  final pauseSec = TextEditingController(text: '5');
  bool readOnlySource = false;
  bool _disposed = false;

  @override
  void notifyListeners() {
    if (!_disposed) super.notifyListeners();
  }

  void refresh() => notifyListeners();

  String family(String conn) => _s(m.meta(conn)?['kind'] ?? m.conn(conn)?['kind']);

  /// The target as the job takes it: a new database gets its name (and the engine's default schema).
  Place get target {
    if (!newDb || newName.text.trim().isEmpty) return dst;
    final f = family(dst.conn);
    return Place(conn: dst.conn, db: newName.text.trim(), schema: f == 'postgres' ? 'public' : f == 'mssql' ? 'dbo' : null);
  }

  bool get samePlace {
    final t = target;
    return src.conn == t.conn && (src.db ?? '') == (t.db ?? '') && (src.schema ?? '') == (t.schema ?? '');
  }

  Map<String, dynamic> config({String taskAction = 'migrate'}) => {
        'source': src.toJson(),
        'target': target.toJson(),
        'newDatabase': newDb,
        'tables': [for (final t in tables) if (t.picked) t.toJson()],
        'objects': {...objects},
        'skip': [...skip],
        'batch': int.tryParse(batch.text.trim()) ?? 1000,
        'backup': backup,
        'replaceExisting': replaceExisting,
        'verify': verifyAfter,
        'catchup': [for (final t in tables) if (t.picked) {'table': t.source, 'column': t.catchup}],
        'taskAction': taskAction,
      };

  /// Why nothing can start now (null: it can).
  String? get cannotRun {
    if (src.conn.isEmpty || dst.conn.isEmpty) return 'Pick the source and the target.';
    if (!m.isConnected(src.conn) || !m.isConnected(dst.conn)) return 'Connect the source and the target first.';
    if (newDb && newName.text.trim().isEmpty) return 'Type the name of the new database.';
    if (samePlace) return 'The source and the target are the same database.';
    if (plan != null && !tables.any((t) => t.picked)) return 'Tick at least one table.';
    return null;
  }

  bool _refuse() {
    final why = cannotRun;
    if (why == null) return false;
    runError = why;
    notifyListeners();
    return true;
  }

  String _placeKey = '';

  /// The source or the target changed (the pickers also say so when they are built again: then nothing changed).
  void placeChanged() {
    final t = target;
    final key = '${src.conn}|${src.db}|${src.schema}>${t.conn}|${t.db}|${t.schema}|$newDb';
    if (key == _placeKey) return;
    _placeKey = key;
    targetState = null;
    targetError = null;
    notifyListeners();
  }

  // ----- 1 the target -----

  Future<void> checkTarget() async {
    final t = target;
    _placeKey = '${src.conn}|${src.db}|${src.schema}>${t.conn}|${t.db}|${t.schema}|$newDb';
    targetError = null;
    targetState = null;
    if (src.conn.isEmpty || dst.conn.isEmpty) return;
    notifyListeners();
    try {
      targetState = asMap(await m.api.post('/api/sql/migration/target', {'config': config()}));
    } catch (e) {
      targetError = jobFailed(work, e, 'A migration');
    }
    notifyListeners();
  }

  String? get targetText {
    final t = targetState;
    if (t == null) return null;
    if (t['readOnly'] == true) return 'The target connection is read-only: only a dry run is possible.';
    if (t['exists'] != true) return t['canCreate'] == true ? 'It does not exist yet: the migration creates it.' : 'It does not exist, and this engine cannot create it from here.';
    if (t['empty'] == true) return 'It exists and is empty.';
    final tl = asList(t['tables']);
    return 'It exists and is not empty: ${plural(tl.length, 'table')}${tl.isEmpty ? '' : ' (${tl.take(8).join(', ')}${tl.length > 8 ? ', …' : ''})'}${_n(t['objects']) > 0 ? ', ${plural(_n(t['objects']), 'other object')}' : ''}. Back it up first, or replace the tables of the same name.';
  }

  // ----- 3 analyze -----

  Future<bool> analyze() async {
    if (running) return false;
    final why = cannotRun;
    if (why != null && plan == null) {
      runError = why;
      notifyListeners();
      return false;
    }
    runError = null;
    planError = null;
    running = true;
    notifyListeners();
    try {
      final cfg = config()..['tables'] = <Object>[];
      final p = asMap(await work.run(() => m.api.post('/api/sql/migration/plan', {'config': cfg})));
      plan = p;
      final old = {for (final t in tables) t.source: t};
      for (final t in tables) {
        t.dispose();
      }
      tables = [
        for (final t in asList(p['tables']).map(asMap))
          MigTable(t)
            ..picked = old[t['source']]?.picked ?? true
            ..catchup = old[t['source']]?.catchup ?? '',
      ];
      items = asList(p['items']).map(asMap).toList();
      skip.removeWhere((k) => !items.any((i) => i['skipKey'] == k));
    } catch (e) {
      if (work.w?['state'] != 'cancelled') planError = jobFailed(work, e, 'A migration');
    }
    running = false;
    notifyListeners();
    return plan != null;
  }

  void toggleSkip(Map<String, dynamic> item, bool include) {
    final k = _s(item['skipKey']);
    include ? skip.remove(k) : skip.add(k);
    notifyListeners();
  }

  // ----- 4 run -----

  /// The question before a real migration (null: none needed, a dry run).
  String confirmText() {
    final name = m.connName(dst.conn);
    final t = target;
    final what = newDb ? 'creates the database ${t.db} on $name' : 'writes into $name${t.db != null ? ' · ${t.db}' : ''}${t.schema != null ? ' · ${t.schema}' : ''}';
    final extra = replaceExisting ? ' Tables of the same name there are DROPPED and created again.' : '';
    final prod = m.conn(dst.conn)?['env'] == 'prod' ? ' (PRODUCTION)' : '';
    return 'The migration $what$prod.$extra Everything it creates is recorded for Rollback.';
  }

  /// Runs the migration (or a dry run into a throw-away place) and shows its report.
  Future<bool> migrate({required bool dry}) async {
    if (running || _refuse()) return false;
    runError = null;
    info = null;
    report = null;
    running = true;
    notifyListeners();
    try {
      final r = await work.run(() => m.api.post('/api/sql/migration/run', {'config': config(), 'dryRun': dry}));
      report = asMap(r);
      if (!dry) m.structureChanged(dst.conn);
    } catch (e) {
      if (work.w?['state'] != 'cancelled') {
        runError = jobFailed(work, e, 'A migration');
        // a failed run keeps its report (its id is in the log)
        final id = RegExp(r'/api/sql/migration/runs/([\w-]+)').firstMatch(_s(work.w?['log']))?.group(1);
        if (id != null) {
          try {
            report = asMap(await m.api.get('/api/sql/migration/runs/$id'));
          } catch (_) {}
        }
      }
    }
    running = false;
    notifyListeners();
    return report != null && report!['ok'] != false;
  }

  /// The objects that need a hand (not converted, failed) with their original DDL, as an .sql text.
  Future<String> exportText(String rid) async => utf8.decode(await m.api.bytes('/api/sql/migration/runs/${Uri.encodeComponent(rid)}/export'));

  // ----- verify -----

  Future<bool> verify() async {
    if (running || _refuse()) return false;
    runError = null;
    verifyResult = null;
    running = true;
    notifyListeners();
    try {
      final picked = tables.where((t) => t.picked).toList();
      final r = await work.run(() => m.api.post('/api/sql/migration/verify', {
            'source': src.toJson(),
            'target': target.toJson(),
            'tables': [for (final t in picked) {'source': t.source, 'target': t.target.text.trim().isEmpty ? t.source : t.target.text.trim()}],
            'samples': 5,
          }));
      verifyResult = asMap(r);
    } catch (e) {
      if (work.w?['state'] != 'cancelled') runError = jobFailed(work, e, 'The verification');
    }
    running = false;
    notifyListeners();
    return verifyResult != null;
  }

  // ----- minimal downtime -----

  Future<void> checkLag() async {
    if (_refuse()) return;
    runError = null;
    try {
      lag = asMap(await m.api.post('/api/sql/migration/lag', {'config': config()}));
    } catch (e) {
      runError = jobFailed(work, e, 'The lag');
    }
    notifyListeners();
  }

  /// Catch-up runs: once, or until the lag is at most [untilLag] rows.
  Future<bool> catchUp({required bool once}) async {
    if (running || _refuse()) return false;
    runError = null;
    running = true;
    notifyListeners();
    try {
      final r = await work.run(() => m.api.post('/api/sql/migration/catchup', {
            'config': config(),
            'untilLag': int.tryParse(untilLag.text.trim()) ?? 0,
            'rounds': once ? 1 : 1000,
            'pauseSec': int.tryParse(pauseSec.text.trim()) ?? 5,
          }));
      lag = asMap(r);
      info = 'Caught up: lag ${fmtCount(lag!['total'] as num?)} rows.';
    } catch (e) {
      if (work.w?['state'] != 'cancelled') runError = jobFailed(work, e, 'The catch-up');
    }
    running = false;
    notifyListeners();
    return lag != null;
  }

  /// What the cutover confirmation says about the source.
  String get cutoverText {
    final meaning = readOnlyMeaning(family(src.conn));
    final ro = !readOnlySource
        ? ' Stop the writes of your application to the source first (or tick "Make the source read-only").'
        : meaning.isEmpty
            ? ' The source cannot be made read-only from here: untick it and stop the writes of your application yourself.'
            : ' The source is made read-only first: $meaning.';
    return 'A last catch-up runs until nothing is left, then every table is verified.$ro';
  }

  Future<bool> cutover() async {
    if (running || _refuse()) return false;
    runError = null;
    cutoverResult = null;
    running = true;
    notifyListeners();
    try {
      final r = await work.run(() => m.api.post('/api/sql/migration/cutover', {'config': config(), 'readOnlySource': readOnlySource}));
      cutoverResult = asMap(r);
    } catch (e) {
      if (work.w?['state'] != 'cancelled') runError = jobFailed(work, e, 'The cutover');
    }
    running = false;
    notifyListeners();
    return cutoverResult != null;
  }

  // ----- past runs -----

  Future<void> loadRuns() async {
    try {
      runs = asList(await m.api.get('/api/sql/migration/runs')).map(asMap).toList();
      runsError = null;
    } catch (e) {
      runsError = jobFailed(work, e, 'The past runs');
    }
    notifyListeners();
  }

  Future<void> openRun(String rid) async {
    try {
      report = asMap(await m.api.get('/api/sql/migration/runs/${Uri.encodeComponent(rid)}'));
      runError = null;
    } catch (e) {
      runError = jobFailed(work, e, 'The past runs');
    }
    notifyListeners();
  }

  Future<bool> rollback(String rid, {required bool useBackup}) async {
    if (running) return false;
    runError = null;
    running = true;
    notifyListeners();
    try {
      final r = await work.run(() => m.api.post('/api/sql/migration/runs/${Uri.encodeComponent(rid)}/rollback', {'useBackup': useBackup}));
      report = asMap(r);
      info = 'Rolled back.';
      m.structureChanged(dst.conn);
    } catch (e) {
      if (work.w?['state'] != 'cancelled') runError = jobFailed(work, e, 'The rollback');
    }
    running = false;
    notifyListeners();
    if (runs != null) await loadRuns();
    return runError == null;
  }

  Future<void> deleteRun(String rid) async {
    await m.api.delete('/api/sql/migration/runs/${Uri.encodeComponent(rid)}');
    if (report?['id'] == rid) report = null;
    await loadRuns();
  }

  Future<Map<String, dynamic>> saveTask(String name, {required String action, String schedule = ''}) async => asMap(await m.api.post('/api/sql/tasks', {
        'kind': 'migration',
        'name': name,
        'connId': dst.conn,
        'config': config(taskAction: action),
        'schedule': schedule,
        'scheduled': schedule.isNotEmpty,
      }));

  Future<void> cancel() => work.cancel();

  @override
  void dispose() {
    _disposed = true;
    work.dispose();
    for (final c in [newName, batch, untilLag, pauseSec]) {
      c.dispose();
    }
    for (final t in tables) {
      t.dispose();
    }
    super.dispose();
  }
}

// ---------------------------------------------------------------- the document

class MigrationDoc extends ToolDoc {
  MigrationDoc(SqlModel m, {required super.connId, required Map<String, dynamic> ctx})
      : ctx = {for (final e in ctx.entries) if (e.value != null && '${e.value}'.isNotEmpty && e.key != 'name') e.key: e.value},
        super('migration-db', db: ctx['db']?.toString()) {
    ctl = MigrationCtl(m, connId: connId!, db: this.ctx['db']?.toString(), schema: this.ctx['schema']?.toString());
  }
  final Map<String, dynamic> ctx;
  late final MigrationCtl ctl;
  @override
  String get title => 'Migrate database';
  @override
  IconData get icon => Icons.drive_file_move_outline;
  bool matches(String c, Map<String, dynamic> x) => connId == c && _s(ctx['db']) == _s(x['db']) && _s(ctx['schema']) == _s(x['schema']);
  @override
  Future<bool> close(BuildContext context, SqlModel m) async {
    if (ctl.running && !await confirm(context, 'Migrate database', message: 'The work goes on on the server; this page stops following it. Past runs show its report later.', ok: 'Close')) return false;
    Future<void>.delayed(const Duration(seconds: 2), ctl.dispose);
    return true;
  }

  @override
  Widget build(BuildContext context, SqlModel m) => MigrationView(ctl: ctl);
}

// ---------------------------------------------------------------- the screen

class _Step extends StatelessWidget {
  const _Step(this.n, this.title, this.children, {super.key});
  final String n, title;
  final List<Widget> children;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 6),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 8),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            if (n.isNotEmpty) ...[
              CircleAvatar(radius: 12, backgroundColor: nx.accentSoft, child: Text(n, style: TextStyle(fontSize: 12, fontWeight: FontWeight.w700, color: nx.accent))),
              const Gap.h(8),
            ],
            Expanded(child: Text(title, style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600))),
          ]),
          const Gap(6),
          ...children,
        ]),
      ),
    );
  }
}

class MigrationView extends StatelessWidget {
  const MigrationView({super.key, required this.ctl});
  final MigrationCtl ctl;

  Future<void> _migrate(BuildContext context) async {
    final c = ctl;
    final why = c.cannotRun;
    if (why != null) {
      toast(context, why, error: true);
      return;
    }
    final prod = c.m.conn(c.dst.conn)?['env'] == 'prod';
    if (!await confirm(context, 'Migrate', message: c.confirmText(), ok: 'Migrate', danger: c.replaceExisting || prod)) return;
    final ok = await c.migrate(dry: false);
    if (context.mounted) toast(context, ok ? 'The migration finished' : 'The migration did not finish: see the report', error: !ok);
  }

  Future<void> _export(BuildContext context, String rid) async {
    final c = ctl;
    final text = await run(context, () => c.exportText(rid));
    if (text == null || !context.mounted) return;
    final name = 'migration-${rid.length > 8 ? rid.substring(0, 8) : rid}-to-fix.sql';
    await showTextSheet(context, 'What needs a hand', text, intro: 'The objects not converted or failed, with their original DDL: fix them and run them by hand.', extra: [
      PageAction(Icons.save_alt, 'Save / share', () => saveText(context, name, text, mime: 'application/sql')),
    ]);
  }

  Future<void> _rollback(BuildContext context, Map<String, dynamic> rep) async {
    final c = ctl;
    final j = asMap(rep['journal']);
    final container = asMap(j['container']);
    final what = container.isNotEmpty
        ? 'This drops the ${container['kind']} ${container['name']} the migration created, with everything in it.'
        : 'This drops the ${plural(asList(j['created']).length, 'object')} the migration created on ${rep['targetLabel']}.';
    final withBackup = container.isEmpty && _s(j['backup']).isNotEmpty && asList(j['replaced']).isNotEmpty;
    var useBackup = withBackup;
    final typed = TextEditingController();
    final ok = await formSheet<bool>(
      context,
      title: 'Rollback',
      ok: 'Roll back',
      danger: true,
      fields: (ctx, set) => [
        Text(what),
        if (withBackup)
          Check('Restore the backup taken before instead (the tables ${asList(j['replaced']).join(', ')} were replaced): the whole target database comes back as it was', useBackup, (v) => set(() => useBackup = v)),
        const Gap(8),
        Field('Type rollback to confirm', typed, mono: true, hint: 'rollback'),
      ],
      submit: (ctx) async {
        if (typed.text.trim().toLowerCase() != 'rollback') throw 'Type rollback to confirm.';
        return true;
      },
    );
    if (ok != true || !context.mounted) return;
    final done = await c.rollback(_s(rep['id']), useBackup: useBackup);
    if (context.mounted && done) toast(context, 'Rolled back');
  }

  Future<void> _cutover(BuildContext context) async {
    final c = ctl;
    final why = c.cannotRun;
    if (why != null) {
      toast(context, why, error: true);
      return;
    }
    if (!await confirm(context, 'Cutover', message: c.cutoverText, ok: 'Cut over', danger: c.readOnlySource)) return;
    await c.cutover();
  }

  Future<void> _saveTask(BuildContext context) async {
    final c = ctl;
    final why = c.cannotRun;
    if (why != null) {
      toast(context, why, error: true);
      return;
    }
    final name = TextEditingController(text: 'Migrate ${c.m.connName(c.src.conn)} → ${c.m.connName(c.dst.conn)}');
    final sched = TextEditingController();
    var action = 'migrate';
    final done = await formSheet<Map<String, dynamic>>(
      context,
      title: 'Save as task',
      ok: 'Save task',
      fields: (ctx, set) => [
        Field('Name of the task', name),
        Pick<String>(label: 'When the task runs, it', value: action, items: const [('migrate', 'migrates (the whole database)'), ('catchup', 'catches up (new and changed rows)'), ('verify', 'verifies (counts and checksums)')], onChanged: (v) => set(() => action = v)),
        Field('Schedule (systemd calendar, optional)', sched, hint: 'daily, *-*-* 03:30:00, *:0/15', mono: true),
      ],
      submit: (ctx) async {
        if (name.text.trim().isEmpty) throw 'Type a name.';
        return c.saveTask(name.text.trim(), action: action, schedule: sched.text.trim());
      },
    );
    if (done != null && context.mounted) toast(context, 'Saved the task ${done['name']}');
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: ctl,
      builder: (context, _) {
        final c = ctl;
        final nx = Nx.of(context);
        final busy = c.running;
        return ListView(key: const PageStorageKey('mig-list'), padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
          const Note('Pick the source and the target, Analyze to review the type mapping and how every object converts, try it with a Dry run (into a throw-away database, dropped afterwards), then Migrate. Every object it creates is recorded, so Rollback can undo it.'),
          _Step('1', 'Source and target', [
            PlacePicker(label: 'Source', m: c.m, place: c.src, onChanged: () => Future.microtask(c.placeChanged)),
            PlacePicker(label: 'Target', m: c.m, place: c.dst, onChanged: () => Future.microtask(c.placeChanged)),
            Check('Create a new target database', c.newDb, (v) {
              c.newDb = v;
              c.placeChanged();
            }),
            if (c.newDb) Field('Name of the new database', c.newName, mono: true, onChanged: (_) => c.placeChanged()),
            if (c.samePlace) const Note('The source and the target are the same database.', error: true),
            Buttons([OutlinedButton(key: const ValueKey('mig-target'), onPressed: c.checkTarget, child: const Text('Check the target'))]),
            if (c.targetError != null) Note(c.targetError!, error: true),
            if (c.targetText != null) Note(c.targetText!, key: const ValueKey('mig-target-state'), warn: c.targetState?['empty'] == false || c.targetState?['readOnly'] == true, good: c.targetState?['empty'] == true),
          ]),
          _Step('2', 'What to migrate', [
            const Text('Tables are always part of it.', style: TextStyle(fontSize: 12.5)),
            Wrap(spacing: 4, children: [
              for (final o in migObjects)
                Check(o.$2, c.objects[o.$1] == true, (v) {
                  c.objects[o.$1] = v;
                  c.refresh();
                }),
            ]),
            Check('Back up the target first when it is not empty', c.backup, (v) {
              c.backup = v;
              c.refresh();
            }),
            Check('Replace tables that exist on the target', c.replaceExisting, (v) {
              c.replaceExisting = v;
              c.refresh();
            }),
            Check('Verify the rows afterwards', c.verifyAfter, (v) {
              c.verifyAfter = v;
              c.refresh();
            }),
            SizedBox(width: 140, child: Field('Rows per batch', c.batch, number: true)),
          ]),
          _Step('3', 'Analyze', [
            const Note('Reads both sides (nothing is written): the type every column gets, and how each object converts.'),
            Buttons([FilledButton.icon(key: const ValueKey('mig-analyze'), onPressed: busy ? null : c.analyze, icon: const Icon(Icons.search, size: 18), label: const Text('Analyze'))]),
            if (c.planError != null) Note(c.planError!, error: true),
            if (c.plan != null) _PlanView(ctl: c),
          ]),
          _Step('4', 'Run', [
            if (c.runError != null) Note(c.runError!, error: true),
            if (c.info != null) Note(c.info!, good: true),
            Buttons([
              OutlinedButton(key: const ValueKey('mig-dry'), onPressed: busy ? null : () => c.migrate(dry: true), child: const Text('Dry run')),
              FilledButton.icon(key: const ValueKey('mig-run'), onPressed: busy ? null : () => _migrate(context), icon: const Icon(Icons.play_arrow, size: 18), label: const Text('Migrate…')),
              OutlinedButton(key: const ValueKey('mig-verify'), onPressed: busy ? null : c.verify, child: const Text('Verify')),
              OutlinedButton(onPressed: () => _saveTask(context), child: const Text('Save as task…')),
              OutlinedButton(key: const ValueKey('mig-runs'), onPressed: c.loadRuns, child: const Text('Past runs')),
            ]),
            JobCard(c: c.work),
          ]),
          if (c.report != null) _ReportView(ctl: c, onExport: (rid) => _export(context, rid), onRollback: (rep) => _rollback(context, rep)),
          if (c.verifyResult != null)
            _Step('', 'Verification', [
              Text(c.verifyResult!['equal'] == true ? 'Every table is equal on both sides.' : 'Some tables differ.', key: const ValueKey('mig-verify-result'), style: TextStyle(color: c.verifyResult!['equal'] == true ? nx.good : nx.bad, fontWeight: FontWeight.w600)),
              for (final ch in asList(c.verifyResult!['tables']).map(asMap)) _CheckLine(ch: ch),
            ]),
          _Step('', 'Minimal downtime', [
            const Note('After the migration the application can keep writing to the source: catch-up runs carry over new rows (by key) or changed rows (by an updated-at column, chosen per table after Analyze) until the lag is small. The cutover makes a last run, verifies, and tells you when to switch the application. Deleted rows are not caught up: the verification shows them.'),
            Wrap(spacing: 12, children: [
              SizedBox(width: 150, child: Field('Until the lag is at most (rows)', c.untilLag, number: true)),
              SizedBox(width: 150, child: Field('Pause between runs (s)', c.pauseSec, number: true)),
            ]),
            Buttons([
              OutlinedButton(key: const ValueKey('mig-lag'), onPressed: busy ? null : c.checkLag, child: const Text('Check the lag')),
              OutlinedButton(key: const ValueKey('mig-catchup'), onPressed: busy ? null : () => c.catchUp(once: true), child: const Text('Catch up once')),
              OutlinedButton(key: const ValueKey('mig-keep'), onPressed: busy ? null : () => c.catchUp(once: false), child: const Text('Catch up until the lag is small')),
            ]),
            Check('Make the source read-only at the cutover', c.readOnlySource, (v) {
              c.readOnlySource = v;
              c.refresh();
            }, key: const ValueKey('mig-ro')),
            Buttons([FilledButton(key: const ValueKey('mig-cutover'), onPressed: busy ? null : () => _cutover(context), child: const Text('Cutover…'))]),
            if (c.lag != null) ...[
              Text('Lag: ${fmtCount(c.lag!['total'] as num?)} rows', key: const ValueKey('mig-lag-total'), style: const TextStyle(fontWeight: FontWeight.w600)),
              for (final l in asList(c.lag!['tables']).map(asMap))
                Text('${l['table']}${_s(l['target']).isNotEmpty && l['target'] != l['table'] ? ' → ${l['target']}' : ''}: ${fmtCount(l['lag'] as num?)} behind · by ${l['mode'] == 'key' ? 'key' : l['mode']} · ${fmtCount(l['copied'] as num?)} copied${_s(l['error']).isNotEmpty ? ' · ${l['error']}' : ''}',
                    style: TextStyle(fontSize: 12.5, color: _s(l['error']).isNotEmpty ? nx.bad : nx.text2)),
            ],
            if (c.cutoverResult != null) _CutoverView(r: c.cutoverResult!),
          ]),
          if (c.runs != null || c.runsError != null) _RunsView(ctl: c, onRollback: (rep) => _rollback(context, rep)),
        ]);
      },
    );
  }
}

class _PlanView extends StatelessWidget {
  const _PlanView({required this.ctl});
  final MigrationCtl ctl;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = ctl;
    final p = c.plan!;
    final sum = asMap(p['summary']);
    final byStatus = <String, List<Map<String, dynamic>>>{};
    for (final i in c.items) {
      byStatus.putIfAbsent(_s(i['status']), () => []).add(i);
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Text('${p['fromLabel']} → ${p['toLabel']} · ${plural(c.tables.length, 'table')}', key: const ValueKey('mig-plan'), style: const TextStyle(fontWeight: FontWeight.w600)),
      Text('${_n(sum['pending'])} as they are · ${_n(sum['notes'])} converted with notes · ${_n(sum['notConverted'])} not converted · ${c.skip.length} left out', style: TextStyle(fontSize: 12.5, color: nx.text2)),
      for (final n in asList(p['notes'])) Note('$n'),
      for (final x in asList(p['conflicts'])) Note('$x', warn: true),
      Heading('Tables', trailing: Wrap(children: [
        TextButton(
            onPressed: () {
              for (final t in c.tables) {
                t.picked = true;
              }
              c.refresh();
            },
            child: const Text('All')),
        TextButton(
            onPressed: () {
              for (final t in c.tables) {
                t.picked = false;
              }
              c.refresh();
            },
            child: const Text('None')),
      ])),
      for (final t in c.tables) _MigTableCard(ctl: c, t: t),
      if (c.items.isNotEmpty) ...[
        const Heading('Indexes, keys and other objects'),
        for (final st in ['not_converted', 'failed', 'notes', 'pending', 'created', 'skipped'])
          for (final i in byStatus[st] ?? const <Map<String, dynamic>>[]) _ItemRow(item: i, include: !c.skip.contains(i['skipKey']), onInclude: (v) => c.toggleSkip(i, v)),
      ] else
        const Note('Nothing besides the tables.'),
    ]);
  }
}

class _MigTableCard extends StatelessWidget {
  const _MigTableCard({required this.ctl, required this.t});
  final MigrationCtl ctl;
  final MigTable t;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = ctl;
    return Container(
      key: ValueKey('mig-table-${t.source}'),
      margin: const EdgeInsets.symmetric(vertical: 4),
      padding: const EdgeInsets.fromLTRB(2, 2, 8, 6),
      decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          Checkbox(value: t.picked, onChanged: (v) {
            t.picked = v ?? false;
            c.refresh();
          }),
          Expanded(child: Text(t.source, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13, fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
          if (t.rows != null) Text('${fmtCount(t.rows)} rows', style: TextStyle(fontSize: 12, color: nx.muted)),
        ]),
        if (t.picked)
          Padding(
            padding: const EdgeInsets.only(left: 10),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Field('Name on the target', t.target, mono: true),
              if (t.exists) Text('exists on the target', style: TextStyle(fontSize: 12, color: nx.warn)),
              for (final n in t.notes) Text(n, style: TextStyle(fontSize: 12, color: nx.muted)),
              Pick<String>(label: 'Catch up by', value: t.catchup, items: [('', t.key.isEmpty ? 'key (none: catch-up cannot find new rows)' : 'key (${t.key.join(', ')})'), for (final x in t.timeColumns) (x, 'updated-at: $x')], onChanged: (v) {
                t.catchup = v;
                c.refresh();
              }),
              Align(
                alignment: Alignment.centerLeft,
                child: TextButton.icon(
                  key: ValueKey('mig-cols-${t.source}'),
                  onPressed: () {
                    t.open = !t.open;
                    c.refresh();
                  },
                  icon: Icon(t.open ? Icons.expand_less : Icons.tune, size: 18),
                  label: Text('Columns (${t.cols.length})'),
                ),
              ),
              if (t.open) ...[
                const Note('Copy · column (type in the source) → name and type on the target.'),
                for (final col in t.cols)
                  Padding(
                    key: ValueKey('mig-col-${t.source}.${col.source}'),
                    padding: const EdgeInsets.symmetric(vertical: 4),
                    child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                      Row(children: [
                        Checkbox(value: col.include, onChanged: (v) {
                          col.include = v ?? true;
                          c.refresh();
                        }),
                        Expanded(child: Text('${col.source} (${col.sourceType})', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12), overflow: TextOverflow.ellipsis, maxLines: 2)),
                      ]),
                      Padding(
                        padding: const EdgeInsets.only(left: 12),
                        child: Row(children: [
                          Expanded(child: TextField(controller: col.target, enabled: col.include, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12), decoration: const InputDecoration(isDense: true, labelText: 'Name'))),
                          const Gap.h(8),
                          Expanded(child: TextField(controller: col.type, enabled: col.include, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12), decoration: const InputDecoration(isDense: true, labelText: 'Type on the target'))),
                        ]),
                      ),
                      if (col.note.isNotEmpty) Padding(padding: const EdgeInsets.only(left: 12, top: 2), child: Text(col.note, style: TextStyle(fontSize: 11.5, color: nx.warn))),
                    ]),
                  ),
              ],
            ]),
          ),
      ]),
    );
  }
}

class _ItemRow extends StatelessWidget {
  const _ItemRow({required this.item, this.include, this.onInclude});
  final Map<String, dynamic> item;
  final bool? include;
  final ValueChanged<bool>? onInclude;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final st = _s(item['status']);
    final name = '${item['kind']} ${_s(item['table']).isNotEmpty && item['kind'] != 'table' ? '${item['table']}.' : ''}${item['name']}';
    final sql = asList(item['sql']).map((x) => '$x').toList();
    final notes = asList(item['notes']).map((x) => '$x').toList();
    return Padding(
      key: ValueKey('mig-item-${item['skipKey'] ?? item['name']}'),
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          if (include != null) Checkbox(value: include, onChanged: onInclude == null ? null : (v) => onInclude!(v ?? true)),
          Expanded(child: Text(name, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12), overflow: TextOverflow.ellipsis, maxLines: 2)),
          const Gap.h(4),
          StatusChip(_s(item['statusLabel']).isEmpty ? (migStatusLabels[st] ?? st) : _s(item['statusLabel']), color: migStatusColor(context, st)),
          if (sql.isNotEmpty || _s(item['original']).isNotEmpty)
            IconButton(
              tooltip: 'SQL',
              icon: const Icon(Icons.code, size: 18),
              onPressed: () => showTextSheet(context, name, [
                if (sql.isNotEmpty) sql.map((s) => s.trim().endsWith(';') ? s : '$s;').join('\n\n'),
                if (_s(item['original']).isNotEmpty) '-- the original\n${item['original']}',
              ].join('\n\n')),
            ),
        ]),
        for (final n in notes) Padding(padding: const EdgeInsets.only(left: 12), child: Text(n, style: TextStyle(fontSize: 11.5, color: nx.muted))),
        if (_s(item['error']).isNotEmpty) Padding(padding: const EdgeInsets.only(left: 12), child: Text(_s(item['error']), style: TextStyle(fontSize: 11.5, color: nx.bad))),
      ]),
    );
  }
}

class _CheckLine extends StatelessWidget {
  const _CheckLine({required this.ch});
  final Map<String, dynamic> ch;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final eq = ch['equal'] == true;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          Expanded(child: Text('${ch['table']}${_s(ch['targetTable']).isNotEmpty && ch['targetTable'] != ch['table'] ? ' → ${ch['targetTable']}' : ''}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5), overflow: TextOverflow.ellipsis)),
          StatusChip(eq ? 'equal' : 'different', color: eq ? nx.good : nx.bad),
        ]),
        Text('${fmtCount(ch['sourceRows'] as num?)} rows in the source · ${fmtCount(ch['targetRows'] as num?)} in the target${_n(ch['different']) > 0 ? ' · ${fmtCount(_n(ch['different']))} differ' : ''}${_n(ch['onlySource']) > 0 ? ' · ${fmtCount(_n(ch['onlySource']))} only in the source' : ''}${_n(ch['onlyTarget']) > 0 ? ' · ${fmtCount(_n(ch['onlyTarget']))} only in the target' : ''}',
            style: TextStyle(fontSize: 12, color: nx.text2)),
        for (final s in asList(ch['samples']).take(5)) Text('  $s', style: TextStyle(fontSize: 11.5, fontFamily: 'JetBrainsMono', color: nx.muted)),
        if (_s(ch['error']).isNotEmpty) Text(_s(ch['error']), style: TextStyle(fontSize: 12, color: nx.bad)),
        for (final n in asList(ch['notes'])) Text('$n', style: TextStyle(fontSize: 11.5, color: nx.muted)),
      ]),
    );
  }
}

class _ReportView extends StatelessWidget {
  const _ReportView({required this.ctl, required this.onExport, required this.onRollback});
  final MigrationCtl ctl;
  final void Function(String rid) onExport;
  final void Function(Map<String, dynamic> rep) onRollback;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final r = ctl.report!;
    final items = asList(r['items']).map(asMap).toList();
    final sum = asMap(r['summary']);
    final hand = _n(sum['notConverted']) + _n(sum['failed']);
    final ok = r['ok'] != false;
    final byStatus = <String, List<Map<String, dynamic>>>{};
    for (final i in items) {
      byStatus.putIfAbsent(_s(i['status']), () => []).add(i);
    }
    return _Step('5', r['dry'] == true ? 'Report of the dry run' : 'Report', key: const ValueKey('mig-report'), [
      Text('${r['sourceLabel']} → ${r['targetLabel']}', style: TextStyle(fontSize: 12.5, color: nx.text2)),
      Text(_s(r['summaryLine']).isEmpty ? (ok ? 'Done.' : 'Failed.') : _s(r['summaryLine']), style: TextStyle(fontWeight: FontWeight.w600, color: ok ? nx.good : nx.bad)),
      if (_s(r['error']).isNotEmpty) Note(_s(r['error']), error: true),
      if (_s(r['dryPlace']).isNotEmpty) Note('The dry run went into ${r['dryPlace']} (dropped afterwards).'),
      if (asMap(r['journal'])['rolledBack'] == true) const Note('Rolled back.', warn: true),
      for (final n in asList(r['notes'])) Note('$n'),
      Wrap(spacing: 6, runSpacing: 4, children: [
        for (final e in [('created', 'created'), ('notes', 'notes'), ('notConverted', 'not_converted'), ('failed', 'failed'), ('skipped', 'skipped')])
          if (_n(sum[e.$1]) > 0) StatusChip('${_n(sum[e.$1])} ${migStatusLabels[e.$2]}', color: migStatusColor(context, e.$2)),
      ]),
      for (final t in asList(r['tables']).map(asMap))
        Text('${t['source']} → ${t['target']}: ${fmtCount(t['rows'] as num?)}${t['total'] != null ? ' of ${fmtCount(t['total'] as num?)}' : ''} rows${t['ok'] == false ? ' · failed' : ''}', style: TextStyle(fontSize: 12.5, color: t['ok'] == false ? nx.bad : nx.text2)),
      if (items.isNotEmpty) ...[
        const Gap(4),
        for (final st in ['failed', 'not_converted', 'notes', 'created', 'skipped', 'pending'])
          for (final i in byStatus[st] ?? const <Map<String, dynamic>>[]) _ItemRow(item: i),
      ],
      if (asList(r['verify']).isNotEmpty) ...[
        const Heading('Verification'),
        for (final ch in asList(r['verify']).map(asMap)) _CheckLine(ch: ch),
      ],
      Buttons([
        if (hand > 0 && _s(r['id']).isNotEmpty) FilledButton.tonalIcon(key: const ValueKey('mig-export'), onPressed: () => onExport(_s(r['id'])), icon: const Icon(Icons.file_download_outlined, size: 18), label: Text('Export what needs a hand ($hand)')),
        if (r['canRollback'] == true) OutlinedButton(key: const ValueKey('mig-rollback'), onPressed: ctl.running ? null : () => onRollback(r), child: Text('Rollback…', style: TextStyle(color: nx.bad))),
      ]),
    ]);
  }
}

class _CutoverView extends StatelessWidget {
  const _CutoverView({required this.r});
  final Map<String, dynamic> r;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final ready = r['ready'] == true;
    return Container(
      key: const ValueKey('mig-cutover-result'),
      margin: const EdgeInsets.only(top: 8),
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(8), border: Border.all(color: ready ? nx.good : nx.warn)),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text(ready ? 'Ready: switch your application to the target now.' : 'Not ready yet.', style: TextStyle(fontWeight: FontWeight.w600, color: ready ? nx.good : nx.warn)),
        if (_s(r['message']).isNotEmpty) Text(_s(r['message'])),
        if (_s(r['readOnly']).isNotEmpty) Note('Made read-only: ${r['readOnly']}', warn: true),
        if (_s(r['undo']).isNotEmpty) ScriptBlock(key: const ValueKey('mig-undo'), title: 'Undo the read-only switch', text: '${r['undo']};', open: true),
        for (final ch in asList(r['verify']).map(asMap)) _CheckLine(ch: ch),
      ]),
    );
  }
}

class _RunsView extends StatelessWidget {
  const _RunsView({required this.ctl, required this.onRollback});
  final MigrationCtl ctl;
  final void Function(Map<String, dynamic> rep) onRollback;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = ctl;
    final list = c.runs ?? const <Map<String, dynamic>>[];
    return _Step('', 'Past runs', key: const ValueKey('mig-runs-list'), [
      const Note('Open a report to see its objects, export what needs a hand or roll it back.'),
      if (c.runsError != null) Note(c.runsError!, error: true),
      if (c.runs != null && list.isEmpty) const Note('No migration yet.'),
      for (final r in list)
        Container(
          key: ValueKey('mig-run-${r['id']}'),
          margin: const EdgeInsets.symmetric(vertical: 4),
          padding: const EdgeInsets.fromLTRB(10, 8, 10, 4),
          decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              Expanded(child: Text('${r['sourceLabel']} → ${r['targetLabel']}', style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis, maxLines: 2)),
              const Gap.h(6),
              StatusChip(r['rolledBack'] == true ? 'rolled back' : r['dry'] == true ? 'dry run' : r['ok'] == true ? 'ok' : 'failed', color: r['rolledBack'] == true ? nx.muted : r['ok'] == true ? nx.good : nx.bad),
            ]),
            Text('${when(r['started'] as num?)} · ${_s(r['summaryLine'])}', style: TextStyle(fontSize: 12, color: nx.text2), maxLines: 3, overflow: TextOverflow.ellipsis),
            Buttons([
              TextButton(onPressed: () => c.openRun(_s(r['id'])), child: const Text('Open')),
              if (r['canRollback'] == true)
                TextButton(
                  key: ValueKey('mig-run-rollback-${r['id']}'),
                  onPressed: c.running
                      ? null
                      : () async {
                          await c.openRun(_s(r['id']));
                          if (c.report != null) onRollback(c.report!);
                        },
                  child: Text('Rollback…', style: TextStyle(color: nx.bad)),
                ),
              TextButton(
                onPressed: () async {
                  if (!await confirm(context, 'Delete the report', message: 'Delete this report and its backup file? The migrated data stays.', ok: 'Delete', danger: true)) return;
                  if (context.mounted) await run(context, () => c.deleteRun(_s(r['id'])), done: 'Deleted');
                },
                child: const Text('Delete'),
              ),
            ], end: true),
          ]),
        ),
    ]);
  }
}
