// Generate data (the desktop's src/sql/ui/generate.rs, the server's /api/sql/.../generate calls of
// src/server/api_sql/generate.rs, docs/sql-generate/API.md): fake rows for many tables of a database at once, in
// foreign-key order (the order, the foreign keys filled in a second pass and the tables that cannot be filled are
// shown), rows for all or per table, the rules of each column (generator, settings, NULL %, unique, AI), a locale
// (English / Indonesian), a seed, presets of a table or of the whole database, the AI for text columns with the
// count of its requests before running (only the structure is sent unless the 5 sample rows are ticked), a preview of
// one table, the job with its progress, Cancel and the summary, and Save as task.
import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'dev_shared.dart';
import 'sql_extra.dart';
import 'sql_gen_shared.dart';
import 'sql_grid.dart';
import 'sql_mask.dart';
import 'sql_model.dart';
import 'sql_tools.dart';

extension SqlGenOpen on SqlModel {
  /// Generate data on this connection (and the database / schema of [ctx]; a table in it: only that one ticked).
  void openGenerate(String connId, Map<String, dynamic> ctx) {
    final have = findDoc<GenerateDoc>((d) => d.matches(connId, ctx));
    show(have ?? GenerateDoc(this, connId: connId, ctx: ctx));
  }

  /// Copy with masking from this connection (and the database / schema of [ctx]; a table in it: only that one ticked).
  void openMask(String connId, Map<String, dynamic> ctx) {
    final have = findDoc<MaskDoc>((d) => d.matches(connId, ctx));
    show(have ?? MaskDoc(this, connId: connId, ctx: ctx));
  }
}

String _pct(num n) {
  final p = n * 100;
  return p == p.roundToDouble() ? '${p.round()}' : p.toStringAsFixed(1);
}

String _s(Object? v) => v == null ? '' : '$v';

// ---------------------------------------------------------------- the model

/// One column of a table: what the server guessed (plan) and the rule the user makes of it.
class GenCol {
  GenCol(Map<String, dynamic> c)
      : name = _s(c['name']),
        type = _s(c['type']),
        nullable = c['nullable'] == true,
        suitsAi = c['ai'] == true,
        parents = (c['parents'] as num?)?.toInt() ?? 0,
        maxLen = (c['maxLen'] as num?)?.toInt(),
        guessKind = _s(c['kind']),
        guessParams = _s(c['params']),
        guessNulls = ((c['nulls'] as num?) ?? 0).toDouble(),
        guessUnique = c['unique'] == true {
    kind = guessKind;
    params.text = guessParams;
    nulls.text = _pct(guessNulls);
    unique = guessUnique;
  }
  final String name, type, guessKind, guessParams;
  final bool nullable, suitsAi, guessUnique;
  final int parents;
  final int? maxLen;
  final double guessNulls;
  late String kind;
  final params = TextEditingController();
  final nulls = TextEditingController();
  late bool unique;
  bool ai = false;

  /// a foreign key: its values come from the parent table (no settings)
  bool get fromParent => kind == 'foreign key';

  double get nullsValue => ((num.tryParse(nulls.text.trim().replaceAll('%', '')) ?? 0) / 100).clamp(0.0, 1.0).toDouble();

  bool get changed => kind != guessKind || params.text.trim() != guessParams || unique != guessUnique || ai || (nullable && (nullsValue - guessNulls).abs() > 0.0001);

  /// The rule the server takes: {name, kind, params, nulls, unique, ai}.
  Map<String, dynamic> rule() => {
        'name': name,
        'kind': kind,
        'params': fromParent ? '' : params.text.trim(),
        if (nullable) 'nulls': nullsValue,
        'unique': unique,
        'ai': ai,
      };

  /// Takes a saved rule (a preset's).
  void take(Map<String, dynamic> r) {
    final k = _s(r['kind']);
    if (k.isNotEmpty) {
      kind = k;
      params.text = _s(r['params']);
    }
    final n = r['nulls'] as num?;
    if (n != null && nullable) nulls.text = _pct(n > 1 ? n / 100 : n);
    unique = r['unique'] == true || (unique && r['unique'] == null);
    ai = r['ai'] == true;
  }

  void dispose() {
    params.dispose();
    nulls.dispose();
  }
}

class GenTable {
  GenTable(this.name, {required this.picked, required this.cols, this.notes = const []});
  final String name;
  bool picked;
  final rows = TextEditingController();
  bool ai = false;
  final List<GenCol> cols;
  final List<String> notes;
  /// its columns are shown
  bool open = false;
  /// (set from the plan) the foreign keys of it that wait for the second pass, why it cannot be filled
  String deferred = '', blocked = '';

  bool get usesAi => ai || cols.any((c) => c.ai);
  bool get suitsAi => cols.any((c) => c.suitsAi);
  int? get rowsValue => int.tryParse(rows.text.trim().replaceAll(RegExp(r'[,._ ]'), ''));

  Map<String, dynamic> body() => {'name': name, if (rowsValue != null) 'rows': rowsValue, 'ai': ai, 'columns': [for (final c in cols) c.rule()]};

  /// Takes a preset's rules (by column name).
  void take(List<dynamic> rules) {
    for (final r in rules.map(asMap)) {
      for (final c in cols) {
        if (c.name == r['name']) c.take(r);
      }
    }
  }

  void dispose() {
    rows.dispose();
    for (final c in cols) {
      c.dispose();
    }
  }
}

class GenerateCtl extends ChangeNotifier {
  GenerateCtl(this.m, {required String connId, String? db, String? schema, this.focus}) : place = Place(conn: connId, db: db, schema: schema) {
    work = WorkController(m);
  }
  final SqlModel m;
  final Place place;
  /// the table it was opened on: only that one is ticked at first
  final String? focus;
  late final WorkController work;

  Map<String, dynamic>? meta;
  Map<String, dynamic>? plan;
  String? planError;
  bool loading = false;
  String? _planKey;
  List<GenTable> tables = [];

  final rows = TextEditingController(text: '100');
  final seed = TextEditingController(text: '1');
  final batch = TextEditingController(text: '500');
  final aiPer = TextEditingController(text: '20');
  final aiMax = TextEditingController(text: '5');
  String locale = 'en';
  bool stopOnError = false, useAi = false, samples = false;

  /// {aiRequests, provider} of the job as it is now
  Map<String, dynamic>? estimate;
  String? estimateError;
  final _estimateSoon = Debounce(const Duration(milliseconds: 500));

  /// {table, columns, rows} or {table, error}
  Map<String, dynamic>? preview;
  bool previewing = false;

  bool running = false;
  Map<String, dynamic>? summary;
  String? runError;
  bool _disposed = false;

  String get placeKey => '${place.conn}|${place.db ?? ''}|${place.schema ?? ''}';
  bool get connected => m.isConnected(place.conn);
  bool get readOnly => plan?['readOnly'] == true || m.conn(place.conn)?['readOnly'] == true;
  bool get production => _s(plan?['env'] ?? m.conn(place.conn)?['env']) == 'prod';
  Map<String, dynamic> get ai => asMap(meta?['ai']);
  bool get aiOn => meta == null || ai['on'] != false;
  List<String> get kinds => asList(meta?['kinds']).map((k) => '$k').toList();
  List<(String, String)> get locales {
    final l = [for (final x in asList(meta?['locales']).map(asMap)) (_s(x['id']), _s(x['label']))];
    return l.isEmpty ? const [('en', 'English'), ('id', 'Indonesian')] : l;
  }

  List<GenTable> get picked => tables.where((t) => t.picked).toList();
  int get rowsValue => int.tryParse(rows.text.trim().replaceAll(RegExp(r'[,._ ]'), '')) ?? 100;
  int rowsOf(GenTable t) => t.rowsValue ?? rowsValue;

  @override
  void notifyListeners() {
    if (!_disposed) super.notifyListeners();
  }

  // ----- loading -----

  Future<void> loadMeta() async {
    try {
      meta = asMap(await m.api.get('/api/sql/generate/meta'));
      final d = asMap(ai['defaults']);
      if (d['perRequest'] != null) aiPer.text = '${d['perRequest']}';
      if (d['maxRequests'] != null) aiMax.text = '${d['maxRequests']}';
      if (d['samples'] is bool) samples = d['samples'] as bool;
    } catch (_) {
      // (the kinds of the plan's columns are still offered; the AI shows no provider)
    }
    notifyListeners();
  }

  /// The place changed (the picker): its tables are read again, unless they are those already shown.
  void placeChanged() {
    if (placeKey == _planKey && (plan != null || loading)) return;
    loadPlan();
  }

  Future<void> loadPlan() async {
    final key = placeKey;
    _planKey = key;
    if (!connected) {
      plan = null;
      planError = null;
      _setTables([]);
      notifyListeners();
      return;
    }
    loading = true;
    planError = null;
    notifyListeners();
    try {
      final p = asMap(await m.api.post('${m.base(place.conn)}/generate/plan', {'db': ?place.db, 'schema': ?place.schema}));
      if (key != placeKey) return;
      plan = p;
      final order = asList(p['order']).map((x) => '$x').toList();
      final list = [
        for (final t in asList(p['tables']).map(asMap))
          GenTable(_s(t['name']), picked: focus == null || focus == t['name'], cols: [for (final c in asList(t['columns']).map(asMap)) GenCol(c)], notes: asList(t['notes']).map((n) => '$n').toList()),
      ];
      // in the order they are filled (parents first); the ones that cannot be filled last
      int at(GenTable t) {
        final i = order.indexOf(t.name);
        return i < 0 ? order.length : i;
      }

      list.sort((a, b) => at(a).compareTo(at(b)));
      for (final d in asList(p['deferred']).map(asMap)) {
        final t = list.where((x) => x.name == d['table']).firstOrNull;
        if (t != null) t.deferred = [if (t.deferred.isNotEmpty) t.deferred, '${asList(d['columns']).join(', ')} → ${d['references']}'].join('; ');
      }
      for (final b in asList(p['blocked']).map(asMap)) {
        final t = list.where((x) => x.name == b['table']).firstOrNull;
        if (t != null) t.blocked = _s(b['reason']);
      }
      _setTables(list);
      if (focus != null) {
        for (final t in list) {
          if (t.name == focus) t.open = true;
        }
      }
    } catch (e) {
      if (key != placeKey) return;
      plan = null;
      planError = jobError(e, 'Generate data');
      _setTables([]);
    }
    loading = false;
    notifyListeners();
    if (useAi) estimateSoon();
  }

  void _setTables(List<GenTable> list) {
    for (final t in tables) {
      t.dispose();
    }
    tables = list;
    preview = null;
  }

  /// "Order: a → b", the second pass, what cannot be filled.
  List<String> get orderLines {
    final p = plan;
    if (p == null) return const [];
    final order = asList(p['order']).map((x) => '$x').toList();
    return [
      if (order.isNotEmpty) 'Order: ${order.join(' → ')}',
      for (final d in asList(p['deferred']).map(asMap)) 'Second pass (NULL first, filled after): ${d['table']}.${asList(d['columns']).join(', ')} → ${d['references']}',
      for (final b in asList(p['blocked']).map(asMap)) 'Cannot fill ${b['table']}: ${b['reason']}',
    ];
  }

  void tickAll(bool on) {
    for (final t in tables) {
      t.picked = on;
    }
    changed();
  }

  /// Something the job depends on changed: the screen, and the AI estimate soon.
  void changed({bool estimateToo = true}) {
    notifyListeners();
    if (estimateToo && useAi) estimateSoon();
  }

  // ----- the job -----

  Map<String, dynamic> body() => {
        'db': ?place.db,
        'schema': ?place.schema,
        'rows': rowsValue,
        'locale': locale,
        'seed': int.tryParse(seed.text.trim()) ?? 1,
        'batch': int.tryParse(batch.text.trim()) ?? 500,
        'stopOnError': stopOnError,
        'ai': useAi,
        'aiOpts': {'perRequest': int.tryParse(aiPer.text.trim()) ?? 20, 'maxRequests': int.tryParse(aiMax.text.trim()) ?? 5, 'samples': samples},
        'tables': [for (final t in picked) t.body()],
      };

  int get totalRows => picked.fold(0, (n, t) => n + rowsOf(t));
  int get aiTables => picked.where((t) => t.usesAi).length;

  void estimateSoon() => _estimateSoon(estimateNow);

  /// Asks the server how many AI requests the job makes at most.
  Future<void> estimateNow() async {
    _estimateSoon.cancel();
    if (!useAi) {
      estimate = null;
      estimateError = null;
      notifyListeners();
      return;
    }
    try {
      estimate = asMap(await m.api.post('/api/sql/generate/estimate', body()));
      estimateError = null;
    } catch (e) {
      estimateError = jobError(e, 'Counting the AI requests');
    }
    notifyListeners();
  }

  /// The words of the estimate (null: the AI is not used).
  String? get estimateText {
    if (!useAi) return null;
    if (estimateError != null) return estimateError;
    final e = estimate;
    if (e == null) return 'Counting the AI requests…';
    final n = (e['aiRequests'] as num?)?.toInt() ?? 0;
    if (n == 0) return 'No table or column has AI ticked: no requests.';
    final t = aiTables;
    return 'At most $n AI request${n == 1 ? '' : 's'} for $t table${t == 1 ? '' : 's'} (${int.tryParse(aiPer.text.trim()) ?? 20} rows per request)${_s(e['provider']).isEmpty ? '' : ' to ${e['provider']}'}.';
  }

  String get privacyText => samples
      ? 'The AI gets the structure (table and column names, types, lengths, lists) and 5 sample rows of only the AI columns.'
      : 'Only the structure goes to the AI (table and column names, types, lengths, lists), never rows of the database unless you tick the sample rows.';

  Future<void> previewTable(GenTable t) async {
    previewing = true;
    preview = {'table': t.name};
    notifyListeners();
    try {
      final r = asMap(await m.api.post('${m.base(place.conn)}/generate/preview', {
        'db': ?place.db,
        'schema': ?place.schema,
        'table': t.name,
        'locale': locale,
        'seed': int.tryParse(seed.text.trim()) ?? 1,
        'count': 20,
        'columns': [for (final c in t.cols) c.rule()],
      }));
      preview = {'table': t.name, 'columns': r['columns'], 'rows': r['rows']};
    } catch (e) {
      preview = {'table': t.name, 'error': jobError(e, 'The preview')};
    }
    previewing = false;
    notifyListeners();
  }

  /// Why the job cannot start now (null: it can).
  String? get cannotStart {
    if (!connected) return 'Connect first.';
    if (plan == null) return 'The tables are not read yet.';
    if (readOnly) return 'The connection is read-only.';
    if (picked.isEmpty) return 'Tick at least one table.';
    return null;
  }

  /// Starts the job and follows it to its summary. [confirmProd] answers the server's production question.
  Future<bool> start(Future<bool> Function(String message) confirmProd) async {
    if (running) return false;
    final why = cannotStart;
    if (why != null) {
      runError = why;
      notifyListeners();
      return false;
    }
    runError = null;
    summary = null;
    running = true;
    notifyListeners();
    try {
      final id = await startJob(m.api, '${m.base(place.conn)}/generate', body(), confirmProd);
      if (id == null) {
        running = false;
        notifyListeners();
        return false;
      }
      final r = await work.run(() async => {'id': id});
      summary = asMap(r);
      m.structureChanged(place.conn);
    } catch (e) {
      if (work.w?['state'] != 'cancelled') runError = jobError(e, 'Generate data');
    }
    running = false;
    notifyListeners();
    return summary != null;
  }

  Future<void> cancel() => work.cancel();

  Map<String, dynamic> taskConfig() => {...body(), 'place': place.toJson()};

  // ----- presets -----

  Future<List<Map<String, dynamic>>> presets(String scope) async => asList(await m.api.get('/api/sql/generate/presets', query: {'scope': scope})).map(asMap).toList();

  /// Saves the rules of every table (scope database) or of [table] (scope table) under [name].
  Future<String> savePreset(String name, {GenTable? table}) async {
    final Map<String, dynamic> p;
    if (table != null) {
      p = {'name': name, 'scope': 'table', 'table': table.name, 'locale': locale, 'tables': {table.name: [for (final c in table.cols) c.rule()]}};
    } else {
      p = {
        'name': name,
        'scope': 'database',
        'locale': locale,
        'rows': {'*': rowsValue, for (final t in tables) if (t.rowsValue != null) t.name: t.rowsValue},
        'tables': {for (final t in tables) t.name: [for (final c in t.cols) c.rule()]},
        'ai': {for (final t in tables) if (t.ai) t.name: true},
      };
    }
    final r = asMap(await m.api.post('/api/sql/generate/presets', p));
    return _s(r['id']);
  }

  Future<void> deletePreset(String id) async => m.api.delete('/api/sql/generate/presets/${Uri.encodeComponent(id)}');

  /// Puts a preset on the form: a database preset everywhere (locale, rows, AI, each table's rules), a table preset
  /// on [onto].
  void applyPreset(Map<String, dynamic> p, {GenTable? onto}) {
    final rulesOf = asMap(p['tables']);
    if (onto != null) {
      final r = rulesOf[onto.name] ?? rulesOf.values.firstOrNull;
      onto.take(asList(r));
    } else {
      if (locales.any((l) => l.$1 == p['locale'])) locale = _s(p['locale']);
      final rws = asMap(p['rows']);
      if (rws['*'] != null) rows.text = '${rws['*']}';
      final ais = asMap(p['ai']);
      for (final t in tables) {
        t.rows.text = rws[t.name] == null ? '' : '${rws[t.name]}';
        t.ai = ais[t.name] == true;
        final r = rulesOf[t.name];
        if (r != null) t.take(asList(r));
      }
    }
    changed();
  }

  @override
  void dispose() {
    _disposed = true;
    _estimateSoon.cancel();
    work.dispose();
    for (final t in tables) {
      t.dispose();
    }
    for (final c in [rows, seed, batch, aiPer, aiMax]) {
      c.dispose();
    }
    super.dispose();
  }
}

// ---------------------------------------------------------------- the document

class GenerateDoc extends ToolDoc {
  GenerateDoc(SqlModel m, {required super.connId, required Map<String, dynamic> ctx})
      : ctx = {for (final e in ctx.entries) if (e.value != null && '${e.value}'.isNotEmpty) e.key: e.value},
        super('generate', db: ctx['db']?.toString()) {
    ctl = GenerateCtl(m, connId: connId!, db: this.ctx['db']?.toString(), schema: this.ctx['schema']?.toString(), focus: this.ctx['name']?.toString())..loadMeta();
  }
  final Map<String, dynamic> ctx;
  late final GenerateCtl ctl;
  @override
  String get title => ctx['name'] != null ? 'Generate data: ${ctx['name']}' : 'Generate data';
  @override
  IconData get icon => Icons.auto_awesome_motion_outlined;
  bool matches(String c, Map<String, dynamic> x) => connId == c && _s(ctx['db']) == _s(x['db']) && _s(ctx['schema']) == _s(x['schema']) && _s(ctx['name']) == _s(x['name']);
  @override
  Future<bool> close(BuildContext context, SqlModel m) async {
    if (ctl.running && !await confirm(context, 'Generate data', message: 'The job goes on on the server; this page stops following it.', ok: 'Close')) return false;
    // (after the page has gone: its last frames of the closing animation still listen)
    Future<void>.delayed(const Duration(seconds: 2), ctl.dispose);
    return true;
  }

  @override
  Widget build(BuildContext context, SqlModel m) => GenerateView(ctl: ctl);
}

// ---------------------------------------------------------------- the screen

class GenerateView extends StatelessWidget {
  const GenerateView({super.key, required this.ctl});
  final GenerateCtl ctl;

  Future<void> _start(BuildContext context) async {
    final c = ctl;
    final why = c.cannotStart;
    if (why != null) {
      toast(context, why, error: true);
      return;
    }
    if (c.useAi) await c.estimateNow();
    if (!context.mounted) return;
    final n = c.picked.length;
    final lines = [
      'Insert ${fmtCount(c.totalRows)} fake rows into ${plural(n, 'table')} of ${c.m.connName(c.place.conn)}${c.place.db != null ? ' · ${c.place.db}' : ''}${c.place.schema != null ? ' · ${c.place.schema}' : ''} (${c.locales.where((l) => l.$1 == c.locale).firstOrNull?.$2 ?? c.locale}, seed ${c.seed.text.trim()}).',
      if (c.useAi) ...[c.estimateText ?? '', c.privacyText],
    ];
    if (!await confirm(context, 'Generate data', message: lines.join('\n\n'), ok: 'Generate', danger: c.production)) return;
    if (!context.mounted) return;
    final ok = await c.start((msg) => confirm(context, 'Production connection', message: msg, ok: 'Write into it', danger: true));
    if (context.mounted && ok) toast(context, '${fmtCount(c.summary?['inserted'] as num?)} fake rows generated');
  }

  Future<void> _presets(BuildContext context) async {
    final c = ctl;
    List<Map<String, dynamic>> list;
    try {
      list = await c.presets('database');
    } catch (e) {
      if (context.mounted) toast(context, jobError(e, 'Presets'), error: true);
      return;
    }
    if (!context.mounted) return;
    await showActions(context, title: 'Presets of a whole database', actions: [
      PageAction(Icons.save_outlined, 'Save as a database preset…', () => _savePreset(context, null)),
      for (final p in list) PageAction(Icons.file_open_outlined, 'Load: ${p['name']}', () => _load(context, p)),
      for (final p in list) PageAction(Icons.delete_outline, 'Delete: ${p['name']}', () => _deletePreset(context, p), primary: true),
    ]);
  }

  void _load(BuildContext context, Map<String, dynamic> p, {GenTable? onto}) {
    ctl.applyPreset(p, onto: onto);
    toast(context, 'Loaded the preset "${p['name']}"');
  }

  Future<void> _savePreset(BuildContext context, GenTable? t) async {
    final name = await prompt(context, t == null ? 'Save as a database preset' : 'Save as a table preset', initial: t?.name ?? ctl.place.db ?? ctl.place.schema ?? 'My data', hint: 'Name of the preset (the same name replaces it)', ok: 'Save');
    if (name == null || name.trim().isEmpty || !context.mounted) return;
    await run(context, () => ctl.savePreset(name.trim(), table: t), done: 'Saved the preset "${name.trim()}"');
  }

  Future<void> _deletePreset(BuildContext context, Map<String, dynamic> p) async {
    if (!await confirm(context, 'Presets', message: 'Delete the preset "${p['name']}"?', ok: 'Delete', danger: true)) return;
    if (context.mounted) await run(context, () => ctl.deletePreset(_s(p['id'])), done: 'Deleted the preset "${p['name']}"');
  }

  Future<void> _tablePresets(BuildContext context, GenTable t) async {
    List<Map<String, dynamic>> list;
    try {
      list = await ctl.presets('table');
    } catch (e) {
      if (context.mounted) toast(context, jobError(e, 'Presets'), error: true);
      return;
    }
    if (!context.mounted) return;
    if (list.isEmpty) {
      toast(context, 'No table presets yet: Save as table preset… makes one');
      return;
    }
    // the presets made from this table first
    list.sort((a, b) => (b['table'] == t.name ? 1 : 0).compareTo(a['table'] == t.name ? 1 : 0));
    await showActions(context, title: 'Apply a table preset to ${t.name}', actions: [
      for (final p in list) PageAction(Icons.file_open_outlined, '${p['name']}${_s(p['table']).isNotEmpty && p['table'] != t.name ? ' (from ${p['table']})' : ''}', () => _load(context, p, onto: t)),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: ctl,
      builder: (context, _) {
        final nx = Nx.of(context);
        final c = ctl;
        final lines = c.orderLines;
        return ListView(key: const PageStorageKey('gen-list'), padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
          const Note('Fake rows for many tables at once, parents first (foreign-key order). Each column has a rule; presets keep them.'),
          PlacePicker(label: 'Database', m: c.m, place: c.place, onChanged: () => Future.microtask(c.placeChanged)),
          if (c.production) const Note('This is a PRODUCTION connection: Generate asks before writing.', warn: true),
          if (c.readOnly) const Note('The connection is read-only: nothing can be generated here.', error: true),
          _options(context),
          _aiCard(context),
          Heading('Tables', trailing: c.tables.isEmpty
              ? null
              : Wrap(spacing: 4, children: [
                  TextButton(onPressed: () => c.tickAll(true), child: const Text('All')),
                  TextButton(onPressed: () => c.tickAll(false), child: const Text('None')),
                ])),
          if (c.tables.isNotEmpty) Note('${c.picked.length} of ${plural(c.tables.length, 'table')} ticked · ${fmtCount(c.totalRows)} rows. Rows: empty takes the number above.'),
          for (final l in lines) Text(l, key: l.startsWith('Order') ? const ValueKey('gen-order') : null, style: TextStyle(fontSize: 12.5, color: l.startsWith('Cannot') ? nx.bad : nx.text2)),
          if (!c.connected) const Note('Connect the database to read its tables.'),
          if (c.loading) const Padding(padding: EdgeInsets.all(24), child: Center(child: CircularProgressIndicator())),
          if (c.planError != null) ...[Note(c.planError!, error: true), Buttons([OutlinedButton(onPressed: c.loadPlan, child: const Text('Retry'))])],
          if (c.connected && !c.loading && c.plan != null && c.tables.isEmpty) const Note('No tables here.'),
          for (var i = 0; i < c.tables.length; i++) _GenTableCard(ctl: c, t: c.tables[i], index: i, onPresets: () => _tablePresets(context, c.tables[i]), onSavePreset: () => _savePreset(context, c.tables[i])),
          const Gap(8),
          if (c.runError != null) Note(c.runError!, error: true),
          Buttons([
            FilledButton.icon(key: const ValueKey('gen-start'), onPressed: c.running || c.readOnly ? null : () => _start(context), icon: const Icon(Icons.play_arrow, size: 18), label: const Text('Generate')),
            OutlinedButton(key: const ValueKey('gen-presets'), onPressed: () => _presets(context), child: const Text('Presets…')),
            OutlinedButton(
              onPressed: c.picked.isEmpty ? null : () => saveAsTask(context, c.m, 'generate', c.place.conn, c.taskConfig(), 'Generate data: ${plural(c.picked.length, 'table')}'),
              child: const Text('Save as task…'),
            ),
          ]),
          JobCard(c: c.work),
          if (c.summary != null) _Summary(s: c.summary!),
          if (c.preview != null) _Preview(ctl: c),
        ]);
      },
    );
  }

  Widget _options(BuildContext context) {
    final c = ctl;
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 6),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 12, 12, 4),
        child: Wrap(spacing: 12, crossAxisAlignment: WrapCrossAlignment.center, children: [
          SizedBox(width: 130, child: Field('Rows per table', c.rows, number: true, onChanged: (_) => c.changed())),
          SizedBox(width: 170, child: Pick<String>(label: 'Locale', value: c.locale, items: c.locales, onChanged: (v) {
            c.locale = v;
            c.changed(estimateToo: false);
          })),
          SizedBox(
            width: 170,
            child: Field('Seed (same seed, same rows)', c.seed, number: true, suffix: IconButton(
              tooltip: 'New seed',
              icon: const Icon(Icons.casino_outlined, size: 20),
              onPressed: () {
                c.seed.text = '${math.Random().nextInt(999998) + 1}';
                c.changed(estimateToo: false);
              },
            )),
          ),
          SizedBox(width: 130, child: Field('Rows per batch', c.batch, number: true)),
          Check('Stop at the first table that fails', c.stopOnError, (v) {
            c.stopOnError = v;
            c.changed(estimateToo: false);
          }),
        ]),
      ),
    );
  }

  Widget _aiCard(BuildContext context) {
    final c = ctl;
    final nx = Nx.of(context);
    final provider = _s(c.ai['provider']);
    final est = c.estimateText;
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 6),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(4, 6, 12, 8),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Check('Use AI for realistic text (tick AI on a table or a column)', c.useAi, !c.aiOn
              ? null
              : (v) {
                  c.useAi = v;
                  c.changed();
                  if (!v) c.estimateNow();
                }, key: const ValueKey('gen-ai')),
          Padding(
            padding: const EdgeInsets.only(left: 8),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              if (c.meta != null)
                Text(c.aiOn ? 'AI provider: ${provider.isEmpty ? '?' : provider}' : 'AI provider: off. Choose one on the server (Settings › Editor, AI suggestions).', style: TextStyle(fontSize: 12.5, color: nx.muted)),
              if (c.useAi) ...[
                const Gap(8),
                Wrap(spacing: 12, children: [
                  SizedBox(width: 150, child: Field('Rows per AI request', c.aiPer, number: true, helper: '1 to ${c.ai['maxPerRequest'] ?? 50}', onChanged: (_) => c.changed())),
                  SizedBox(width: 150, child: Field('AI requests per table at most', c.aiMax, number: true, helper: '1 to ${c.ai['maxRequests'] ?? 100}', onChanged: (_) => c.changed())),
                ]),
                Check('Send 5 sample rows of those columns', c.samples, (v) {
                  c.samples = v;
                  c.changed(estimateToo: false);
                }, key: const ValueKey('gen-samples')),
                if (est != null) Text(est, key: const ValueKey('gen-estimate'), style: TextStyle(fontSize: 13, fontWeight: FontWeight.w600, color: c.estimateError != null ? nx.bad : nx.text)),
                Note('${c.privacyText} Every value is checked against its column; one that does not fit is made by the generator.'),
              ],
            ]),
          ),
        ]),
      ),
    );
  }
}

class _GenTableCard extends StatelessWidget {
  const _GenTableCard({required this.ctl, required this.t, required this.index, required this.onPresets, required this.onSavePreset});
  final GenerateCtl ctl;
  final GenTable t;
  final int index;
  final VoidCallback onPresets, onSavePreset;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = ctl;
    return Card(
      key: ValueKey('gen-table-${t.name}'),
      margin: const EdgeInsets.symmetric(vertical: 4),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(4, 4, 10, 4),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            Checkbox(value: t.picked, onChanged: (v) {
              t.picked = v ?? false;
              c.changed();
            }),
            Expanded(
              child: Text('${index + 1}. ${t.name}', style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13, fontWeight: FontWeight.w600, color: t.blocked.isNotEmpty ? nx.bad : nx.text), overflow: TextOverflow.ellipsis),
            ),
            const Gap.h(6),
            SizedBox(
              width: 84,
              child: TextField(
                key: ValueKey('gen-rows-${t.name}'),
                controller: t.rows,
                keyboardType: TextInputType.number,
                onChanged: (_) => c.changed(),
                style: const TextStyle(fontSize: 13),
                decoration: InputDecoration(isDense: true, labelText: 'Rows', hintText: '${c.rowsValue}'),
              ),
            ),
          ]),
          Padding(
            padding: const EdgeInsets.only(left: 8),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              if (t.deferred.isNotEmpty) Text('Second pass: ${t.deferred}', style: TextStyle(fontSize: 12, color: nx.warn)),
              if (t.blocked.isNotEmpty) Text('Cannot fill: ${t.blocked}', style: TextStyle(fontSize: 12, color: nx.bad)),
              Wrap(spacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                if (c.useAi && (t.suitsAi || t.ai))
                  Check('AI', t.ai, (v) {
                    t.ai = v;
                    c.changed();
                  }, key: ValueKey('gen-tai-${t.name}')),
                TextButton.icon(
                  key: ValueKey('gen-cols-${t.name}'),
                  onPressed: () {
                    t.open = !t.open;
                    c.changed(estimateToo: false);
                  },
                  icon: Icon(t.open ? Icons.expand_less : Icons.tune, size: 18),
                  label: Text('Columns (${t.cols.length})${t.cols.any((x) => x.changed) ? ' *' : ''}'),
                ),
                TextButton.icon(key: ValueKey('gen-preview-${t.name}'), onPressed: () => c.previewTable(t), icon: const Icon(Icons.visibility_outlined, size: 18), label: const Text('Preview')),
              ]),
              if (t.open) ...[
                Buttons([
                  OutlinedButton(onPressed: onSavePreset, child: const Text('Save as table preset…')),
                  OutlinedButton(key: ValueKey('gen-tpresets-${t.name}'), onPressed: onPresets, child: const Text('Apply a table preset…')),
                ]),
                const Note('Settings: integer 1..100 · decimal 0..1000 2 · date 2020-01-01..2026-12-31 · list red:5|green:3|blue · regex [A-Z]{3}-\\d{4} · template {first_name|lower}.{last_name|lower}@example.com ({#} = row number; filters lower upper ascii slug initial digits) · sequence 1 · npwp 15 or 16 · gender L|P'),
                for (final n in t.notes) Note(n),
                for (final col in t.cols) _ColEditor(ctl: c, col: col, table: t.name),
              ],
            ]),
          ),
        ]),
      ),
    );
  }
}

class _ColEditor extends StatelessWidget {
  const _ColEditor({required this.ctl, required this.col, required this.table});
  final GenerateCtl ctl;
  final GenCol col;
  final String table;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = ctl;
    final kinds = {...c.kinds, col.guessKind, col.kind}.where((k) => k.isNotEmpty).toList();
    return Container(
      key: ValueKey('gen-col-$table.${col.name}'),
      margin: const EdgeInsets.symmetric(vertical: 4),
      padding: const EdgeInsets.fromLTRB(10, 8, 10, 0),
      decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('${col.name} (${col.type})', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, fontWeight: FontWeight.w600)),
        if (col.parents > 0) Text('foreign key: ${plural(col.parents, 'parent value')} read', style: TextStyle(fontSize: 12, color: nx.muted)),
        const Gap(8),
        Pick<String>(label: 'Generator', value: col.kind, items: [for (final k in kinds) (k, k)], onChanged: (v) {
          col.kind = v;
          c.changed();
        }),
        Field('Settings', col.params, mono: true, enabled: !col.fromParent, onChanged: (_) => c.changed(estimateToo: false)),
        Wrap(spacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
          if (col.nullable)
            SizedBox(width: 96, child: Field('NULL %', col.nulls, number: true, onChanged: (_) => c.changed(estimateToo: false)))
          else
            Padding(padding: const EdgeInsets.only(bottom: 10), child: Text('NOT NULL', style: TextStyle(fontSize: 12, color: nx.muted))),
          Check('Unique', col.unique, (v) {
            col.unique = v;
            c.changed(estimateToo: false);
          }),
          if (col.suitsAi || col.ai)
            Check('AI', col.ai, (v) {
              col.ai = v;
              c.changed();
            }, key: ValueKey('gen-cai-$table.${col.name}')),
        ]),
      ]),
    );
  }
}

class _Summary extends StatelessWidget {
  const _Summary({required this.s});
  final Map<String, dynamic> s;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final tables = asList(s['tables']).map(asMap).toList();
    final failed = (s['failed'] as num?)?.toInt() ?? 0;
    final ai = (s['aiRequests'] as num?)?.toInt() ?? 0;
    final filled = tables.where((t) => ((t['inserted'] as num?) ?? 0) > 0).length;
    return Card(
      key: const ValueKey('gen-summary'),
      margin: const EdgeInsets.symmetric(vertical: 6),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          const Text('Summary', style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600)),
          const Gap(4),
          Text(
            '${fmtCount(s['inserted'] as num?)} rows in ${plural(filled, 'table')}${failed > 0 ? ', $failed failed' : ''}${ai > 0 ? ', ${plural(ai, 'AI request')}' : ''}${s['stopped'] == true ? ' (stopped)' : ''} · ${fmtMs(s['ms'] as num?)}',
            style: TextStyle(color: failed > 0 ? nx.bad : nx.good, fontWeight: FontWeight.w600),
          ),
          for (final b in asList(s['blocked'])) Note('Cannot fill: ${b is Map ? '${b['table'] ?? ''} ${b['reason'] ?? ''}' : b}', error: true),
          const Gap(6),
          for (final t in tables) _line(context, t),
        ]),
      ),
    );
  }

  Widget _line(BuildContext context, Map<String, dynamic> t) {
    final nx = Nx.of(context);
    final state = t['skipped'] == true ? 'skipped' : t['ok'] == true ? 'ok' : 'failed';
    final color = state == 'ok' ? nx.good : state == 'skipped' ? nx.muted : nx.bad;
    final extra = [
      if (((t['updated'] as num?) ?? 0) > 0) '${fmtCount(t['updated'] as num?)} foreign keys filled in the second pass',
      if (((t['aiRequests'] as num?) ?? 0) > 0) 'AI: ${plural((t['aiRequests'] as num).toInt(), 'request')}, ${fmtCount(t['aiValues'] as num?)} values (${fmtCount(t['aiInvalid'] as num?)} did not fit)',
      if (_s(t['message']).isNotEmpty) _s(t['message']),
      ...asList(t['notes']).map((n) => '$n'),
    ];
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          Expanded(child: Text('${t['name']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5), overflow: TextOverflow.ellipsis)),
          const Gap.h(6),
          StatusChip(state, color: color),
        ]),
        Text('${fmtCount(t['inserted'] as num?)} of ${fmtCount(t['wanted'] as num?)} rows · ${fmtMs(t['ms'] as num?)}', style: TextStyle(fontSize: 12.5, color: nx.text2)),
        for (final e in extra) Text(e, style: TextStyle(fontSize: 12, color: state == 'failed' && e == _s(t['message']) ? nx.bad : nx.muted)),
      ]),
    );
  }
}

class _Preview extends StatelessWidget {
  const _Preview({required this.ctl});
  final GenerateCtl ctl;
  @override
  Widget build(BuildContext context) {
    final p = ctl.preview!;
    return Card(
      key: const ValueKey('gen-preview'),
      margin: const EdgeInsets.symmetric(vertical: 6),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text('Preview of ${p['table']}', style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600)),
          if (ctl.previewing) const Padding(padding: EdgeInsets.all(16), child: Center(child: CircularProgressIndicator())),
          if (p['error'] != null) Note('${p['error']}', error: true),
          if (p['columns'] != null) ...[
            const Note('20 rows of its rules (the AI columns show the generator\'s fallback).'),
            TextTable(
              columns: asList(p['columns']).map((x) => '$x').toList(),
              rows: [for (final r in asList(p['rows']).map(asList)) [for (final v in r) v == null ? 'NULL' : fullText(v)]],
            ),
          ],
        ]),
      ),
    );
  }
}

