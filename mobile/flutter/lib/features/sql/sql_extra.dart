// What the SQL menu has beyond the editor and the tables (web/js/sql-extra.js, sql-er.js, sql-bulk.js): transfers
// and compares between connections, migrations, fake data, the ER diagram (a list or a diagram to arrange), several
// tables truncated / dropped at once, saved queries with parameters, charts of a result, the query builder and the AI
// helper.
import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'dev_shared.dart';
import 'sql_grid.dart';
import 'sql_model.dart';
import 'sql_open.dart';
import 'sql_tools.dart';

// ---------------------------------------------------------------- a connection, database and schema to pick

class Place {
  Place({required this.conn, this.db, this.schema});
  String conn;
  String? db, schema;
  Map<String, dynamic> toJson() => {'conn': conn, 'db': ?db, 'schema': ?schema};
}

class PlacePicker extends StatefulWidget {
  const PlacePicker({super.key, required this.label, required this.m, required this.place, this.onChanged});
  final String label;
  final SqlModel m;
  final Place place;
  final VoidCallback? onChanged;
  @override
  State<PlacePicker> createState() => _PlacePickerState();
}

class _PlacePickerState extends State<PlacePicker> {
  List<String> _dbs = [];
  List<String> _schemas = [];
  Place get p => widget.place;
  SqlModel get m => widget.m;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    final meta = m.isConnected(p.conn) ? m.meta(p.conn) : null;
    if (meta == null) {
      if (m.isConnected(p.conn)) await m.loadMeta(p.conn);
    }
    final mt = m.meta(p.conn);
    if (mt != null && mt['hasDatabases'] == true) {
      try {
        _dbs = (await m.loadDatabases(p.conn)).map((d) => '${d['name']}').toList();
        p.db ??= '${mt['defaultDb'] ?? ''}'.isNotEmpty ? '${mt['defaultDb']}' : _dbs.firstOrNull;
      } catch (_) {}
    } else {
      _dbs = [];
    }
    if (mt != null && mt['hasSchemas'] == true) {
      try {
        _schemas = asList(await m.api.get('${m.base(p.conn)}/schemas', query: m.q({'db': p.db}))).map((s) => '${asMap(s)['name']}').toList();
        p.schema ??= _schemas.contains(mt['defaultSchema']) ? '${mt['defaultSchema']}' : _schemas.firstOrNull;
      } catch (_) {}
    } else {
      _schemas = [];
    }
    if (mounted) setState(() {});
    widget.onChanged?.call();
  }

  @override
  Widget build(BuildContext context) {
    final connected = m.isConnected(p.conn);
    final mt = connected ? m.meta(p.conn) : null;
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 4),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 4),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text(widget.label, style: const TextStyle(fontWeight: FontWeight.w600)),
          const Gap(8),
          Pick<String>(label: 'Connection', value: p.conn, items: [for (final c in m.connections) ('${c['id']}', '${c['name']}${m.isConnected('${c['id']}') ? '  ●' : ''}')], onChanged: (v) {
            p.conn = v;
            p.db = null;
            p.schema = null;
            _load();
          }),
          if (mt?['hasDatabases'] == true) Pick<String>(label: 'Database', value: p.db ?? '', items: [for (final d in _dbs) (d, d)], onChanged: (v) {
            p.db = v;
            p.schema = null;
            _load();
          }),
          if (mt?['hasSchemas'] == true) Pick<String>(label: 'Schema', value: p.schema ?? '', items: [for (final s in _schemas) (s, s)], onChanged: (v) {
            setState(() => p.schema = v);
            widget.onChanged?.call();
          }),
          if (!connected && p.conn.isNotEmpty)
            Buttons([
              FilledButton(
                onPressed: () async {
                  if (await m.connect(context, p.conn)) _load();
                },
                child: const Text('Connect'),
              ),
            ]),
        ]),
      ),
    );
  }
}

Future<List<String>> placeTables(SqlModel m, Place p) async {
  if (!m.isConnected(p.conn)) return [];
  final o = asMap(await m.api.get('${m.base(p.conn)}/objects', query: m.q({'db': p.db, 'schema': p.schema})));
  return asList(o['tables']).map((t) => '${asMap(t)['name']}').toList();
}

String _otherConn(SqlModel m, String? not) => '${(m.connections.where((c) => c['id'] != not).firstOrNull ?? m.connections.firstOrNull)?['id'] ?? ''}';

// ---------------------------------------------------------------- transfer

const _modes = [('create', 'Create tables (stop if one exists)'), ('replace', 'Replace (drop and create)'), ('append', 'Append to existing tables'), ('upsert', 'Upsert by key (insert or update)'), ('truncate', 'Truncate the target first')];

class TransferDoc extends ToolDoc {
  TransferDoc(SqlModel m, {required super.connId, String? db, String? schema}) : super('transfer') {
    src = Place(conn: connId!, db: db, schema: schema);
    dst = Place(conn: _otherConn(m, connId));
  }
  late Place src, dst;
  String mode = 'create';
  final batch = TextEditingController(text: '500');
  bool data = true, fks = true, stop = true, resume = true;
  final Map<String, bool> picked = {};
  final Map<String, TextEditingController> targets = {};
  List<String>? tables;
  @override
  String get title => 'Transfer';
  @override
  IconData get icon => Icons.compare_arrows;
  @override
  Widget build(BuildContext context, SqlModel m) => _Transfer(doc: this, m: m);
}

class _Transfer extends StatefulWidget {
  const _Transfer({required this.doc, required this.m});
  final TransferDoc doc;
  final SqlModel m;
  @override
  State<_Transfer> createState() => _TransferState();
}

class _TransferState extends State<_Transfer> {
  late final WorkController _work = WorkController(widget.m);
  bool _busy = false;
  TransferDoc get d => widget.doc;
  SqlModel get m => widget.m;

  @override
  void dispose() {
    _work.dispose();
    super.dispose();
  }

  Future<void> _tables() async {
    try {
      final names = await placeTables(m, d.src);
      d.tables = names;
      for (final n in names) {
        d.picked.putIfAbsent(n, () => true);
        d.targets.putIfAbsent(n, () => TextEditingController(text: n));
      }
    } catch (_) {
      d.tables = [];
    }
    if (mounted) setState(() {});
  }

  Map<String, dynamic> _config() => {
        'source': d.src.toJson(),
        'target': d.dst.toJson(),
        'tables': [for (final n in d.tables ?? const <String>[]) if (d.picked[n] == true) {'source': n, 'target': d.targets[n]!.text.trim().isEmpty ? n : d.targets[n]!.text.trim()}],
        'mode': d.mode,
        'batch': int.tryParse(d.batch.text) ?? 500,
        'data': d.data,
        'foreignKeys': d.fks,
        'stopOnError': d.stop,
        'resume': d.resume,
      };

  Future<void> _start() async {
    final cfg = _config();
    if (asList(cfg['tables']).isEmpty) {
      toast(context, 'Pick at least one table.', error: true);
      return;
    }
    if (!m.isConnected(d.dst.conn) && !await m.connect(context, d.dst.conn)) return;
    final target = m.conn(d.dst.conn);
    if (!mounted) return;
    if (target?['env'] == 'prod' && !await confirm(context, 'Transfer', message: 'Write ${asList(cfg['tables']).length} table(s) into ${target?['name']}, a production connection?', ok: 'Transfer', danger: true)) return;
    setState(() => _busy = true);
    try {
      final r = asMap(await _work.run(() => req(m.api, 'POST', '/api/sql/transfer', body: cfg)));
      if (mounted) toast(context, 'Transferred ${asList(r['tables']).length} table(s)');
      m.structureChanged(d.dst.conn);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    final names = d.tables;
    return ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
      const Note("Copy tables between any two connections, with the types mapped to the target's."),
      PlacePicker(label: 'From', m: m, place: d.src, onChanged: _tables),
      PlacePicker(label: 'To', m: m, place: d.dst),
      const Heading('Tables'),
      if (names == null) const Note('Pick a connected source.'),
      if (names != null && names.isEmpty) const Note('No tables there (connect the source to list its tables).'),
      if (names != null && names.isNotEmpty) ...[
        Check('All ${names.length} tables', names.every((n) => d.picked[n] == true), (v) => setState(() {
              for (final n in names) {
                d.picked[n] = v;
              }
            })),
        for (final n in names)
          Row(children: [
            Checkbox(value: d.picked[n] == true, onChanged: (v) => setState(() => d.picked[n] = v ?? false)),
            Expanded(child: Text(n, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5), overflow: TextOverflow.ellipsis)),
            const Gap.h(6),
            SizedBox(width: 150, child: TextField(controller: d.targets[n], style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5), decoration: const InputDecoration(isDense: true, hintText: 'target name'))),
          ]),
      ],
      const Gap(10),
      Pick<String>(label: 'Target tables', value: d.mode, items: _modes, onChanged: (v) => setState(() => d.mode = v)),
      Field('Rows per batch', d.batch, number: true),
      Check('Copy the rows (off: structure only)', d.data, (v) => setState(() => d.data = v)),
      Check('Foreign keys between the copied tables', d.fks, (v) => setState(() => d.fks = v)),
      Check('Stop at the first error', d.stop, (v) => setState(() => d.stop = v)),
      Check('Continue an interrupted transfer', d.resume, (v) => setState(() => d.resume = v)),
      Buttons([
        FilledButton(onPressed: _busy ? null : _start, child: const Text('Start transfer')),
        OutlinedButton(onPressed: () => saveAsTask(context, m, 'transfer', d.src.conn, _config(), 'Transfer to ${m.connName(d.dst.conn)}'), child: const Text('Save as task…')),
      ]),
      WorkView(c: _work),
    ]);
  }
}

// ---------------------------------------------------------------- compare

class CompareDoc extends ToolDoc {
  CompareDoc(SqlModel m, {required super.connId, String? db, String? schema}) : super('compare') {
    src = Place(conn: connId!, db: db, schema: schema);
    dst = Place(conn: _otherConn(m, connId));
  }
  late Place src, dst;
  String mode = 'schema';
  bool same = false, drops = false, ins = true, upd = true, del = false;
  String table = '';
  final targetTable = TextEditingController();
  final maxRows = TextEditingController(text: '0');
  String? work;
  Map<String, dynamic>? result;
  List<bool> ticked = [];
  List<String> tables = [];
  @override
  String get title => 'Compare';
  @override
  IconData get icon => Icons.difference_outlined;
  @override
  Widget build(BuildContext context, SqlModel m) => _Compare(doc: this, m: m);
}

class _Compare extends StatefulWidget {
  const _Compare({required this.doc, required this.m});
  final CompareDoc doc;
  final SqlModel m;
  @override
  State<_Compare> createState() => _CompareState();
}

class _CompareState extends State<_Compare> {
  late final WorkController _work = WorkController(widget.m);
  late final WorkController _apply = WorkController(widget.m);
  bool _busy = false;
  CompareDoc get d => widget.doc;
  SqlModel get m => widget.m;

  @override
  void dispose() {
    _work.dispose();
    _apply.dispose();
    super.dispose();
  }

  Map<String, dynamic> _opts() => {'same': d.same, 'drops': d.drops, 'table': d.table, 'targetTable': d.targetTable.text.trim(), 'maxRows': int.tryParse(d.maxRows.text) ?? 0, 'insert': d.ins, 'update': d.upd, 'delete': d.del};

  Future<void> _loadTables() async {
    try {
      d.tables = await placeTables(m, d.src);
      if (!d.tables.contains(d.table)) d.table = d.tables.firstOrNull ?? '';
    } catch (_) {}
    if (mounted) setState(() {});
  }

  Future<void> _compare() async {
    for (final p in [d.src, d.dst]) {
      if (!m.isConnected(p.conn) && !await m.connect(context, p.conn)) return;
    }
    setState(() {
      _busy = true;
      d.result = null;
    });
    try {
      String? id;
      final r = asMap(await _work.run(() async {
        final x = asMap(await req(m.api, 'POST', '/api/sql/compare/${d.mode}', body: {'source': d.src.toJson(), 'target': d.dst.toJson(), ..._opts()}));
        id = '${x['id']}';
        return x;
      }));
      d.work = id;
      d.result = r;
      d.ticked = asList(r['ticked']).map((x) => x == true).toList();
      _work.clear();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() => _busy = false);
  }

  Future<void> _rescript() async {
    try {
      final r = asMap(await req(m.api, 'POST', '/api/sql/compare/script', body: {'work': d.work, if (d.mode == 'schema') 'ticked': d.ticked, ..._opts()}));
      setState(() => d.result = {...?d.result, 'script': r['script']});
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _act(String a) async {
    final script = '${d.result?['script'] ?? ''}';
    switch (a) {
      case 'copy':
        copyText(context, script);
      case 'editor':
        m.openScript(text: '$script\n', connId: d.dst.conn, db: d.dst.db, title: 'Sync script');
      case 'migration':
        final desc = TextEditingController();
        final done = await formSheet<Map<String, dynamic>>(
          context,
          title: 'Save as migration',
          ok: 'Save',
          fields: (ctx, set) => [Field('Description', desc, hint: 'add orders table'), const Note('Saved as the next numbered file (V###__description.sql) in the migrations folder of the target connection.')],
          submit: (ctx) async => asMap(await req(m.api, 'POST', '/api/sql/migrations/save', body: {'place': d.dst.toJson(), 'description': desc.text, 'script': script})),
        );
        if (done != null && mounted) toast(context, 'Saved ${done['file']}');
      case 'run':
        if (script.trim().isEmpty) {
          toast(context, 'The script is empty.', error: true);
          return;
        }
        final c = m.conn(d.dst.conn);
        if (!await confirm(context, 'Run the script', message: 'Run the script on ${c?['name']}${c?['env'] == 'prod' ? ', a PRODUCTION connection' : ''}?', ok: 'Run', danger: true)) return;
        try {
          await _apply.run(() => req(m.api, 'POST', '/api/sql/compare/apply', body: {'target': d.dst.toJson(), 'script': script, 'data': d.mode == 'data'}));
          if (mounted) toast(context, 'The script ran');
          m.structureChanged(d.dst.conn);
        } catch (e) {
          if (mounted) toast(context, '$e', error: true);
        }
    }
  }

  Widget _result() {
    final nx = Nx.of(context);
    final r = d.result!;
    final script = Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      const Heading('Script for the target'),
      MonoBlock('${r['script'] ?? ''}'.isEmpty ? '-- nothing to change' : '${r['script']}', maxHeight: 320),
      Buttons([
        TextButton(onPressed: () => _act('copy'), child: const Text('Copy')),
        TextButton(onPressed: () => _act('editor'), child: const Text('Open in SQL editor')),
        TextButton(onPressed: () => _act('migration'), child: const Text('Save as migration…')),
        FilledButton(style: FilledButton.styleFrom(backgroundColor: nx.bad), onPressed: () => _act('run'), child: const Text('Run on the target…')),
      ]),
      WorkView(c: _apply),
    ]);
    if (d.mode == 'schema') {
      final items = asList(r['items']).map(asMap).toList();
      final diffs = items.where((i) => i['parent'] == null && i['status'] != 'same').length;
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        for (final n in asList(r['notes'])) Note('$n'),
        Heading('Differences ($diffs)'),
        if (items.isEmpty) const Note('The structures are the same.'),
        for (var i = 0; i < items.length; i++)
          Padding(
            padding: EdgeInsets.only(left: items[i]['parent'] != null ? 24 : 0),
            child: Card(
              margin: const EdgeInsets.symmetric(vertical: 3),
              child: Padding(
                padding: const EdgeInsets.fromLTRB(4, 6, 10, 6),
                child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  if (items[i]['parent'] == null && items[i]['status'] != 'same')
                    Checkbox(
                      value: i < d.ticked.length && d.ticked[i],
                      onChanged: (v) {
                        while (d.ticked.length <= i) {
                          d.ticked.add(false);
                        }
                        setState(() => d.ticked[i] = v ?? false);
                        _rescript();
                      },
                    )
                  else
                    const SizedBox(width: 40),
                  Expanded(
                    child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      Text('${items[i]['mark']} ${items[i]['kind']} ${items[i]['name']}', style: const TextStyle(fontWeight: FontWeight.w600)),
                      Text('${items[i]['status']}', style: TextStyle(fontSize: 12, color: '${items[i]['status']}'.contains('only') ? nx.warn : '${items[i]['status']}' == 'same' ? nx.muted : nx.accent2)),
                      if ('${items[i]['detail'] ?? ''}'.isNotEmpty) Text('${items[i]['detail']}', style: TextStyle(fontSize: 12, color: nx.muted)),
                      if ('${items[i]['source'] ?? ''}'.isNotEmpty) Text('source: ${items[i]['source']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 11)),
                      if ('${items[i]['target'] ?? ''}'.isNotEmpty) Text('target: ${items[i]['target']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 11)),
                    ]),
                  ),
                ]),
              ),
            ),
          ),
        script,
      ]);
    }
    final st = asMap(r['stats']);
    final cols = asList(r['columns']).map(asMap).toList();
    final key = asList(r['key']).map((x) => (x as num).toInt()).toList();
    final diffs = asList(r['diffs']).map(asMap).toList();
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Wrap(spacing: 8, runSpacing: 8, children: [
        for (final t in [('Same', 'same'), ('Different', 'different'), ('Only in source', 'onlySource'), ('Only in target', 'onlyTarget'), ('Read (source)', 'readSource'), ('Read (target)', 'readTarget')]) Tile(t.$1, fmtCount(st[t.$2] as num?)),
      ]),
      if (r['partial'] == true) const Note('The compare stopped before the end: the counts are partial.', warn: true),
      if (r['capped'] == true) const Note('More differences than kept: the script holds the first ones.', warn: true),
      Wrap(children: [
        IntrinsicWidth(child: Check('INSERT missing rows', d.ins, (v) {
          setState(() => d.ins = v);
          _rescript();
        })),
        IntrinsicWidth(child: Check('UPDATE changed rows', d.upd, (v) {
          setState(() => d.upd = v);
          _rescript();
        })),
        IntrinsicWidth(child: Check('DELETE rows only the target has', d.del, (v) {
          setState(() => d.del = v);
          _rescript();
        })),
      ]),
      if (diffs.isEmpty) const Note('No rows differ.'),
      if (diffs.isNotEmpty) ...[
        const Heading('First differences'),
        TextTable(columns: ['', for (final c in cols) '${c['source']}'], rows: [
          for (final x in diffs)
            if (x['kind'] == 'update')
              () {
                final at = {for (final c in asList(x['cells']).map(asMap)) (c['column'] as num).toInt(): c};
                var k = 0;
                return [
                  '≠',
                  for (var i = 0; i < cols.length; i++) at.containsKey(i) ? '${fullText(at[i]!['target'])} → ${fullText(at[i]!['source'])}' : key.contains(i) ? fullText(asList(x['key']).length > k ? asList(x['key'])[k++] : null) : '=',
                ];
              }()
            else
              [x['kind'] == 'insert' ? '+' : '−', for (final v in asList(x['row'])) fullText(v)],
        ]),
      ],
      script,
    ]);
  }

  @override
  Widget build(BuildContext context) {
    return ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
      Segments<String>(value: d.mode, items: const [('schema', 'Structure'), ('data', 'Rows of a table')], onChanged: (v) => setState(() {
            d.mode = v;
            d.result = null;
          })),
      const Note('The script makes the target like the source.'),
      PlacePicker(label: 'Source', m: m, place: d.src, onChanged: _loadTables),
      PlacePicker(label: 'Target', m: m, place: d.dst),
      if (d.mode == 'schema') ...[
        Check('List identical items too', d.same, (v) => setState(() => d.same = v)),
        Check('Tick what only the target has (drops)', d.drops, (v) => setState(() => d.drops = v)),
      ] else ...[
        Pick<String>(label: 'Table', value: d.table, items: [for (final t in d.tables) (t, t)], onChanged: (v) => setState(() => d.table = v)),
        Field('Target table (empty: the same name)', d.targetTable, mono: true),
        Field('At most rows (0: all)', d.maxRows, number: true),
      ],
      Buttons([
        FilledButton(onPressed: _busy ? null : _compare, child: const Text('Compare')),
        OutlinedButton(onPressed: () => saveAsTask(context, m, 'compare', d.src.conn, {'mode': d.mode, 'source': d.src.toJson(), 'target': d.dst.toJson(), ..._opts(), 'apply': false}, 'Compare with ${m.connName(d.dst.conn)}'), child: const Text('Save as task…')),
      ]),
      WorkView(c: _work),
      if (d.result != null) _result(),
    ]);
  }
}

// ---------------------------------------------------------------- migrations

class MigrationsDoc extends ToolDoc {
  MigrationsDoc({required super.connId, String? db, String? schema}) : super('migrations') {
    place = Place(conn: connId!, db: db, schema: schema);
  }
  late Place place;
  @override
  String get title => 'Migrations';
  @override
  IconData get icon => Icons.history_edu;
  @override
  Widget build(BuildContext context, SqlModel m) => _Migrations(doc: this, m: m);
}

class _Migrations extends StatefulWidget {
  const _Migrations({required this.doc, required this.m});
  final MigrationsDoc doc;
  final SqlModel m;
  @override
  State<_Migrations> createState() => _MigrationsState();
}

class _MigrationsState extends State<_Migrations> {
  late final WorkController _work = WorkController(widget.m);
  Map<String, dynamic>? _o;
  String? _error;
  SqlModel get m => widget.m;
  Place get p => widget.doc.place;

  @override
  void dispose() {
    _work.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final o = asMap(await req(m.api, 'POST', '/api/sql/migrations', body: {'place': p.toJson()}));
      if (mounted) {
        setState(() {
          _o = o;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _new() async {
    final desc = TextEditingController();
    final script = TextEditingController();
    final done = await formSheet<Map<String, dynamic>>(
      context,
      title: 'New migration',
      ok: 'Save',
      fields: (ctx, set) => [Field('Description', desc), MonoField(controller: script, label: 'Script', minLines: 8, maxLines: 24)],
      submit: (ctx) async => asMap(await req(m.api, 'POST', '/api/sql/migrations/save', body: {'place': p.toJson(), 'description': desc.text, 'script': script.text})),
    );
    if (done != null) _load();
  }

  Future<void> _apply() async {
    final n = asList(_o?['pending']).length;
    if (!await confirm(context, 'Apply migrations', message: 'Run $n migration(s) on ${m.connName(p.conn)}?', ok: 'Apply')) return;
    try {
      await _work.run(() => req(m.api, 'POST', '/api/sql/migrations/apply', body: {'place': p.toJson()}));
      m.structureChanged(p.conn);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    _load();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final o = _o;
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
        Row(children: [
          const Expanded(child: Note('Numbered scripts (V001__name.sql) and the history table neximus_schema_history.')),
          IconButton(tooltip: 'New migration', onPressed: _new, icon: const Icon(Icons.add)),
          IconButton(tooltip: 'Refresh', onPressed: _load, icon: const Icon(Icons.refresh)),
        ]),
        PlacePicker(label: 'Database', m: m, place: p, onChanged: _load),
        if (_error != null) Note(_error!, error: true),
        if (o != null) ...[
          Note('Folder on the server: ${o['folder']}${o['connected'] == true ? (o['hasTable'] == true ? '' : ' · nothing applied yet (the history table is made on the first apply)') : ' · connect to see what is applied'}'),
          if (asList(o['mismatches']).isNotEmpty) Note('Changed after they were applied: ${asList(o['mismatches']).map((x) => 'V${asMap(x)['version']}').join(', ')}', error: true),
          if (asList(o['missing']).isNotEmpty) Note('Applied but missing in the folder: ${asList(o['missing']).join(', ')}', warn: true),
          if (asList(o['outOfOrder']).isNotEmpty) Note('Older than the last applied one: ${asList(o['outOfOrder']).join(', ')}', warn: true),
          for (final a in asList(o['applied']).map(asMap))
            ListTile(dense: true, contentPadding: EdgeInsets.zero, title: Text('V${a['version']} ${a['description']}'), subtitle: Text('${a['success'] == true ? 'applied' : 'failed'} ${a['appliedAt'] ?? ''}', style: TextStyle(color: a['success'] == true ? nx.good : nx.bad))),
          for (final x in asList(o['pending']).map(asMap))
            ListTile(dense: true, contentPadding: EdgeInsets.zero, title: Text('V${x['version']} ${x['description']}'), subtitle: Text('pending · ${x['file']}', style: TextStyle(color: nx.warn), maxLines: 2, overflow: TextOverflow.ellipsis)),
          if (asList(o['applied']).isEmpty && asList(o['pending']).isEmpty) const Note('No migrations yet. Save one from a compare, or make a new one.'),
          Buttons([FilledButton(onPressed: asList(o['pending']).isNotEmpty && o['connected'] == true ? _apply : null, child: Text('Apply ${asList(o['pending']).length} pending'))]),
        ],
        WorkView(c: _work),
      ]),
    );
  }
}

// ---------------------------------------------------------------- fake data

class FakeDoc extends ToolDoc {
  FakeDoc({required super.connId, required this.ctx}) : super('fake');
  final Map<String, dynamic> ctx;
  Map<String, dynamic>? plan;
  final Map<String, ({String kind, TextEditingController params, TextEditingController nulls})> cols = {};
  final count = TextEditingController(text: '1000');
  final batch = TextEditingController(text: '500');
  final seed = TextEditingController(text: '${math.Random().nextInt(999999)}');
  @override
  String get title => 'Fake ${ctx['name']}';
  @override
  IconData get icon => Icons.auto_awesome;
  bool matches(String c, Map<String, dynamic> x) => connId == c && ctx['name'] == x['name'] && (ctx['db'] ?? '') == (x['db'] ?? '') && (ctx['schema'] ?? '') == (x['schema'] ?? '');
  @override
  Widget build(BuildContext context, SqlModel m) => _Fake(doc: this, m: m);
}

class _Fake extends StatefulWidget {
  const _Fake({required this.doc, required this.m});
  final FakeDoc doc;
  final SqlModel m;
  @override
  State<_Fake> createState() => _FakeState();
}

class _FakeState extends State<_Fake> {
  late final WorkController _work = WorkController(widget.m);
  Map<String, dynamic>? _preview;
  String? _error;
  FakeDoc get d => widget.doc;
  SqlModel get m => widget.m;
  final Map<String, String> _kinds = {};

  @override
  void initState() {
    super.initState();
    if (d.plan == null) _load();
  }

  @override
  void dispose() {
    _work.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      d.plan = asMap(await req(m.api, 'POST', '${m.base(d.connId!)}/fake/plan', body: d.ctx));
      for (final c in asList(d.plan!['columns']).map(asMap)) {
        d.cols['${c['name']}'] = (kind: '${c['kind']}', params: TextEditingController(text: '${c['params'] ?? ''}'), nulls: TextEditingController(text: '${(((c['nulls'] as num?) ?? 0) * 100).round()}'));
      }
      if (mounted) setState(() => _error = null);
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Map<String, dynamic> _body() => {
        ...d.ctx,
        'columns': [
          for (final e in d.cols.entries) {'name': e.key, 'kind': _kinds[e.key] ?? e.value.kind, 'params': e.value.params.text, 'nulls': (num.tryParse(e.value.nulls.text) ?? 0) / 100},
        ],
        'count': int.tryParse(d.count.text) ?? 0,
        'batch': int.tryParse(d.batch.text) ?? 500,
        'seed': int.tryParse(d.seed.text),
      };

  Future<void> _doPreview() async {
    try {
      final r = asMap(await req(m.api, 'POST', '${m.base(d.connId!)}/fake/preview', body: {..._body(), 'count': 20}));
      setState(() => _preview = r);
    } catch (e) {
      setState(() => _preview = {'error': '$e'});
    }
  }

  Future<void> _insert() async {
    final body = _body();
    final c = m.conn(d.connId);
    if (!await confirm(context, 'Fake data', message: 'Insert ${fmtCount(body['count'] as num)} generated rows into ${d.ctx['name']}${c?['env'] == 'prod' ? ' on a PRODUCTION connection' : ''}?', ok: 'Insert', danger: c?['env'] == 'prod')) return;
    try {
      final r = asMap(await _work.run(() => req(m.api, 'POST', '${m.base(d.connId!)}/fake/insert', body: body)));
      if (mounted) toast(context, '${fmtCount(r['inserted'] as num?)} fake rows inserted');
      m.structureChanged(d.connId!);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final p = d.plan;
    if (_error != null) return ErrorView(error: _error!, onRetry: _load);
    if (p == null) return const LoadingView();
    final kinds = asList(p['kinds']).map((k) => '$k').toList();
    final pv = _preview;
    return ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
      Text('Fake data for ${d.ctx['name']} · ${m.connName(d.connId)}', style: const TextStyle(fontWeight: FontWeight.w600)),
      for (final n in asList(p['notes'])) Note('$n'),
      for (final c in asList(p['columns']).map(asMap))
        Card(
          margin: const EdgeInsets.symmetric(vertical: 4),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Text('${c['name']}  ·  ${c['type']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, fontWeight: FontWeight.w600)),
              const Gap(6),
              Pick<String>(label: 'Filled with', value: _kinds['${c['name']}'] ?? d.cols['${c['name']}']!.kind, items: [for (final k in {...kinds, d.cols['${c['name']}']!.kind}) (k, k)], onChanged: (v) => setState(() => _kinds['${c['name']}'] = v)),
              Field('Settings', d.cols['${c['name']}']!.params, mono: true, enabled: c['kind'] != 'foreign key'),
              if (c['nullable'] == true) Field('NULLs %', d.cols['${c['name']}']!.nulls, number: true),
            ]),
          ),
        ),
      Wrap(spacing: 8, children: [
        SizedBox(width: 120, child: Field('Rows', d.count, number: true)),
        SizedBox(width: 120, child: Field('Rows per batch', d.batch, number: true)),
        SizedBox(width: 120, child: Field('Seed', d.seed, number: true)),
      ]),
      Buttons([
        OutlinedButton(onPressed: _doPreview, child: const Text('Preview')),
        FilledButton(onPressed: m.conn(d.connId)?['readOnly'] == true ? null : _insert, child: const Text('Insert rows')),
      ]),
      if (pv != null && pv['error'] != null) Note('${pv['error']}', error: true),
      if (pv != null && pv['error'] == null)
        TextTable(columns: asList(pv['columns']).map((c) => '$c').toList(), rows: [for (final r in asList(pv['rows']).map(asList)) [for (final v in r) v == null ? 'NULL' : (fullText(v).length > 80 ? fullText(v).substring(0, 80) : fullText(v))]]),
      WorkView(c: _work),
      if (pv == null) Text('', style: TextStyle(color: nx.muted)),
    ]);
  }
}

// ---------------------------------------------------------------- several tables at once

class TablesDoc extends ToolDoc {
  TablesDoc({required super.connId, required this.ctx}) : super('tables');
  final Map<String, dynamic> ctx;
  final Set<String> ticked = {};
  @override
  String get title => 'Tables of ${ctx['schema'] ?? ctx['db'] ?? 'the database'}';
  @override
  IconData get icon => Icons.checklist;
  bool matches(String c, Map<String, dynamic> x) => connId == c && (ctx['db'] ?? '') == (x['db'] ?? '') && (ctx['schema'] ?? '') == (x['schema'] ?? '');
  @override
  Widget build(BuildContext context, SqlModel m) => _Tables(doc: this, m: m);
}

class _Tables extends StatefulWidget {
  const _Tables({required this.doc, required this.m});
  final TablesDoc doc;
  final SqlModel m;
  @override
  State<_Tables> createState() => _TablesState();
}

class _TablesState extends State<_Tables> {
  TablesDoc get d => widget.doc;
  SqlModel get m => widget.m;
  String _filter = '';

  Future<void> _bulk(String action) async {
    final ids = d.ticked.toList()..sort();
    if (ids.isEmpty) return;
    final what = action == 'table.drop' ? 'Drop' : 'Truncate';
    List<String> statements = [];
    try {
      for (var i = 0; i < ids.length; i += 50) {
        final chunk = ids.sublist(i, math.min(i + 50, ids.length));
        final r = asMap(await req(m.api, 'POST', '${m.base(d.connId!)}/bulk', body: {'action': action, 'ids': chunk, 'ctx': d.ctx, 'preview': true}));
        statements.addAll(asList(r['results']).map(asMap).map((x) => x['ok'] == true ? '${x['detail']}' : '-- ${x['id']}: ${x['error']}'));
      }
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
      return;
    }
    if (!mounted) return;
    final prod = m.conn(d.connId)?['env'] == 'prod';
    if (!await showStatements(context, title: '$what ${plural(ids.length, 'table')}', intro: '${action == 'table.drop' ? 'The tables and everything in them will be gone for good' : 'Every row of these tables is deleted; the tables stay'}${prod ? ' (a production connection)' : ''}.', statements: statements, ok: what, danger: true)) return;
    if (!mounted) return;
    await bulkRunSql(context, title: '$what tables', ids: ids, run: (chunk) async => asList(asMap(await req(m.api, 'POST', '${m.base(d.connId!)}/bulk', body: {'action': action, 'ids': chunk, 'ctx': d.ctx}))['results']));
    d.ticked.clear();
    m.structureChanged(d.connId!);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return AnimatedBuilder(
      animation: m,
      builder: (context, _) {
        if (!m.isConnected(d.connId)) return offline(context, m, d.connId, () => setState(() {}));
        final e = m.objects(d.connId!, d.ctx['db']?.toString(), d.ctx['schema']?.toString());
        if (e.error != null) return ErrorView(error: e.error!);
        if (e.data == null) return const LoadingView();
        final all = asList(asMap(e.data)['tables']).map(asMap).toList();
        final list = all.where((t) => _filter.isEmpty || '${t['name']}'.toLowerCase().contains(_filter)).toList();
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Padding(padding: const EdgeInsets.fromLTRB(12, 8, 12, 0), child: SearchField(hint: 'Filter ${all.length} tables', onChanged: (v) => setState(() => _filter = v.trim().toLowerCase()))),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8),
            child: Row(children: [
              Checkbox(
                value: list.isNotEmpty && list.every((t) => d.ticked.contains('${t['name']}')),
                onChanged: (v) => setState(() => v == true ? d.ticked.addAll(list.map((t) => '${t['name']}')) : d.ticked.removeAll(list.map((t) => '${t['name']}'))),
              ),
              Expanded(child: Text('${d.ticked.length} selected', style: const TextStyle(fontWeight: FontWeight.w600))),
              TextButton(onPressed: d.ticked.isEmpty ? null : () => _bulk('table.truncate'), child: const Text('Truncate…')),
              TextButton(onPressed: d.ticked.isEmpty ? null : () => _bulk('table.drop'), child: Text('Drop…', style: TextStyle(color: d.ticked.isEmpty ? null : nx.bad))),
            ]),
          ),
          Expanded(
            child: ListView.builder(
              itemCount: list.length,
              itemBuilder: (context, i) {
                final t = list[i];
                final n = '${t['name']}';
                return CheckboxListTile(
                  dense: true,
                  value: d.ticked.contains(n),
                  onChanged: (v) => setState(() => v == true ? d.ticked.add(n) : d.ticked.remove(n)),
                  controlAffinity: ListTileControlAffinity.leading,
                  title: Text(n, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13)),
                  subtitle: Text([if (t['rows'] != null) '~${fmtCount(t['rows'] as num)} rows', if (t['size'] != null) humanBytes(t['size'] as num)].join(' · '), style: TextStyle(fontSize: 11.5, color: nx.muted)),
                );
              },
            ),
          ),
        ]);
      },
    );
  }
}

/// Runs a bulk action of the SQL menu in chunks of 10 with a progress dialog; the ids that worked.
Future<Set<String>> bulkRunSql(BuildContext context, {required String title, required List<String> ids, required Future<List<dynamic>> Function(List<String> chunk) run}) async {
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
        builder: (ctx, n, _) => Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [LinearProgressIndicator(value: ids.isEmpty ? 1 : n / ids.length), const Gap(10), Text('$n of ${ids.length}')]),
      ),
      actions: [TextButton(onPressed: () => cancelled = true, child: const Text('Cancel'))],
    ),
  );
  for (var i = 0; i < ids.length && !cancelled; i += 10) {
    final chunk = ids.sublist(i, math.min(i + 10, ids.length));
    try {
      for (final r in (await run(chunk)).map(asMap)) {
        if (r['ok'] == true) {
          done.add('${r['id']}');
        } else {
          failed.add('${r['id']}: ${r['error'] ?? 'failed'}');
        }
      }
    } catch (e) {
      failed.add('$e');
    }
    progress.value = math.min(i + chunk.length, ids.length);
  }
  if (context.mounted) Navigator.of(context, rootNavigator: true).pop();
  if (context.mounted) {
    if (failed.isEmpty) {
      toast(context, '${done.length} done${cancelled ? ' (cancelled)' : ''}');
    } else {
      await showTextSheet(context, '${done.length} done, ${failed.length} failed', failed.join('\n'));
    }
  }
  return done;
}

// ---------------------------------------------------------------- the ER diagram

class ErDoc extends ToolDoc {
  ErDoc({required super.connId, required this.ctx}) : super('er');
  final Map<String, dynamic> ctx;
  Map<String, dynamic>? model;
  Map<String, Offset> layout = {};
  String view = 'list';
  @override
  String get title => 'ER ${ctx['schema'] ?? ctx['db'] ?? ''}'.trim();
  @override
  IconData get icon => Icons.account_tree_outlined;
  bool matches(String c, Map<String, dynamic> x) => connId == c && (ctx['db'] ?? '') == (x['db'] ?? '') && (ctx['schema'] ?? '') == (x['schema'] ?? '');
  @override
  Widget build(BuildContext context, SqlModel m) => _Er(doc: this, m: m);
}

class _Er extends StatefulWidget {
  const _Er({required this.doc, required this.m});
  final ErDoc doc;
  final SqlModel m;
  @override
  State<_Er> createState() => _ErState();
}

class _ErState extends State<_Er> {
  String? _error;
  String _filter = '';
  final _save = Debounce(const Duration(milliseconds: 800));
  ErDoc get d => widget.doc;
  SqlModel get m => widget.m;
  static const _w = 210.0;

  @override
  void initState() {
    super.initState();
    if (d.model == null) _load();
  }

  @override
  void dispose() {
    _save.cancel();
    super.dispose();
  }

  List<Map<String, dynamic>> get _tables => asList(d.model?['tables']).map(asMap).toList();
  double _h(Map<String, dynamic> t) => 30 + asList(t['columns']).length * 18.0 + 6;

  Map<String, Offset> _auto() {
    final ts = _tables;
    final cols = math.max(1, math.sqrt(ts.length).ceil());
    final out = <String, Offset>{};
    var x = 20.0, y = 20.0, rowH = 0.0;
    for (var i = 0; i < ts.length; i++) {
      if (i > 0 && i % cols == 0) {
        x = 20;
        y += rowH + 50;
        rowH = 0;
      }
      out['${ts[i]['name']}'] = Offset(x, y);
      rowH = math.max(rowH, _h(ts[i]));
      x += _w + 70;
    }
    return out;
  }

  Future<void> _load() async {
    try {
      final r = asMap(await m.api.get('${m.base(d.connId!)}/er', query: m.q({'db': d.ctx['db'], 'schema': d.ctx['schema']})));
      d.model = asMap(r['model']);
      final saved = asMap(asMap(r['layout'])['tables']);
      final auto = _auto();
      d.layout = {
        for (final t in _tables)
          '${t['name']}': saved['${t['name']}'] != null ? Offset(((asMap(saved['${t['name']}'])['x'] as num?) ?? 0).toDouble(), ((asMap(saved['${t['name']}'])['y'] as num?) ?? 0).toDouble()) : auto['${t['name']}']!,
      };
      if (mounted) setState(() => _error = null);
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  void _persist() => _save(() {
        m.api.put('${m.base(d.connId!)}/er/layout', {
          'db': d.ctx['db'] ?? '',
          'schema': d.ctx['schema'] ?? '',
          'layout': {'tables': {for (final e in d.layout.entries) e.key: {'x': e.value.dx, 'y': e.value.dy}}},
        }).catchError((_) => null);
      });

  Widget _list() {
    final nx = Nx.of(context);
    final rels = asList(d.model?['relations']).map(asMap).toList();
    final ts = _tables.where((t) => _filter.isEmpty || '${t['name']}'.toLowerCase().contains(_filter)).toList();
    return ListView(padding: const EdgeInsets.fromLTRB(12, 0, 12, 30), children: [
      for (final t in ts)
        Card(
          margin: const EdgeInsets.symmetric(vertical: 4),
          child: ExpansionTile(
            title: Text('${t['name']}', style: const TextStyle(fontWeight: FontWeight.w600)),
            subtitle: Text('${plural(asList(t['columns']).length, 'column')}${rels.where((r) => r['from'] == t['name']).isNotEmpty ? ' · → ${rels.where((r) => r['from'] == t['name']).map((r) => r['to']).toSet().join(', ')}' : ''}', style: TextStyle(fontSize: 12, color: nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
            children: [
              for (final c in asList(t['columns']).map(asMap))
                ListTile(
                  dense: true,
                  leading: Icon(c['pk'] == true ? Icons.key : c['fk'] == true ? Icons.link : Icons.circle, size: c['pk'] == true || c['fk'] == true ? 16 : 6, color: c['pk'] == true ? nx.warn : c['fk'] == true ? nx.accent2 : nx.muted),
                  title: Text('${c['name']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5)),
                  trailing: Text('${c['type']}${c['nullable'] == false ? ' not null' : ''}', style: TextStyle(fontSize: 11.5, color: nx.muted)),
                ),
              Buttons([
                TextButton(onPressed: () => m.openTableDoc(d.connId!, {...d.ctx, 'name': t['name']}, 'table'), child: const Text('Open data')),
                TextButton(onPressed: () => m.openTableDoc(d.connId!, {...d.ctx, 'name': t['name']}, 'table', view: 'structure'), child: const Text('Structure')),
              ], end: true),
            ],
          ),
        ),
      if (rels.isNotEmpty) ...[
        Heading('Relations (${rels.length})'),
        for (final r in rels) Text('${r['from']}(${asList(r['columns']).join(', ')}) → ${r['to']}(${asList(r['refColumns']).join(', ')})', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12)),
      ],
    ]);
  }

  Widget _diagram() {
    final nx = Nx.of(context);
    final ts = _tables;
    var maxX = 600.0, maxY = 400.0;
    for (final t in ts) {
      final p = d.layout['${t['name']}'] ?? Offset.zero;
      maxX = math.max(maxX, p.dx + _w + 60);
      maxY = math.max(maxY, p.dy + _h(t) + 60);
    }
    return InteractiveViewer(
      constrained: false,
      minScale: 0.2,
      maxScale: 2.5,
      boundaryMargin: const EdgeInsets.all(200),
      child: SizedBox(
        width: maxX,
        height: maxY,
        child: Stack(children: [
          Positioned.fill(child: CustomPaint(painter: _ErLines(d, _w, _h, nx))),
          for (final t in ts)
            Positioned(
              left: d.layout['${t['name']}']?.dx ?? 0,
              top: d.layout['${t['name']}']?.dy ?? 0,
              child: GestureDetector(
                onPanUpdate: (e) {
                  setState(() => d.layout['${t['name']}'] = (d.layout['${t['name']}'] ?? Offset.zero) + e.delta);
                },
                onPanEnd: (_) => _persist(),
                onDoubleTap: () => m.openTableDoc(d.connId!, {...d.ctx, 'name': t['name']}, 'table'),
                child: Container(
                  width: _w,
                  height: _h(t),
                  decoration: BoxDecoration(color: nx.panel, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.accent.withValues(alpha: 0.6))),
                  child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                    Container(
                      height: 28,
                      padding: const EdgeInsets.symmetric(horizontal: 8),
                      alignment: Alignment.centerLeft,
                      decoration: BoxDecoration(color: nx.accentSoft, borderRadius: const BorderRadius.vertical(top: Radius.circular(7))),
                      child: Text('${t['name']}', style: const TextStyle(fontWeight: FontWeight.w700, fontSize: 12.5), overflow: TextOverflow.ellipsis),
                    ),
                    for (final c in asList(t['columns']).map(asMap))
                      SizedBox(
                        height: 18,
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 8),
                          child: Row(children: [
                            Text(c['pk'] == true ? '◆ ' : c['fk'] == true ? '→ ' : '  ', style: TextStyle(fontSize: 10, color: c['pk'] == true ? nx.warn : nx.accent2)),
                            Expanded(child: Text('${c['name']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 10.5), overflow: TextOverflow.ellipsis)),
                            Text('${c['type']}', style: TextStyle(fontSize: 9.5, color: nx.muted), overflow: TextOverflow.ellipsis),
                          ]),
                        ),
                      ),
                  ]),
                ),
              ),
            ),
        ]),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    if (!m.isConnected(d.connId)) return offline(context, m, d.connId, _load);
    if (_error != null) return ErrorView(error: _error!, onRetry: _load);
    if (d.model == null) return const LoadingView();
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 8, 4),
        child: Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
          Segments<String>(value: d.view, items: const [('list', 'List'), ('diagram', 'Diagram')], onChanged: (v) => setState(() => d.view = v)),
          Text('${plural(_tables.length, 'table')} · ${plural(asList(d.model?['relations']).length, 'relation')}', style: TextStyle(fontSize: 12.5, color: Nx.of(context).muted)),
          if (d.view == 'diagram')
            TextButton(
              onPressed: () {
                setState(() => d.layout = _auto());
                _persist();
              },
              child: const Text('Auto layout'),
            ),
          IconButton(onPressed: _load, icon: const Icon(Icons.refresh)),
        ]),
      ),
      if (d.view == 'list') Padding(padding: const EdgeInsets.fromLTRB(12, 0, 12, 4), child: SearchField(hint: 'Filter tables', onChanged: (v) => setState(() => _filter = v.trim().toLowerCase()))),
      if (d.view == 'diagram') const Padding(padding: EdgeInsets.symmetric(horizontal: 12), child: Note('Drag a table to move it (the layout is kept), pinch to zoom, double tap to open its data.')),
      Expanded(child: d.view == 'list' ? _list() : _diagram()),
    ]);
  }
}

class _ErLines extends CustomPainter {
  _ErLines(this.d, this.w, this.h, this.nx);
  final ErDoc d;
  final double w;
  final double Function(Map<String, dynamic>) h;
  final Nx nx;
  @override
  void paint(Canvas canvas, Size size) {
    final tables = {for (final t in asList(d.model?['tables']).map(asMap)) '${t['name']}': t};
    final paint = Paint()
      ..color = nx.accent2.withValues(alpha: 0.7)
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.4;
    for (final r in asList(d.model?['relations']).map(asMap)) {
      final a = d.layout['${r['from']}'], b = d.layout['${r['to']}'];
      final ta = tables['${r['from']}'], tb = tables['${r['to']}'];
      if (a == null || b == null || ta == null || tb == null) continue;
      final ca = Offset(a.dx + w / 2, a.dy + h(ta) / 2), cb = Offset(b.dx + w / 2, b.dy + h(tb) / 2);
      final from = Offset(ca.dx < cb.dx ? a.dx + w : a.dx, ca.dy);
      final to = Offset(ca.dx < cb.dx ? b.dx : b.dx + w, cb.dy);
      final mid = (from.dx + to.dx) / 2;
      final path = Path()
        ..moveTo(from.dx, from.dy)
        ..cubicTo(mid, from.dy, mid, to.dy, to.dx, to.dy);
      canvas.drawPath(path, paint);
      canvas.drawCircle(to, 3.5, Paint()..color = nx.accent2);
    }
  }

  @override
  bool shouldRepaint(_ErLines old) => true;
}

// ---------------------------------------------------------------- saved queries

Future<Map<String, dynamic>?> saveQueryDialog(BuildContext context, SqlModel m, {String? connId, required String sql, Map<String, dynamic>? existing}) {
  final name = TextEditingController(text: '${existing?['name'] ?? ''}');
  final folder = TextEditingController(text: '${existing?['folder'] ?? ''}');
  var mine = existing == null || '${existing['connId'] ?? ''}'.isNotEmpty;
  return formSheet<Map<String, dynamic>>(
    context,
    title: existing != null ? 'Edit saved query' : 'Save query',
    ok: 'Save',
    fields: (ctx, set) => [
      Field('Name', name),
      Field('Folder (a/b for nested ones, empty: under its connection)', folder, mono: true),
      Check('Only for ${m.connName(connId)}', mine, (v) => set(() => mine = v)),
      const Note('Parameters: {{name}} or {{name:default}} are asked for when the query is opened.'),
      MonoBlock(sql, maxHeight: 160),
    ],
    submit: (ctx) async {
      final body = {'name': name.text.trim(), 'folder': folder.text.trim(), 'connId': mine ? connId ?? '' : '', 'sql': sql};
      return asMap(existing != null ? await req(m.api, 'PUT', '/api/sql/saved/${SqlModel.enc('${existing['id']}')}', body: body) : await req(m.api, 'POST', '/api/sql/saved', body: body));
    },
  );
}

/// The SQL of a saved query with its parameters filled in (asked for); null when cancelled.
Future<String?> fillParams(BuildContext context, Map<String, dynamic> q) async {
  final params = asList(q['params']).map(asMap).toList();
  final sql = '${q['sql']}';
  if (params.isEmpty) return sql;
  final ctls = {for (final p in params) '${p['name']}': TextEditingController(text: '${p['default'] ?? ''}')};
  final values = await formSheet<Map<String, String>>(
    context,
    title: '${q['name']}',
    ok: 'Insert',
    fields: (ctx, set) => [for (final e in ctls.entries) Field(e.key, e.value, mono: true)],
    submit: (ctx) async => {for (final e in ctls.entries) e.key: e.value.text},
  );
  if (values == null) return null;
  String quote(String v) => RegExp(r'^-?\d+(\.\d+)?$').hasMatch(v) ? v : "'${v.replaceAll("'", "''")}'";
  return sql.replaceAllMapped(RegExp(r'\{\{\s*([A-Za-z_][A-Za-z0-9_.]*)\s*(?::[^}]*)?\}\}'), (x) => values.containsKey(x.group(1)) ? quote(values[x.group(1)]!) : x.group(0)!);
}

// ---------------------------------------------------------------- chart

bool _isNum(Object? v) => v is num || (v is String && v.trim().isNotEmpty && num.tryParse(v.trim()) != null);
double? _num(Object? v) => v is num ? v.toDouble() : (v is String ? double.tryParse(v.trim()) : null);
const _palette = [Color(0xFF3B82F6), Color(0xFF22C55E), Color(0xFFF59E0B), Color(0xFFEC4899), Color(0xFF8B5CF6), Color(0xFF14B8A6)];

Future<void> chartDialog(BuildContext context, List<Map<String, dynamic>> columns, List<List<dynamic>> rows) async {
  final numeric = [for (var i = 0; i < columns.length; i++) columns[i]['cat'] == 'num' || (rows.isNotEmpty && rows.take(50).every((r) => i >= r.length || r[i] == null || _isNum(r[i])))];
  final nums = [for (var i = 0; i < columns.length; i++) if (numeric[i]) i];
  if (nums.isEmpty) {
    await showTextSheet(context, 'Chart', 'This result has no number column to draw.');
    return;
  }
  var kind = 'bar';
  var x = numeric.indexOf(false);
  final ys = <int>{nums.first};
  final data = rows.take(500).toList();
  await showForm<void>(context, title: 'Chart', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Segments<String>(value: kind, items: const [('bar', 'Bars'), ('line', 'Lines'), ('dot', 'Points')], onChanged: (v) => set(() => kind = v)),
        const Gap(8),
        Pick<int>(label: 'Labels (x)', value: x, items: [(-1, 'Row number'), for (var i = 0; i < columns.length; i++) (i, '${columns[i]['name']}')], onChanged: (v) => set(() => x = v)),
        Wrap(spacing: 6, runSpacing: 6, children: [
          for (final i in nums)
            FilterChip(
              label: Text('${columns[i]['name']}'),
              selected: ys.contains(i),
              selectedColor: _palette[nums.indexOf(i) % _palette.length].withValues(alpha: 0.25),
              onSelected: (v) => set(() => v ? ys.add(i) : ys.remove(i)),
            ),
        ]),
        const Gap(10),
        SizedBox(height: 280, child: ys.isEmpty ? const Note('Pick a value column.') : CustomPaint(painter: _ChartPainter(data, x, ys.toList(), kind, Nx.of(ctx), nums))),
        Note(rows.length > 500 ? 'The first 500 rows are drawn.' : '${rows.length} rows.'),
        Buttons([
          OutlinedButton(onPressed: ys.isEmpty ? null : () => saveText(ctx, 'chart.svg', _svg(data, x, ys.toList(), kind, columns, nums), mime: 'image/svg+xml'), child: const Text('Save SVG')),
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close')),
        ], end: true),
      ]);
    });
  });
}

class _ChartPainter extends CustomPainter {
  _ChartPainter(this.rows, this.xi, this.ys, this.kind, this.nx, this.nums);
  final List<List<dynamic>> rows;
  final int xi;
  final List<int> ys;
  final String kind;
  final Nx nx;
  final List<int> nums;
  @override
  void paint(Canvas canvas, Size size) {
    if (rows.isEmpty) return;
    const l = 46.0, b = 30.0;
    final vals = [for (final r in rows) for (final y in ys) if (y < r.length && _num(r[y]) != null) _num(r[y])!];
    var lo = math.min(0.0, vals.isEmpty ? 0.0 : vals.reduce(math.min));
    var hi = math.max(0.0, vals.isEmpty ? 1.0 : vals.reduce(math.max));
    if (hi == lo) hi = lo + 1;
    double y(double v) => size.height - b - ((v - lo) / (hi - lo)) * (size.height - b - 10);
    final step = (size.width - l - 6) / rows.length;
    double x(int i) => l + step * (i + 0.5);
    final grid = Paint()..color = nx.line;
    for (final t in [0.0, 0.25, 0.5, 0.75, 1.0]) {
      final v = lo + (hi - lo) * t;
      canvas.drawLine(Offset(l, y(v)), Offset(size.width - 4, y(v)), grid);
      final tp = TextPainter(text: TextSpan(text: v.toStringAsPrecision(3), style: TextStyle(color: nx.muted, fontSize: 9)), textDirection: TextDirection.ltr)..layout(maxWidth: l - 4);
      tp.paint(canvas, Offset(l - tp.width - 4, y(v) - 6));
    }
    for (var s = 0; s < ys.length; s++) {
      final col = ys[s];
      final color = _palette[nums.indexOf(col) % _palette.length];
      final p = Paint()..color = color;
      if (kind == 'bar') {
        final w = math.max(1.0, step * 0.8 / ys.length);
        for (var i = 0; i < rows.length; i++) {
          final v = col < rows[i].length ? _num(rows[i][col]) : null;
          if (v == null) continue;
          canvas.drawRect(Rect.fromLTRB(x(i) - step * 0.4 + s * w, math.min(y(v), y(0)), x(i) - step * 0.4 + (s + 1) * w, math.max(y(v), y(0))), p);
        }
      } else {
        final pts = [for (var i = 0; i < rows.length; i++) if (col < rows[i].length && _num(rows[i][col]) != null) Offset(x(i), y(_num(rows[i][col])!))];
        if (kind == 'line' && pts.length > 1) {
          final path = Path()..moveTo(pts.first.dx, pts.first.dy);
          for (final q in pts.skip(1)) {
            path.lineTo(q.dx, q.dy);
          }
          canvas.drawPath(path, Paint()
            ..color = color
            ..style = PaintingStyle.stroke
            ..strokeWidth = 1.6);
        }
        for (final q in pts) {
          canvas.drawCircle(q, kind == 'dot' ? 3.5 : 2, p);
        }
      }
    }
    final every = math.max(1, (rows.length / 6).ceil());
    for (var i = 0; i < rows.length; i += every) {
      final t = xi < 0 ? '${i + 1}' : (xi < rows[i].length ? fullText(rows[i][xi]) : '');
      final tp = TextPainter(text: TextSpan(text: t.length > 10 ? t.substring(0, 10) : t, style: TextStyle(color: nx.muted, fontSize: 9)), textDirection: TextDirection.ltr)..layout();
      tp.paint(canvas, Offset(x(i) - tp.width / 2, size.height - b + 6));
    }
  }

  @override
  bool shouldRepaint(_ChartPainter old) => true;
}

String _svg(List<List<dynamic>> rows, int xi, List<int> ys, String kind, List<Map<String, dynamic>> columns, List<int> nums) {
  String esc(String s) => s.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
  String hex(Color c) => '#${(c.toARGB32() & 0xFFFFFF).toRadixString(16).padLeft(6, '0')}';
  const w = 860.0, h = 360.0, l = 60.0, b = 50.0;
  final vals = [for (final r in rows) for (final y in ys) if (y < r.length && _num(r[y]) != null) _num(r[y])!];
  var lo = math.min(0.0, vals.isEmpty ? 0.0 : vals.reduce(math.min));
  var hi = math.max(0.0, vals.isEmpty ? 1.0 : vals.reduce(math.max));
  if (hi == lo) hi = lo + 1;
  double y(double v) => h - b - ((v - lo) / (hi - lo)) * (h - b - 16);
  final step = (w - l - 10) / math.max(1, rows.length);
  double x(int i) => l + step * (i + 0.5);
  final out = StringBuffer('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 $w $h" font-family="sans-serif" font-size="11">');
  for (final t in [0.0, 0.25, 0.5, 0.75, 1.0]) {
    final v = lo + (hi - lo) * t;
    out.write('<line x1="$l" x2="${w - 10}" y1="${y(v)}" y2="${y(v)}" stroke="#ccc"/><text x="${l - 6}" y="${y(v) + 4}" text-anchor="end">${v.toStringAsPrecision(4)}</text>');
  }
  for (var s = 0; s < ys.length; s++) {
    final col = ys[s];
    final c = hex(_palette[nums.indexOf(col) % _palette.length]);
    if (kind == 'bar') {
      final bw = math.max(1.0, step * 0.8 / ys.length);
      for (var i = 0; i < rows.length; i++) {
        final v = col < rows[i].length ? _num(rows[i][col]) : null;
        if (v != null) out.write('<rect fill="$c" x="${x(i) - step * 0.4 + s * bw}" y="${math.min(y(v), y(0))}" width="$bw" height="${(y(v) - y(0)).abs()}"/>');
      }
    } else {
      final pts = [for (var i = 0; i < rows.length; i++) if (col < rows[i].length && _num(rows[i][col]) != null) '${x(i)},${y(_num(rows[i][col])!)}'];
      if (kind == 'line') out.write('<polyline fill="none" stroke="$c" stroke-width="1.6" points="${pts.join(' ')}"/>');
      for (final p in pts) {
        out.write('<circle fill="$c" cx="${p.split(',')[0]}" cy="${p.split(',')[1]}" r="${kind == 'dot' ? 3.5 : 2}"/>');
      }
    }
    out.write('<rect fill="$c" x="${l + s * 150}" y="${h - 18}" width="10" height="10"/><text x="${l + s * 150 + 14}" y="${h - 9}">${esc('${columns[col]['name']}')}</text>');
  }
  final every = math.max(1, (rows.length / 9).ceil());
  for (var i = 0; i < rows.length; i += every) {
    final t = xi < 0 ? '${i + 1}' : (xi < rows[i].length ? fullText(rows[i][xi]) : '');
    out.write('<text x="${x(i)}" y="${h - b + 16}" text-anchor="middle">${esc(t.length > 11 ? t.substring(0, 11) : t)}</text>');
  }
  out.write('</svg>');
  return out.toString();
}

// ---------------------------------------------------------------- query builder

const _ops = ['=', '<>', '<', '<=', '>', '>=', 'LIKE', 'IN', 'IS NULL', 'IS NOT NULL'];

Future<String?> queryBuilderDialog(BuildContext context, SqlModel m, {required String connId, String? db, String schemaDefault = ''}) async {
  Map<String, dynamic> tables;
  try {
    tables = await m.completion(connId, db);
  } catch (e) {
    if (context.mounted) toast(context, '$e', error: true);
    return null;
  }
  final list = <({String schema, String name, List<String> cols, String label})>[];
  for (final s in tables.entries) {
    for (final t in asMap(s.value).entries) {
      list.add((schema: s.key, name: t.key, cols: asList(t.value).map((c) => '$c').toList(), label: s.key.isNotEmpty && s.key != schemaDefault ? '${s.key}.${t.key}' : t.key));
    }
  }
  if (!context.mounted) return null;
  if (list.isEmpty) {
    await showTextSheet(context, 'Query builder', 'No tables found in this database.');
    return null;
  }
  final fam = family('${m.meta(connId)?['kind']}');
  String q(String n) => fam == 'mysql' ? '`${n.replaceAll('`', '``')}`' : fam == 'mssql' ? '[${n.replaceAll(']', ']]')}]' : '"${n.replaceAll('"', '""')}"';
  String plain(String n) => RegExp(r'^[a-z_][a-z0-9_]*$').hasMatch(n) ? n : q(n);
  String lit(String v) => RegExp(r'^-?\d+(\.\d+)?$').hasMatch(v.trim()) ? v.trim() : "'${v.replaceAll("'", "''")}'";
  var ti = 0;
  final limit = TextEditingController(text: '100');
  var distinct = false, count = false;
  var show = <String, bool>{}, group = <String, bool>{}, sort = <String, String>{};
  final wheres = <({String col, String op, TextEditingController v})>[];
  void reset() {
    show = {for (final c in list[ti].cols) c: true};
    group = {};
    sort = {};
    wheres.clear();
  }

  reset();
  String build() {
    final t = list[ti];
    final shown = t.cols.where((c) => show[c] == true).map(plain).toList();
    final groups = t.cols.where((c) => group[c] == true).map(plain).toList();
    final sel = groups.isNotEmpty ? [...groups, if (count) 'COUNT(*) AS n'] : count ? ['COUNT(*) AS n'] : shown.length == t.cols.length ? ['*'] : shown;
    final where = [
      for (final w in wheres)
        w.op.startsWith('IS') ? '${plain(w.col)} ${w.op}' : w.op == 'IN' ? '${plain(w.col)} IN (${w.v.text.split(',').map(lit).join(', ')})' : '${plain(w.col)} ${w.op} ${lit(w.v.text)}',
    ];
    final order = [for (final c in t.cols) if ((sort[c] ?? '').isNotEmpty) '${plain(c)} ${sort[c]}'];
    final lim = int.tryParse(limit.text) ?? 0;
    final name = [if (t.schema.isNotEmpty && t.schema != schemaDefault) plain(t.schema), plain(t.name)].join('.');
    final top = fam == 'mssql' && lim > 0 ? 'TOP $lim ' : '';
    return 'SELECT $top${distinct ? 'DISTINCT ' : ''}${(sel.isEmpty ? ['*'] : sel).join(', ')}\nFROM $name${where.isNotEmpty ? '\nWHERE ${where.join('\n  AND ')}' : ''}${groups.isNotEmpty ? '\nGROUP BY ${groups.join(', ')}' : ''}${order.isNotEmpty ? '\nORDER BY ${order.join(', ')}' : ''}${lim > 0 && fam != 'mssql' ? '\nLIMIT $lim' : ''};';
  }

  return formSheet<String>(
    context,
    title: 'Query builder',
    ok: 'Insert into the editor',
    fields: (ctx, set) {
      final t = list[ti];
      return [
        Pick<int>(label: 'Table', value: ti, items: [for (var i = 0; i < list.length; i++) (i, list[i].label)], onChanged: (v) => set(() {
              ti = v;
              reset();
            })),
        Field('Limit', limit, number: true, onChanged: (_) => set(() {})),
        Check('DISTINCT', distinct, (v) => set(() => distinct = v)),
        Check('Count rows per group', count, (v) => set(() => count = v)),
        const Heading('Columns'),
        for (final c in t.cols)
          Row(children: [
            Checkbox(value: show[c] == true, onChanged: (v) => set(() => show[c] = v ?? false)),
            Expanded(child: Text(c, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5), overflow: TextOverflow.ellipsis)),
            FilterChip(label: const Text('group'), selected: group[c] == true, visualDensity: VisualDensity.compact, onSelected: (v) => set(() => group[c] = v)),
            PopupMenuButton<String>(
              tooltip: 'Sort',
              icon: Icon((sort[c] ?? '') == 'ASC' ? Icons.arrow_upward : (sort[c] ?? '') == 'DESC' ? Icons.arrow_downward : Icons.sort, size: 18),
              onSelected: (v) => set(() => sort[c] = v),
              itemBuilder: (_) => const [PopupMenuItem(value: '', child: Text('No sort')), PopupMenuItem(value: 'ASC', child: Text('Ascending')), PopupMenuItem(value: 'DESC', child: Text('Descending'))],
            ),
          ]),
        Heading('Conditions', trailing: IconButton(icon: const Icon(Icons.add), onPressed: () => set(() => wheres.add((col: t.cols.first, op: '=', v: TextEditingController()))))),
        for (var i = 0; i < wheres.length; i++)
          Wrap(spacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
            SizedBox(width: 150, child: Pick<String>(label: '', dense: true, value: wheres[i].col, items: [for (final c in t.cols) (c, c)], onChanged: (v) => set(() => wheres[i] = (col: v, op: wheres[i].op, v: wheres[i].v)))),
            SizedBox(width: 120, child: Pick<String>(label: '', dense: true, value: wheres[i].op, items: [for (final o in _ops) (o, o)], onChanged: (v) => set(() => wheres[i] = (col: wheres[i].col, op: v, v: wheres[i].v)))),
            if (!wheres[i].op.startsWith('IS')) SizedBox(width: 150, child: TextField(controller: wheres[i].v, decoration: const InputDecoration(hintText: 'value (IN: a, b)', isDense: true), onChanged: (_) => set(() {}))),
            IconButton(icon: const Icon(Icons.close, size: 18), onPressed: () => set(() => wheres.removeAt(i))),
          ]),
        const Heading('SQL'),
        MonoBlock(build()),
      ];
    },
    submit: (ctx) async => build(),
  );
}

// ---------------------------------------------------------------- AI helper

Future<String?> aiDialog(BuildContext context, SqlModel m, {required String connId, String? db, String sql = ''}) async {
  List<String> agents;
  try {
    agents = asList(await m.api.get('/api/sql/ai/agents')).map((a) => '$a').toList();
  } catch (_) {
    agents = [];
  }
  if (!context.mounted) return null;
  if (agents.isEmpty) {
    await showTextSheet(context, 'AI helper', 'No AI agent (claude, codex, gemini...) is installed on the server.');
    return null;
  }
  var agent = agents.first;
  var ask = 'write';
  final request = TextEditingController();
  final work = WorkController(m);
  Map<String, dynamic>? result;
  final r = await formSheet<String>(
    context,
    title: 'AI helper',
    ok: 'Insert the SQL',
    fields: (ctx, set) => [
      Pick<String>(label: 'Agent', value: agent, items: [for (final a in agents) (a, a)], onChanged: (v) => set(() => agent = v)),
      Pick<String>(label: 'Ask', value: ask, items: [('write', 'Write a query'), if (sql.isNotEmpty) ('explain', 'Explain the query at the cursor'), if (sql.isNotEmpty) ('optimize', 'Make it faster')], onChanged: (v) => set(() => ask = v)),
      if (ask == 'write') MonoField(controller: request, label: 'What should the query do?', hint: 'customers who ordered more than 3 times last month', minLines: 3, maxLines: 8),
      if (ask != 'write') MonoBlock(sql, maxHeight: 140),
      const Note('The agent gets the tables and columns of the database (never its rows) and runs nothing.'),
      Buttons([
        OutlinedButton(
          onPressed: () async {
            try {
              result = asMap(await work.run(() => req(m.api, 'POST', '${m.base(connId)}/ai', body: {'agent': agent, 'ask': ask, 'request': request.text, 'sql': sql, 'db': ?db})));
              work.clear();
            } catch (_) {}
            set(() {});
          },
          child: const Text('Ask'),
        ),
      ]),
      WorkView(c: work),
      if (result != null) MonoBlock(result!['ask'] == 'write' && '${result!['sql'] ?? ''}'.isNotEmpty ? '${result!['sql']}' : '${result!['answer']}', maxHeight: 300),
    ],
    submit: (ctx) async {
      if ('${result?['sql'] ?? ''}'.isEmpty) throw 'Ask first: there is no SQL yet.';
      return '${result!['sql']}';
    },
  );
  work.dispose();
  return r;
}
