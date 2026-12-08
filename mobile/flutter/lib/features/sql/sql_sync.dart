// Sync (the desktop's src/sql/ui/sync.rs, the server's /api/sql/sync calls of src/server/api_sql/sync.rs): one way
// (the structure and / or the rows of the source made the target's), two-way (rows changed on either side go to the
// other; conflicts follow a rule: the source wins, the newest wins, or ask per row) or continuous (new / changed rows
// every few minutes, in the background on the server). Tables are ticked and mapped (a name on the target, a WHERE
// per side, columns ticked / renamed, the updated-at column, how new rows are found). Preview is a dry run whose plan
// shows the counts per table, the conflicts to pick (one by one or all at once) and the scripts (refreshed with the
// picks); Apply runs exactly that preview, after the typed name of the database that loses data when it is
// destructive. Save as task; the continuous syncs saved as tasks are listed with Start / Stop, log and last report.
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/api.dart';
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

extension SqlSyncOpen on SqlModel {
  /// Sync from this connection (and the database / schema of [ctx]; a table in it: only that one ticked).
  void openSync(String connId, Map<String, dynamic> ctx) {
    final have = findDoc<SyncDoc>((d) => d.matches(connId, ctx));
    show(have ?? SyncDoc(this, connId: connId, ctx: ctx));
  }
}

const syncModes = [('oneway', 'One way'), ('twoway', 'Two-way'), ('continuous', 'Continuous')];
const syncConflicts = [('source', 'The source wins'), ('newest', 'The newest wins (updated-at column)'), ('ask', 'Ask me per row')];

// ---------------------------------------------------------------- the model

class SyncCol {
  SyncCol(Map<String, dynamic> c)
      : name = _s(c['name']),
        type = _s(c['type']),
        key = c['pk'] == true {
    rename.text = name;
  }
  final String name, type;
  final bool key;
  bool include = true;
  final rename = TextEditingController();
}

class SyncTable {
  SyncTable(this.source, {required this.picked}) {
    target.text = source;
  }
  final String source;
  bool picked;
  final target = TextEditingController();
  final where = TextEditingController();
  final targetWhere = TextEditingController();
  String updatedAt = '';
  String detect = 'key';
  List<SyncCol>? cols;
  String? colsError;
  bool open = false;

  /// The table's rule (TableRule of src/sql/sync.rs).
  Map<String, dynamic> rule() {
    final t = target.text.trim();
    final c = cols ?? const <SyncCol>[];
    return {
      'source': source,
      'target': t.isEmpty || t == source ? '' : t,
      'columns': <String>[],
      'ignore': [for (final x in c) if (!x.include && !x.key) x.name],
      'rename': {for (final x in c) if (x.include && x.rename.text.trim().isNotEmpty && x.rename.text.trim() != x.name) x.name: x.rename.text.trim()},
      'where': where.text.trim(),
      'targetWhere': targetWhere.text.trim(),
      'updatedAt': updatedAt,
      'detect': detect,
    };
  }

  void dispose() {
    target.dispose();
    where.dispose();
    targetWhere.dispose();
    for (final c in cols ?? const <SyncCol>[]) {
      c.rename.dispose();
    }
  }
}

class SyncCtl extends ChangeNotifier {
  SyncCtl(this.m, {required String connId, String? db, String? schema, this.focus}) : src = Place(conn: connId, db: db, schema: schema) {
    final others = m.connections.where((c) => c['id'] != connId).toList();
    final other = others.where((c) => m.isConnected('${c['id']}')).firstOrNull ?? others.firstOrNull;
    dst = Place(conn: '${other?['id'] ?? connId}');
    work = WorkController(m);
  }
  final SqlModel m;
  Place src;
  late Place dst;
  final String? focus;
  late final WorkController work;

  String mode = 'oneway';
  bool schema = false, objects = false, drops = false, data = true, insert = true, update = true, delete = false, backup = true;
  String conflict = 'source';
  final interval = TextEditingController(text: '5');
  final batch = TextEditingController(text: '50000');

  List<SyncTable> tables = [];
  bool loadingTables = false;
  String? tablesError;
  String? _tablesKey;

  /// the last preview (its plan), the config it was made of, its picks and scripts
  Map<String, dynamic>? plan;
  String _planSig = '';
  bool expired = false;
  final Map<String, String> picks = {};
  String script = '', sourceScript = '';
  String? scriptError;
  final _scriptSoon = Debounce(const Duration(milliseconds: 400));

  bool running = false;
  String? runError;
  String? info;
  Map<String, dynamic>? result;

  List<Map<String, dynamic>>? continuous;
  String? continuousError;
  bool _disposed = false;

  @override
  void notifyListeners() {
    if (!_disposed) super.notifyListeners();
  }

  void refresh() => notifyListeners();

  String get srcKey => '${src.conn}|${src.db ?? ''}|${src.schema ?? ''}';
  bool get samePlace => src.conn == dst.conn && (src.db ?? '') == (dst.db ?? '') && (src.schema ?? '') == (dst.schema ?? '');
  List<SyncTable> get picked => tables.where((t) => t.picked).toList();

  /// The name typed to confirm a destructive sync (src/sql/sync.rs confirm_word): the database, else the schema,
  /// else the connection's name, of the side that loses data.
  String wordOf(Place p) => p.db ?? p.schema ?? m.connName(p.conn);

  // ----- tables -----

  void sourceChanged() {
    if (srcKey == _tablesKey && (tables.isNotEmpty || loadingTables)) return;
    loadTables();
  }

  Future<void> loadTables() async {
    final key = srcKey;
    _tablesKey = key;
    tablesError = null;
    if (!m.isConnected(src.conn)) {
      _setTables([]);
      notifyListeners();
      return;
    }
    loadingTables = true;
    notifyListeners();
    try {
      final names = await placeTables(m, src);
      if (key != srcKey) return;
      final old = {for (final t in tables) t.source: t};
      final list = <SyncTable>[];
      for (final n in names) {
        list.add(old.remove(n) ?? (SyncTable(n, picked: focus == null || focus == n)..open = focus == n));
      }
      for (final t in old.values) {
        t.dispose();
      }
      tables = list;
      for (final t in tables.where((t) => t.open && t.cols == null)) {
        loadColumns(t);
      }
    } catch (e) {
      if (key != srcKey) return;
      tablesError = jobFailed(work, e, 'Sync');
      _setTables([]);
    }
    loadingTables = false;
    notifyListeners();
  }

  void _setTables(List<SyncTable> list) {
    for (final t in tables) {
      t.dispose();
    }
    tables = list;
  }

  Future<void> loadColumns(SyncTable t) async {
    try {
      final info = asMap(await m.api.get('${m.base(src.conn)}/table', query: m.q({'db': src.db, 'schema': src.schema, 'name': t.source})));
      t.cols = [for (final c in asList(info['columns']).map(asMap)) SyncCol(c)];
      t.colsError = null;
    } catch (e) {
      t.colsError = jobFailed(work, e, 'Sync');
    }
    notifyListeners();
  }

  void toggleColumns(SyncTable t) {
    t.open = !t.open;
    if (t.open && t.cols == null) loadColumns(t);
    notifyListeners();
  }

  void tickAll(bool on) {
    for (final t in tables) {
      t.picked = on;
    }
    notifyListeners();
  }

  void swap() {
    final a = src;
    src = dst;
    dst = a;
    _tablesKey = null;
    plan = null;
    loadTables();
  }

  // ----- the configuration -----

  Map<String, dynamic> config() => {
        'mode': mode,
        'source': src.toJson(),
        'target': dst.toJson(),
        'tables': [for (final t in picked) t.rule()],
        'schema': schema,
        'objects': objects,
        'drops': drops,
        'data': data,
        'insert': insert,
        'update': update,
        'delete': delete,
        'conflict': conflict,
        'backup': backup,
        'intervalMin': int.tryParse(interval.text.trim()) ?? 5,
        'batch': int.tryParse(batch.text.trim()) ?? 50000,
      };

  /// Why it cannot preview now (null: it can).
  String? get cannotRun {
    if (src.conn.isEmpty || dst.conn.isEmpty) return 'Choose the source and the target.';
    if (!m.isConnected(src.conn) || !m.isConnected(dst.conn)) return 'Connect the source and the target first.';
    if (picked.isEmpty) return 'Tick at least one table.';
    if (mode == 'oneway' && !schema && !data) return 'Tick the structure, the rows or both.';
    if (samePlace && picked.any((t) => (t.target.text.trim().isEmpty ? t.source : t.target.text.trim()) == t.source)) {
      return 'The source and the target are the same database: choose another target (or rename every table on the target).';
    }
    final seen = <String>{};
    for (final t in picked) {
      final n = t.target.text.trim().isEmpty ? t.source : t.target.text.trim();
      if (!seen.add(n)) return 'Two tables go to the same target table $n.';
      if (t.where.text.contains(';') || t.targetWhere.text.contains(';')) return "The filter of ${t.source} has a ';': write one condition, without WHERE.";
    }
    return null;
  }

  bool get stale => plan == null || expired || _planSig != jsonEncode(config());

  // ----- preview -----

  Future<bool> preview() async {
    if (running) return false;
    final why = cannotRun;
    if (why != null) {
      runError = why;
      notifyListeners();
      return false;
    }
    runError = null;
    info = null;
    result = null;
    running = true;
    notifyListeners();
    final cfg = config();
    try {
      final r = await work.run(() => m.api.post('/api/sql/sync/preview', {'config': cfg}));
      plan = asMap(r);
      _planSig = jsonEncode(cfg);
      expired = false;
      picks
        ..clear()
        ..addAll({for (final t in asList(plan!['tables']).map(asMap)) for (final c in asList(t['conflicts']).map(asMap)) _s(c['id']): _s(c['pick']).isEmpty ? 'skip' : _s(c['pick'])});
      script = _s(plan!['script']);
      sourceScript = _s(plan!['sourceScript']);
      scriptError = null;
    } catch (e) {
      if (work.w?['state'] != 'cancelled') runError = jobFailed(work, e, 'Sync');
    }
    running = false;
    notifyListeners();
    return plan != null && !stale;
  }

  List<Map<String, dynamic>> get conflicts => [for (final t in asList(plan?['tables']).map(asMap)) for (final c in asList(t['conflicts']).map(asMap)) {...c, 'table': t['source'], 'tableColumns': t['columns']}];

  List<Map<String, dynamic>> get resolutions => [for (final e in picks.entries) {'id': e.key, 'pick': e.value}];

  void pick(String id, String p) {
    picks[id] = p;
    notifyListeners();
    _scriptSoon(refreshScript);
  }

  void pickAll(String p) {
    for (final k in picks.keys.toList()) {
      picks[k] = p;
    }
    notifyListeners();
    _scriptSoon(refreshScript);
  }

  /// The scripts with the picks.
  Future<void> refreshScript() async {
    _scriptSoon.cancel();
    final p = plan;
    if (p == null) return;
    try {
      final r = asMap(await m.api.post('/api/sql/sync/script', {'planId': p['planId'], 'resolutions': resolutions}));
      script = _s(r['script']);
      sourceScript = _s(r['sourceScript']);
      scriptError = null;
    } on ApiError catch (e) {
      if (e.status == 410) {
        expired = true;
        scriptError = 'That preview is no longer known: preview again.';
      } else {
        scriptError = jobFailed(work, e, 'Sync');
      }
    }
    notifyListeners();
  }

  /// The plan's lines for the confirmation.
  String get summaryText {
    final c = asMap(plan?['counts']);
    final lines = [
      'Target ${m.connName(dst.conn)}${dst.db != null ? ' · ${dst.db}' : ''}: ${_n(c['insert'])} inserted, ${_n(c['update'])} updated, ${_n(c['delete'])} deleted.',
      if (mode == 'twoway') 'Source ${m.connName(src.conn)}${src.db != null ? ' · ${src.db}' : ''}: ${_n(c['sourceInsert'])} inserted, ${_n(c['sourceUpdate'])} updated, ${_n(c['sourceDelete'])} deleted.',
      if (_n(c['conflicts']) > 0) '${plural(_n(c['conflicts']), 'conflict')}: ${picks.values.where((p) => p != 'skip').length} decided, ${picks.values.where((p) => p == 'skip').length} skipped.',
      if (asList(plan?['schema']).isNotEmpty) '${plural(asList(plan?['schema']).where((s) => !'$s'.startsWith('--')).length, 'structure statement')} first.',
      backup ? 'The tables that change are backed up first (on the server).' : 'No backup first (turned off).',
    ];
    return lines.join('\n');
  }

  String get allScripts => '$script${sourceScript.trim().isEmpty ? '' : '\n-- on the source\n$sourceScript'}';

  /// Applies the preview (previewing first when it is missing or of another configuration). [askWord] gets the
  /// question and the word to type (destructive); [confirm] the summary otherwise.
  Future<bool> apply({required Future<String?> Function(String message, String word) askWord, required Future<bool> Function(String summary) confirm, String label = ''}) async {
    if (running) return false;
    if (stale && !await preview()) return false;
    final p = plan!;
    runError = null;
    info = null;
    final empty = p['empty'] == true && conflicts.isEmpty;
    if (empty) {
      info = 'Nothing to change: the two sides are in sync.';
      notifyListeners();
      return false;
    }
    final impact = asMap(p['impact']);
    String? word;
    if (impact['destructive'] == true) {
      final drops = asList(impact['drops']);
      final what = drops.isEmpty ? 'This deletes ${_n(impact['deletes']) + _n(impact['sourceDeletes'])} rows.' : 'This drops: ${drops.join('; ')}.';
      word = await askWord('$summaryText\n\n$what', _s(impact['confirmWord']).isEmpty ? wordOf(dst) : _s(impact['confirmWord']));
      if (word == null) return false;
    } else if (!await confirm(summaryText)) {
      return false;
    }
    running = true;
    notifyListeners();
    try {
      final body = {'planId': p['planId'], 'resolutions': resolutions, 'label': label, 'confirm': ?word};
      dynamic r;
      try {
        r = await m.api.post('/api/sql/sync/apply', body);
      } on ApiError catch (e) {
        if (e.status == 409 && _s(asMap(e.data)['confirmWord']).isNotEmpty) {
          final w = await askWord(e.message, _s(asMap(e.data)['confirmWord']));
          if (w == null) {
            running = false;
            notifyListeners();
            return false;
          }
          r = await m.api.post('/api/sql/sync/apply', {...body, 'confirm': w});
        } else {
          rethrow;
        }
      }
      final id = asMap(r)['id'];
      // the preview is spent: the next Apply previews again
      expired = true;
      result = asMap(await work.run(() async => {'id': id}));
      m.structureChanged(dst.conn);
    } on ApiError catch (e) {
      if (e.status == 410) {
        expired = true;
        runError = 'That preview is no longer known or was applied already: preview again.';
      } else {
        runError = jobFailed(work, e, 'Sync');
      }
    } catch (e) {
      if (work.w?['state'] != 'cancelled') runError = jobFailed(work, e, 'Sync');
    }
    running = false;
    notifyListeners();
    return result != null;
  }

  Future<void> cancel() => work.cancel();

  // ----- tasks, continuous -----

  /// Saves the configuration as a task of kind "sync"; destructive runs only with the typed word.
  Future<Map<String, dynamic>> saveTask(String name, {bool dryRun = false, bool allowDestructive = false, String confirmWord = '', String schedule = ''}) async {
    final r = await m.api.post('/api/sql/tasks', {
      'kind': 'sync',
      'name': name,
      'connId': dst.conn,
      'config': {...config(), 'dryRun': dryRun, 'allowDestructive': allowDestructive},
      if (allowDestructive) 'confirm': confirmWord,
      'schedule': schedule,
      'scheduled': schedule.isNotEmpty,
    });
    return asMap(r);
  }

  Future<void> loadContinuous() async {
    try {
      continuous = asList(await m.api.get('/api/sql/sync/continuous')).map(asMap).toList();
      continuousError = null;
    } catch (e) {
      continuousError = jobFailed(work, e, 'Sync');
    }
    notifyListeners();
  }

  /// Saves this continuous sync as a task and starts its background job on the server.
  Future<void> runInBackground(String name) async {
    final t = await saveTask(name);
    await startContinuous(_s(t['id']));
  }

  Future<void> startContinuous(String tid) async {
    await m.api.post('/api/sql/sync/continuous/${Uri.encodeComponent(tid)}/start');
    await loadContinuous();
  }

  Future<void> stopContinuous(String tid) async {
    await m.api.post('/api/sql/sync/continuous/${Uri.encodeComponent(tid)}/stop');
    await loadContinuous();
  }

  Future<String> continuousLog(String tid) async => _s(asMap(await m.api.get('/api/sql/sync/continuous/${Uri.encodeComponent(tid)}/log'))['log']);

  Future<Map<String, dynamic>> taskReport(String tid) async => asMap(await m.api.get('/api/sql/sync/tasks/${Uri.encodeComponent(tid)}/report'));

  @override
  void dispose() {
    _disposed = true;
    _scriptSoon.cancel();
    work.dispose();
    interval.dispose();
    batch.dispose();
    for (final t in tables) {
      t.dispose();
    }
    super.dispose();
  }
}

// ---------------------------------------------------------------- the document

class SyncDoc extends ToolDoc {
  SyncDoc(SqlModel m, {required super.connId, required Map<String, dynamic> ctx})
      : ctx = {for (final e in ctx.entries) if (e.value != null && '${e.value}'.isNotEmpty) e.key: e.value},
        super('sync', db: ctx['db']?.toString()) {
    ctl = SyncCtl(m, connId: connId!, db: this.ctx['db']?.toString(), schema: this.ctx['schema']?.toString(), focus: this.ctx['name']?.toString())..loadContinuous();
  }
  final Map<String, dynamic> ctx;
  late final SyncCtl ctl;
  @override
  String get title => ctx['name'] != null ? 'Sync ${ctx['name']}' : 'Sync';
  @override
  IconData get icon => Icons.sync_alt;
  bool matches(String c, Map<String, dynamic> x) => connId == c && _s(ctx['db']) == _s(x['db']) && _s(ctx['schema']) == _s(x['schema']) && _s(ctx['name']) == _s(x['name']);
  @override
  Future<bool> close(BuildContext context, SqlModel m) async {
    if (ctl.running && !await confirm(context, 'Sync', message: 'The work goes on on the server; this page stops following it.', ok: 'Close')) return false;
    Future<void>.delayed(const Duration(seconds: 2), ctl.dispose);
    return true;
  }

  @override
  Widget build(BuildContext context, SqlModel m) => SyncView(ctl: ctl);
}

// ---------------------------------------------------------------- the screen

class SyncView extends StatelessWidget {
  const SyncView({super.key, required this.ctl});
  final SyncCtl ctl;

  static const _help = {
    'oneway': 'One way: the target becomes like the source - its structure, its rows, or both. Preview first; Apply backs up the tables that change.',
    'twoway': 'Two-way: the rows of the chosen tables are merged by key; the tables must exist on both sides. Preview lists what goes where and the conflicts.',
    'continuous': 'Continuous: every few minutes the new rows (a growing key) or the changed rows (an updated-at column) of the source are copied to the target. Deletes are not copied. Run it in the background or save it as a task.',
  };

  Future<void> _apply(BuildContext context) async {
    final c = ctl;
    final ok = await c.apply(
      askWord: (msg, word) => typeToConfirm(context, title: 'Apply the sync', message: msg, word: word, script: c.allScripts),
      confirm: (summary) async {
        final prod = c.m.conn(c.dst.conn)?['env'] == 'prod' || (c.mode == 'twoway' && c.m.conn(c.src.conn)?['env'] == 'prod');
        if (prod) return await typeToConfirm(context, title: 'Apply the sync', message: '$summary\n\nA PRODUCTION connection changes.', word: c.wordOf(c.dst), script: c.allScripts) != null;
        return showStatements(context, title: c.mode == 'continuous' ? 'Run once' : 'Apply the sync', intro: summary, statements: [c.allScripts], ok: c.mode == 'continuous' ? 'Run' : 'Apply', note: 'Rows go in one transaction per side: a failing statement rolls that side back.');
      },
    );
    if (context.mounted && ok) toast(context, 'The sync finished');
  }

  Future<void> _saveTask(BuildContext context) async {
    final c = ctl;
    final why = c.cannotRun;
    if (why != null) {
      toast(context, why, error: true);
      return;
    }
    final word = c.wordOf(c.mode == 'twoway' ? c.src : c.dst);
    final name = TextEditingController(text: 'Sync ${c.m.connName(c.src.conn)} → ${c.m.connName(c.dst.conn)}');
    final sched = TextEditingController();
    final typed = TextEditingController();
    var dry = false, destr = false;
    final done = await formSheet<Map<String, dynamic>>(
      context,
      title: 'Save as task',
      ok: 'Save task',
      fields: (ctx, set) => [
        Field('Name of the task', name),
        Field('Schedule (systemd calendar, optional)', sched, hint: 'daily, Mon *-*-* 02:00, *-*-* 03:30:00', mono: true),
        Check('Dry run only: report what would change, change nothing', dry, (v) => set(() => dry = v)),
        Check('Let it drop and delete much when it runs on its own', destr, (v) => set(() => destr = v), key: const ValueKey('sync-task-destructive')),
        if (destr) Field('To allow it, type $word', typed, mono: true, hint: word),
        const Note('Without that, a run that would drop something or delete many rows stops and says so. The Tasks tab runs or schedules it.'),
      ],
      submit: (ctx) async {
        if (name.text.trim().isEmpty) throw 'Type a name.';
        if (destr && typed.text.trim() != word) throw 'Type $word to let it drop and delete on its own.';
        return c.saveTask(name.text.trim(), dryRun: dry, allowDestructive: destr, confirmWord: typed.text.trim(), schedule: sched.text.trim());
      },
    );
    if (done != null && context.mounted) toast(context, 'Saved the task ${done['name']}');
    c.loadContinuous();
  }

  Future<void> _background(BuildContext context) async {
    final c = ctl;
    final why = c.cannotRun;
    if (why != null) {
      toast(context, why, error: true);
      return;
    }
    final name = await prompt(context, 'Run in the background', initial: 'Continuous ${c.m.connName(c.src.conn)} → ${c.m.connName(c.dst.conn)}', hint: 'Name of the continuous sync (it is saved as a task)', ok: 'Start');
    if (name == null || name.trim().isEmpty || !context.mounted) return;
    await run(context, () => c.runInBackground(name.trim()), done: 'The continuous sync runs in the background on the server');
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: ctl,
      builder: (context, _) {
        final c = ctl;
        return ListView(key: const PageStorageKey('sync-list'), padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
          Segments<String>(value: c.mode, items: syncModes, onChanged: (v) {
            c.mode = v;
            c.refresh();
          }),
          Note(_help[c.mode]!),
          PlacePicker(key: ValueKey('sync-src-${c.src.conn}'), label: 'Source', m: c.m, place: c.src, onChanged: () => Future.microtask(c.sourceChanged)),
          PlacePicker(key: ValueKey('sync-dst-${c.dst.conn}'), label: 'Target', m: c.m, place: c.dst, onChanged: () => Future.microtask(c.refresh)),
          Buttons([OutlinedButton.icon(onPressed: c.running ? null : c.swap, icon: const Icon(Icons.swap_vert, size: 18), label: const Text('Swap sides'))]),
          _options(context),
          Heading('Tables and mapping', trailing: Wrap(spacing: 0, children: [
            TextButton(onPressed: () => c.tickAll(true), child: const Text('All')),
            TextButton(onPressed: () => c.tickAll(false), child: const Text('None')),
            IconButton(tooltip: 'List the tables again', onPressed: c.loadTables, icon: const Icon(Icons.refresh, size: 20)),
          ])),
          const Note('Rename a table on the target in its box; the filter is a WHERE of the source. Columns chooses and renames columns and the updated-at column.'),
          if (!c.m.isConnected(c.src.conn)) const Note('Connect the source to list its tables.'),
          if (c.loadingTables) const Padding(padding: EdgeInsets.all(20), child: Center(child: CircularProgressIndicator())),
          if (c.tablesError != null) Note(c.tablesError!, error: true),
          if (c.m.isConnected(c.src.conn) && !c.loadingTables && c.tables.isEmpty && c.tablesError == null) const Note('No tables here.'),
          for (final t in c.tables) _SyncTableCard(ctl: c, t: t),
          const Gap(8),
          if (c.runError != null) Note(c.runError!, error: true),
          if (c.info != null) Note(c.info!, good: true),
          Buttons([
            OutlinedButton.icon(key: const ValueKey('sync-preview'), onPressed: c.running ? null : c.preview, icon: const Icon(Icons.visibility_outlined, size: 18), label: const Text('Preview')),
            FilledButton.icon(key: const ValueKey('sync-apply'), onPressed: c.running ? null : () => _apply(context), icon: const Icon(Icons.play_arrow, size: 18), label: Text(c.mode == 'continuous' ? 'Run once…' : 'Apply…')),
            OutlinedButton(onPressed: c.running ? null : () => _saveTask(context), child: const Text('Save as task…')),
          ]),
          JobCard(c: c.work),
          if (c.result != null) _SyncResult(r: c.result!),
          if (c.plan != null) _SyncPlan(ctl: c),
          if (c.mode == 'continuous' || (c.continuous?.isNotEmpty ?? false)) _Continuous(ctl: c, onStart: () => _background(context)),
        ]);
      },
    );
  }

  Widget _options(BuildContext context) {
    final c = ctl;
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 6),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(4, 8, 12, 8),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          if (c.mode == 'oneway')
            Wrap(spacing: 12, children: [
              Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
                Check('Structure (tables)', c.schema, (v) {
                  c.schema = v;
                  c.refresh();
                }, key: const ValueKey('sync-schema')),
                Check('Views, routines, triggers too', c.objects, c.schema
                    ? (v) {
                        c.objects = v;
                        c.refresh();
                      }
                    : null),
                Check('Drop what only the target has', c.drops, c.schema
                    ? (v) {
                        c.drops = v;
                        c.refresh();
                      }
                    : null, key: const ValueKey('sync-drops')),
              ]),
              Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
                Check('Rows', c.data, (v) {
                  c.data = v;
                  c.refresh();
                }),
                Check('Insert missing rows', c.insert, c.data
                    ? (v) {
                        c.insert = v;
                        c.refresh();
                      }
                    : null),
                Check('Update different rows', c.update, c.data
                    ? (v) {
                        c.update = v;
                        c.refresh();
                      }
                    : null),
                Check('Delete rows only the target has', c.delete, c.data
                    ? (v) {
                        c.delete = v;
                        c.refresh();
                      }
                    : null, key: const ValueKey('sync-delete')),
              ]),
            ]),
          if (c.mode == 'twoway')
            Padding(
              padding: const EdgeInsets.only(left: 8),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Pick<String>(label: 'When a row changed on both sides', value: c.conflict, items: syncConflicts, onChanged: (v) {
                  c.conflict = v;
                  c.refresh();
                }),
                const Note('Rows changed on one side go to the other. A delete goes over only when the other side did not change the row; the first sync never deletes. The state of the last sync is kept on the server.'),
                if (c.conflict == 'newest') const Note('Pick the updated-at column of each table under Columns.', warn: true),
              ]),
            ),
          if (c.mode == 'continuous')
            Padding(
              padding: const EdgeInsets.only(left: 8, top: 4),
              child: Wrap(spacing: 12, children: [
                SizedBox(width: 140, child: Field('Every (minutes)', c.interval, number: true, onChanged: (_) => c.refresh())),
                SizedBox(width: 150, child: Field('Rows per batch', c.batch, number: true, onChanged: (_) => c.refresh())),
              ]),
            ),
          Check('Back up the tables that change first', c.backup, (v) {
            c.backup = v;
            c.refresh();
          }),
        ]),
      ),
    );
  }
}

class _SyncTableCard extends StatelessWidget {
  const _SyncTableCard({required this.ctl, required this.t});
  final SyncCtl ctl;
  final SyncTable t;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = ctl;
    final cols = t.cols;
    final times = [('', c.mode == 'continuous' ? 'none' : 'none (the source wins)'), for (final x in cols ?? const <SyncCol>[]) (x.name, '${x.name} (${x.type})')];
    return Card(
      key: ValueKey('sync-table-${t.source}'),
      margin: const EdgeInsets.symmetric(vertical: 4),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(4, 4, 10, 6),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            Checkbox(value: t.picked, onChanged: (v) {
              t.picked = v ?? false;
              c.refresh();
            }),
            Expanded(child: Text(t.source, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13, fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
            TextButton.icon(
              key: ValueKey('sync-cols-${t.source}'),
              onPressed: () => c.toggleColumns(t),
              icon: Icon(t.open ? Icons.expand_less : Icons.tune, size: 18),
              label: const Text('Columns'),
            ),
          ]),
          if (t.picked)
            Padding(
              padding: const EdgeInsets.only(left: 12),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Field('Name on the target', t.target, mono: true, onChanged: (_) => c.refresh()),
                Field(c.mode == 'twoway' ? 'WHERE on the source (optional)' : 'WHERE (optional)', t.where, mono: true, hint: 'created_at > \'2024-01-01\'', onChanged: (_) => c.refresh()),
                if (c.mode == 'twoway') Field('WHERE on the target (empty: the source\'s)', t.targetWhere, mono: true, onChanged: (_) => c.refresh()),
                if (c.mode == 'continuous')
                  Pick<String>(label: 'New rows are found by', value: t.detect, items: const [('key', 'a growing key (new rows)'), ('updated', 'an updated-at column (new and changed rows)')], onChanged: (v) {
                    t.detect = v;
                    if (v == 'updated' && t.cols == null) c.loadColumns(t);
                    c.refresh();
                  }),
                if ((c.mode == 'twoway' && c.conflict == 'newest') || (c.mode == 'continuous' && t.detect == 'updated') || t.updatedAt.isNotEmpty)
                  cols == null
                      ? Buttons([TextButton(onPressed: () => c.loadColumns(t), child: const Text('Load the columns for the updated-at column'))])
                      : Pick<String>(label: 'Updated-at column', value: t.updatedAt, items: times, onChanged: (v) {
                          t.updatedAt = v;
                          c.refresh();
                        }),
              ]),
            ),
          if (t.open) ...[
            if (t.colsError != null) Note(t.colsError!, error: true),
            if (cols == null && t.colsError == null) const Padding(padding: EdgeInsets.all(12), child: Center(child: CircularProgressIndicator())),
            if (cols != null) ...[
              const Padding(padding: EdgeInsets.only(left: 12), child: Note('Sync · column (type) → its name on the target. An unticked column is ignored in the compare and the sync; the key always goes.')),
              for (final col in cols)
                Padding(
                  key: ValueKey('sync-col-${t.source}.${col.name}'),
                  padding: const EdgeInsets.only(left: 4),
                  child: Row(children: [
                    Checkbox(value: col.include || col.key, onChanged: col.key
                        ? null
                        : (v) {
                            col.include = v ?? true;
                            c.refresh();
                          }),
                    Expanded(
                      flex: 5,
                      child: Text('${col.name} (${col.type})${col.key ? ' · key' : ''}', style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12, color: col.include || col.key ? nx.text : nx.muted), overflow: TextOverflow.ellipsis, maxLines: 2),
                    ),
                    const Gap.h(6),
                    Expanded(
                      flex: 4,
                      child: TextField(
                        controller: col.rename,
                        enabled: col.include || col.key,
                        onChanged: (_) => c.refresh(),
                        style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12),
                        decoration: const InputDecoration(isDense: true, hintText: 'name on the target'),
                      ),
                    ),
                  ]),
                ),
            ],
          ],
        ]),
      ),
    );
  }
}

class _SyncPlan extends StatelessWidget {
  const _SyncPlan({required this.ctl});
  final SyncCtl ctl;

  String _counts(Map<String, dynamic> c, bool twoway) {
    final parts = [
      if (_n(c['insert']) > 0) '${fmtCount(_n(c['insert']))} to insert',
      if (_n(c['update']) > 0) '${fmtCount(_n(c['update']))} to update',
      if (_n(c['delete']) > 0) '${fmtCount(_n(c['delete']))} to delete',
      if (twoway && _n(c['sourceInsert']) > 0) '${fmtCount(_n(c['sourceInsert']))} to insert on the source',
      if (twoway && _n(c['sourceUpdate']) > 0) '${fmtCount(_n(c['sourceUpdate']))} to update on the source',
      if (twoway && _n(c['sourceDelete']) > 0) '${fmtCount(_n(c['sourceDelete']))} to delete on the source',
      if (_n(c['conflicts']) > 0) plural(_n(c['conflicts']), 'conflict'),
      if (_n(c['same']) > 0) '${fmtCount(_n(c['same']))} the same',
      if (_n(c['skipped']) > 0) '${fmtCount(_n(c['skipped']))} skipped',
    ];
    return parts.isEmpty ? 'in sync' : parts.join(' · ');
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = ctl;
    final p = c.plan!;
    final twoway = _s(p['mode']) == 'twoway';
    final impact = asMap(p['impact']);
    final conflicts = c.conflicts;
    return Card(
      key: const ValueKey('sync-plan'),
      margin: const EdgeInsets.symmetric(vertical: 6),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          const Text('Preview', style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600)),
          Text(p['empty'] == true && conflicts.isEmpty ? 'Nothing to change: the two sides are in sync.' : _counts(asMap(p['counts']), twoway), style: TextStyle(color: nx.text2)),
          if (c.expired) ...[
            const Note('This preview is spent or no longer known: preview again before applying.', warn: true, key: ValueKey('sync-expired')),
            Buttons([OutlinedButton(onPressed: c.running ? null : c.preview, child: const Text('Preview again'))]),
          ],
          if (impact['destructive'] == true)
            Note('Destructive: ${asList(impact['drops']).isEmpty ? 'deletes ${_n(impact['deletes']) + _n(impact['sourceDeletes'])} rows' : 'drops ${asList(impact['drops']).join('; ')}'}. Apply asks you to type ${impact['confirmWord']}.', error: true, key: const ValueKey('sync-destructive')),
          for (final n in asList(p['notes'])) Note('$n'),
          if (asList(p['schemaItems']).isNotEmpty) ...[
            const Gap(6),
            Text('Structure', style: TextStyle(fontWeight: FontWeight.w600, color: nx.text2)),
            for (final s in asList(p['schemaItems'])) Text('• ${s is Map ? (s['label'] ?? s['name'] ?? jsonEncode(s)) : s}', style: const TextStyle(fontSize: 12.5)),
          ],
          const Gap(6),
          for (final t in asList(p['tables']).map(asMap))
            Padding(
              key: ValueKey('sync-plan-${t['source']}'),
              padding: const EdgeInsets.symmetric(vertical: 4),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Text('${t['source']}${_s(t['target']).isNotEmpty && t['target'] != t['source'] ? ' → ${t['target']}' : ''}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
                Text(_counts(asMap(t['counts']), twoway), style: TextStyle(fontSize: 12.5, color: nx.text2)),
                if (t['createRows'] == true) Text('created on the target, then filled', style: TextStyle(fontSize: 12, color: nx.muted)),
                if (_s(t['error']).isNotEmpty) Text(_s(t['error']), style: TextStyle(fontSize: 12, color: nx.bad)),
                for (final n in asList(t['notes'])) Text('$n', style: TextStyle(fontSize: 12, color: nx.muted)),
              ]),
            ),
          if (conflicts.isNotEmpty) ...[
            const Gap(8),
            Text('Conflicts (${conflicts.length})', style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600)),
            Buttons([
              OutlinedButton(key: const ValueKey('sync-all-source'), onPressed: () => c.pickAll('source'), child: const Text('All: source')),
              OutlinedButton(key: const ValueKey('sync-all-target'), onPressed: () => c.pickAll('target'), child: const Text('All: target')),
              OutlinedButton(key: const ValueKey('sync-all-skip'), onPressed: () => c.pickAll('skip'), child: const Text('All: skip')),
            ]),
            const Note('Skipped rows stay as they are on both sides and come back at the next sync.'),
            for (final x in conflicts) _ConflictTile(ctl: c, x: x),
          ],
          const Gap(6),
          if (c.scriptError != null) Note(c.scriptError!, error: true),
          ScriptBlock(key: const ValueKey('sync-script'), title: twoway ? 'Script for the target' : 'Script', text: c.script),
          if (c.sourceScript.trim().isNotEmpty) ScriptBlock(key: const ValueKey('sync-source-script'), title: 'Script for the source', text: c.sourceScript),
        ]),
      ),
    );
  }
}

class _ConflictTile extends StatelessWidget {
  const _ConflictTile({required this.ctl, required this.x});
  final SyncCtl ctl;
  final Map<String, dynamic> x;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final id = _s(x['id']);
    final cols = asList(x['columns']).map((c) => '$c').toList();
    final s = asList(x['source']), t = asList(x['target']);
    String cell(List<dynamic> r, int i) => i < r.length ? (r[i] == null ? 'NULL' : '${r[i]}') : '';
    final diffs = [for (var i = 0; i < cols.length; i++) if (cell(s, i) != cell(t, i)) (cols[i], x['source'] == null ? '(deleted)' : cell(s, i), x['target'] == null ? '(deleted)' : cell(t, i))];
    return Container(
      key: ValueKey('sync-conflict-$id'),
      margin: const EdgeInsets.symmetric(vertical: 4),
      padding: const EdgeInsets.fromLTRB(10, 8, 10, 6),
      decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('${x['table']} · key ${asList(x['key']).join(', ')}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
        if (_s(x['why']).isNotEmpty) Text(_s(x['why']), style: TextStyle(fontSize: 12, color: nx.muted)),
        for (final d in diffs.take(6)) Text('${d.$1}: source ${d.$2} · target ${d.$3}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 11.5), maxLines: 2, overflow: TextOverflow.ellipsis),
        const Gap(4),
        Segments<String>(value: ctl.picks[id] ?? 'skip', items: const [('source', 'Source'), ('target', 'Target'), ('skip', 'Skip')], onChanged: (v) => ctl.pick(id, v)),
      ]),
    );
  }
}

class _SyncResult extends StatelessWidget {
  const _SyncResult({required this.r});
  final Map<String, dynamic> r;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final skipped = asList(r['conflictsSkipped']);
    return Card(
      key: const ValueKey('sync-result'),
      margin: const EdgeInsets.symmetric(vertical: 6),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          const Text('Done', style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600)),
          if (_s(r['text']).isNotEmpty) Text(_s(r['text']), style: TextStyle(color: nx.good)),
          Text('${plural(_n(r['schemaStatements']), 'structure statement')} · ${plural(_n(r['targetStatements']), 'statement')} on the target${_n(r['sourceStatements']) > 0 ? ' · ${plural(_n(r['sourceStatements']), 'statement')} on the source' : ''} · ${fmtMs(r['ms'] as num?)}', style: TextStyle(fontSize: 12.5, color: nx.text2)),
          if (skipped.isNotEmpty) Note('${plural(skipped.length, 'conflict')} left as they are (skipped).', warn: true),
          for (final b in asList(r['backups'])) Text('Backup: $b', style: TextStyle(fontSize: 12, color: nx.muted, fontFamily: 'JetBrainsMono')),
          for (final n in asList(r['notes'])) Note('$n'),
        ]),
      ),
    );
  }
}

class _Continuous extends StatelessWidget {
  const _Continuous({required this.ctl, required this.onStart});
  final SyncCtl ctl;
  final VoidCallback onStart;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = ctl;
    final list = c.continuous;
    return Card(
      key: const ValueKey('sync-continuous'),
      margin: const EdgeInsets.symmetric(vertical: 6),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            const Expanded(child: Text('Background syncs', style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600))),
            IconButton(tooltip: 'Refresh', onPressed: c.loadContinuous, icon: const Icon(Icons.refresh, size: 20)),
          ]),
          const Note('Continuous syncs saved as tasks; a running one copies the new rows on the server every few minutes, also when the phone is off.'),
          if (c.mode == 'continuous') Buttons([FilledButton.tonalIcon(key: const ValueKey('sync-bg-start'), onPressed: onStart, icon: const Icon(Icons.play_arrow, size: 18), label: const Text('Run this in the background…'))]),
          if (c.continuousError != null) Note(c.continuousError!, error: true),
          if (list != null && list.isEmpty) const Note('None yet.'),
          for (final x in list ?? const <Map<String, dynamic>>[])
            Container(
              key: ValueKey('sync-bg-${x['taskId']}'),
              margin: const EdgeInsets.symmetric(vertical: 4),
              padding: const EdgeInsets.fromLTRB(10, 8, 10, 4),
              decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Row(children: [
                  Expanded(child: Text(_s(x['name']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
                  const Gap.h(6),
                  StatusChip(x['busy'] == true ? 'syncing' : x['running'] == true ? 'running' : 'stopped'),
                ]),
                if (_s(x['label']).isNotEmpty) Text(_s(x['label']), style: TextStyle(fontSize: 12, color: nx.muted), overflow: TextOverflow.ellipsis, maxLines: 2),
                Text(
                  [
                    'every ${x['intervalMin']} min',
                    if (x['lastAt'] != null) 'last ${when(x['lastAt'] as num?)}${x['lastOk'] == false ? ' (failed)' : ''} · ${fmtCount(x['lastRows'] as num?)} rows',
                    '${fmtCount(x['totalRows'] as num?)} rows in ${plural(_n(x['runs']), 'run')}',
                    if (_n(x['errors']) > 0) plural(_n(x['errors']), 'error'),
                    if (x['running'] == true && x['nextAt'] != null) 'next ${when(x['nextAt'] as num?)}',
                  ].join(' · '),
                  style: TextStyle(fontSize: 12.5, color: nx.text2),
                ),
                if (_s(x['lastError']).isNotEmpty) Text(_s(x['lastError']), style: TextStyle(fontSize: 12, color: nx.bad)),
                Buttons([
                  if (x['running'] == true)
                    TextButton(key: ValueKey('sync-bg-stop-${x['taskId']}'), onPressed: () => run(context, () => c.stopContinuous(_s(x['taskId'])), done: 'The background job stops'), child: Text('Stop', style: TextStyle(color: nx.bad)))
                  else
                    TextButton(key: ValueKey('sync-bg-run-${x['taskId']}'), onPressed: () => run(context, () => c.startContinuous(_s(x['taskId'])), done: 'The continuous sync runs in the background'), child: const Text('Start')),
                  TextButton(
                    key: ValueKey('sync-bg-log-${x['taskId']}'),
                    onPressed: () async {
                      final log = await run(context, () => c.continuousLog(_s(x['taskId'])));
                      if (log != null && context.mounted) await showTextSheet(context, 'Log of ${x['name']}', log);
                    },
                    child: const Text('Log'),
                  ),
                  TextButton(
                    onPressed: () async {
                      final r = await run(context, () => c.taskReport(_s(x['taskId'])));
                      if (r != null && context.mounted) await showTextSheet(context, 'Last run of ${x['name']}', r.isEmpty ? 'No run yet.' : prettyJson(r));
                    },
                    child: const Text('Last report'),
                  ),
                ], end: true),
              ]),
            ),
        ]),
      ),
    );
  }
}
