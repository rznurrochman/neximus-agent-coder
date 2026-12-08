// A table, view or routine (web/js/sql-table.js, sql-bulk.js rows): its Data (WHERE filter, sort, pages, Count,
// edits staged and saved in one transaction, ticked rows deleted together, Export, Import CSV, the query in an
// editor), its Structure (columns, indexes, foreign keys: the SQL shown, then applied) and its DDL.
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:re_editor/re_editor.dart';

import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'dev_shared.dart';
import 'sql_extra.dart';
import 'sql_grid.dart';
import 'sql_model.dart';
import 'sql_open.dart';
import 'sql_tools.dart';

const _pageSizes = [100, 200, 500, 1000, 5000];
const _fkActions = ['NO ACTION', 'RESTRICT', 'CASCADE', 'SET NULL', 'SET DEFAULT'];

class TableDoc extends SqlDoc with ChangeNotifier {
  TableDoc({required String connId, required Map<String, dynamic> ctx, this.objectKind = 'table', this.create = false, String? view, this.extra = const {}}) : ctx = {...ctx}, super('table', connId: connId) {
    this.view = view ?? (create ? 'structure' : (objectKind == 'table' || objectKind == 'view') ? 'data' : 'ddl');
  }
  final Map<String, dynamic> ctx;
  final String objectKind;
  bool create;
  final Map<String, dynamic> extra;
  late String view;
  // data
  final where = TextEditingController();
  List<Map<String, dynamic>> orderBy = [];
  int limit = 200;
  Map<String, dynamic>? data;
  GridData? grid;
  int? count;
  String? error;
  bool loading = false;
  bool selecting = false;
  // structure
  Map<String, dynamic>? info;
  Map<String, dynamic>? spec;
  // ddl
  String? ddl;
  CodeLineEditingController? ddlCtl;

  @override
  String get title => create ? 'New table' : '${ctx['name']}';
  @override
  IconData get icon => objectKind == 'view' ? Icons.visibility_outlined : objectKind == 'table' ? Icons.table_chart_outlined : Icons.functions;
  @override
  bool get dirty => (grid?.changeCount ?? 0) > 0;

  bool matches(String connId, Map<String, dynamic> c, String kind) => !create && this.connId == connId && objectKind == kind && ctx['name'] == c['name'] && (ctx['db'] ?? '') == (c['db'] ?? '') && (ctx['schema'] ?? '') == (c['schema'] ?? '');

  void changed() => notifyListeners();

  @override
  Future<bool> close(BuildContext context, SqlModel m) async {
    if (dirty && !await confirm(context, 'Unsaved changes', message: '$title has changes in the grid that are not saved. Close anyway?', ok: 'Close without saving', danger: true)) return false;
    return true;
  }

  @override
  Widget build(BuildContext context, SqlModel m) => TableView(doc: this, model: m);
}

class TableView extends StatefulWidget {
  const TableView({super.key, required this.doc, required this.model});
  final TableDoc doc;
  final SqlModel model;
  @override
  State<TableView> createState() => _TableViewState();
}

class _TableViewState extends State<TableView> {
  TableDoc get d => widget.doc;
  SqlModel get m => widget.model;
  String get id => d.connId!;
  Map<String, dynamic> get meta => m.meta(id) ?? {};
  bool get ro => m.conn(id)?['readOnly'] == true;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => _open(d.view, first: true));
  }

  void _open(String view, {bool first = false}) {
    d.view = view;
    d.changed();
    if (!m.isConnected(id)) return;
    if (view == 'data' && (d.data == null || first && d.grid == null)) _load();
    if (view == 'structure' && d.spec == null) _openStructure();
    if (view == 'ddl' && d.ddl == null) _loadDdl();
  }

  // ----- data -----

  Future<bool> _guard() async {
    if ((d.grid?.changeCount ?? 0) == 0) return true;
    return confirm(context, 'Unsaved changes', message: 'The grid has changes that are not saved. Loading the rows again discards them.', ok: 'Discard and load', danger: true);
  }

  Future<void> _load({bool append = false}) async {
    if (d.loading) return;
    if (!append && !await _guard()) return;
    d.loading = true;
    d.changed();
    try {
      final data = asMap(await m.api.post('${m.base(id)}/data', {...d.ctx, 'where': d.where.text, 'orderBy': d.orderBy, 'limit': d.limit, 'offset': append ? d.grid?.base ?? 0 : 0}));
      if (append && d.grid != null) {
        d.grid!.append(asList(data['rows']));
        d.data!['more'] = data['more'];
      } else {
        d.data = data;
        d.count = null;
        final cols = asList(data['columns']).map(asMap).toList();
        final names = [for (final c in cols) '${c['name']}'];
        final canEdit = asList(data['key']).isNotEmpty && !ro;
        final keepSort = d.grid?.sortCol;
        final keepDesc = d.grid?.sortDesc ?? false;
        d.grid = GridData(cols, asList(data['rows']), edit: canEdit ? EditInfo.of(names, asList(data['key']), asList(data['meta'])) : null);
        if (d.orderBy.isNotEmpty) {
          d.grid!.sortCol = names.indexOf('${d.orderBy.first['column']}');
          d.grid!.sortDesc = d.orderBy.first['dir'] == 'desc';
        } else if (keepSort != null) {
          d.grid!.sortCol = null;
          d.grid!.sortDesc = keepDesc;
        }
      }
      d.error = null;
    } catch (e) {
      d.error = '$e';
    }
    d.loading = false;
    d.changed();
  }

  Future<void> _saveEdits() async {
    final g = d.grid;
    if (g == null || g.changeCount == 0) return;
    final res = asMap(await m.api.post('${m.base(id)}/edits', {...d.ctx, 'changes': g.changes()}));
    if (mounted) toast(context, 'Saved ${plural(((res['applied'] as num?) ?? 0).toInt(), 'change')} to ${d.ctx['name']}');
    g.discard();
    await _load();
  }

  Future<void> _preview() async {
    try {
      final r = asMap(await m.api.post('${m.base(id)}/edits', {...d.ctx, 'changes': d.grid!.changes(), 'preview': true}));
      if (mounted) await showStatements(context, title: 'Changes to save', intro: 'Save runs these in one transaction:', statements: asList(r['statements']).map((x) => '$x').toList());
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  String _quote(String n) {
    final k = '${meta['kind']}';
    return k == 'mysql' ? '`${n.replaceAll('`', '``')}`' : k == 'mssql' ? '[${n.replaceAll(']', ']]')}]' : '"${n.replaceAll('"', '""')}"';
  }

  void _filterBy(int ri, int c) {
    final g = d.grid!;
    final v = g.value(ri, c);
    final col = _quote('${g.columns[c]['name']}');
    final k = '${meta['kind']}';
    final lit = v is num ? '$v' : v is bool ? (k == 'postgres' ? '$v' : (v ? '1' : '0')) : "'${'$v'.replaceAll("'", "''")}'";
    final cond = v == null ? '$col IS NULL' : '$col = $lit';
    d.where.text = d.where.text.trim().isEmpty ? cond : '(${d.where.text.trim()}) AND $cond';
    _load();
  }

  Future<void> _deleteTicked() async {
    final g = d.grid!;
    final e = g.edit;
    if (e == null || g.ticked.isEmpty) return;
    final ids = [for (final ri in g.ticked) jsonEncode([for (final c in e.key) g.rows[ri][c]])];
    if (!await confirm(context, 'Delete ${plural(ids.length, 'row')}', message: 'Each row is deleted by its key, in a transaction of its own. This cannot be undone.${m.conn(id)?['env'] == 'prod' ? '\n\n${m.connName(id)} is a PRODUCTION connection.' : ''}', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    await bulkRunSql(context, title: 'Deleting rows', ids: ids, run: (chunk) async => asList(asMap(await req(m.api, 'POST', '${m.base(id)}/bulk', body: {'action': 'rows.delete', 'ids': chunk, 'ctx': d.ctx}))['results']));
    g.ticked.clear();
    d.selecting = false;
    await _load();
  }

  Widget _data() {
    final nx = Nx.of(context);
    final g = d.grid;
    final data = d.data;
    final why = ro ? 'read-only connection' : data?['kind'] != 'table' ? 'a view' : asList(data?['key']).isEmpty ? 'no primary key or unique index, so rows cannot be told apart' : null;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(8, 8, 8, 4),
        child: Row(children: [
          Expanded(
            child: TextField(
              controller: d.where,
              autocorrect: false,
              enableSuggestions: false,
              style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5),
              decoration: const InputDecoration(prefixText: 'WHERE  ', hintText: "status = 'paid' AND total > 100", isDense: true),
              onSubmitted: (_) => _load(),
            ),
          ),
          IconButton(tooltip: 'Apply', onPressed: _load, icon: const Icon(Icons.check)),
          PopupMenuButton<int>(
            tooltip: 'Rows per page',
            icon: const Icon(Icons.format_list_numbered),
            onSelected: (v) {
              d.limit = v;
              _load();
            },
            itemBuilder: (_) => [for (final n in _pageSizes) CheckedPopupMenuItem(value: n, checked: d.limit == n, child: Text('$n rows'))],
          ),
        ]),
      ),
      if (d.selecting && g != null)
        Container(
          color: nx.accentSoft,
          padding: const EdgeInsets.symmetric(horizontal: 8),
          child: Row(children: [
            Expanded(child: Text('${g.ticked.length} ticked', style: const TextStyle(fontWeight: FontWeight.w600))),
            TextButton(onPressed: () {
              g.ticked.addAll([for (final ri in g.view) if (ri < g.base) ri]);
              g.changed();
            }, child: const Text('All shown')),
            TextButton(onPressed: () {
              g.ticked.clear();
              g.changed();
            }, child: const Text('None')),
            TextButton(onPressed: g.ticked.isEmpty ? null : _deleteTicked, child: Text('Delete', style: TextStyle(color: g.ticked.isEmpty ? null : nx.bad))),
          ]),
        ),
      Expanded(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8),
          child: g == null
              ? (d.error != null ? ErrorView(error: d.error!, onRetry: _load) : const LoadingView())
              : DataGrid(
                  data: g,
                  selecting: d.selecting,
                  onSave: _saveEdits,
                  onSort: (col, desc) {
                    d.orderBy = col == null ? [] : [{'column': col, 'dir': desc ? 'desc' : 'asc'}];
                    _load();
                  },
                  cellMenu: (ri, c) {
                    final v = g.value(ri, c);
                    if (v is Map) return const [];
                    return [PageAction(Icons.filter_alt_outlined, v == null ? 'Filter: ${g.columns[c]['name']} IS NULL' : 'Filter: ${g.columns[c]['name']} = this value', () {
                      Navigator.of(context).maybePop();
                      _filterBy(ri, c);
                    })];
                  },
                ),
        ),
      ),
      if (d.error != null && g != null)
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8),
          child: Row(children: [
            Expanded(child: Note(d.error!, error: true)),
            TextButton(
              onPressed: () {
                d.where.clear();
                _load();
              },
              child: const Text('Clear filter'),
            ),
          ]),
        ),
      if (g != null && data != null)
        GridFoot(
          data: g,
          info: '${d.loading ? 'Loading... ' : ''}${fmtCount(g.base)} row${g.base == 1 ? '' : 's'}${data['more'] == true ? ' loaded' : ''}${d.count != null ? ' of ${fmtCount(d.count)}' : ''}',
          notEditable: why,
          leading: [
            if (data['more'] == true) TextButton(onPressed: () => _load(append: true), child: const Text('Load more')),
            if (d.count == null)
              TextButton(
                onPressed: () async {
                  try {
                    d.count = (asMap(await m.api.post('${m.base(id)}/count', {...d.ctx, 'where': d.where.text}))['count'] as num?)?.toInt();
                    d.changed();
                  } catch (e) {
                    if (mounted) toast(context, '$e', error: true);
                  }
                },
                child: const Text('Count'),
              ),
          ],
          onPreview: _preview,
          onSave: () async {
            try {
              await _saveEdits();
            } catch (e) {
              if (mounted) toast(context, '$e', error: true);
            }
          },
          trailing: [
            if (data['kind'] == 'table' && g.editable)
              FilterChip(
                label: const Text('Select'),
                selected: d.selecting,
                onSelected: (v) {
                  d.selecting = v;
                  if (!v) g.ticked.clear();
                  d.changed();
                },
              ),
            IconButton(tooltip: 'Open this query in an editor', onPressed: () => m.openScript(connId: id, db: d.ctx['db']?.toString(), text: '${data['sql']};\n'), icon: const Icon(Icons.code)),
            IconButton(tooltip: 'Export', onPressed: () => exportDialog(context, m, connId: id, db: d.ctx['db']?.toString(), source: {'table': d.ctx, 'where': d.where.text, 'orderBy': d.orderBy}, name: '${d.ctx['name']}'), icon: const Icon(Icons.download)),
            if (data['kind'] == 'table' && !ro)
              IconButton(
                tooltip: 'Import CSV',
                onPressed: () => importDialog(context, m, connId: id, db: d.ctx['db']?.toString(), schema: d.ctx['schema']?.toString(), table: '${d.ctx['name']}', columns: asList(data['meta']).map(asMap).where((x) => x['generated'] != true).toList(), onDone: _load),
                icon: const Icon(Icons.upload_file),
              ),
            IconButton(tooltip: 'Refresh', onPressed: _load, icon: const Icon(Icons.refresh)),
          ],
        ),
    ]);
  }

  // ----- structure -----

  Future<void> _openStructure() async {
    try {
      if (d.create) {
        final types = asList(meta['types']).map((t) => '$t').toList();
        final idType = const {'mysql': 'int', 'postgres': 'integer', 'sqlite': 'INTEGER', 'mssql': 'int'}['${meta['kind']}'] ?? types.where((t) => RegExp('int', caseSensitive: false).hasMatch(t)).firstOrNull ?? (types.isEmpty ? 'int' : types.first);
        d.spec ??= {'name': '', 'comment': '', 'columns': [{'name': 'id', 'type': idType, 'nullable': false, 'default': '', 'autoIncrement': true, 'comment': '', 'pk': true, 'orig': null}], 'indexes': [], 'foreignKeys': []};
      } else {
        final i = asMap(await m.api.get('${m.base(id)}/table', query: m.q(d.ctx)));
        d.info = i;
        d.spec = {
          'name': i['name'],
          'comment': i['comment'] ?? '',
          'columns': [for (final c in asList(i['columns']).map(asMap)) {...c, 'orig': c['name']}],
          'indexes': [for (final x in asList(i['indexes']).map(asMap)) if (x['primary'] != true) {'name': x['name'], 'columns': [...asList(x['columns'])], 'unique': x['unique'], 'orig': x['name'], 'constraint': x['constraint']}],
          'foreignKeys': [for (final f in asList(i['foreignKeys']).map(asMap)) {...f, 'columns': [...asList(f['columns'])], 'refColumns': [...asList(f['refColumns'])], 'orig': f['name']}],
        };
      }
      d.error = null;
    } catch (e) {
      d.error = '$e';
    }
    d.changed();
  }

  Future<void> _saveStructure(bool apply) async {
    final body = {'db': d.ctx['db'], 'schema': d.ctx['schema'], 'original': d.create ? null : d.info?['name'], 'spec': d.spec};
    try {
      final r = asMap(await req(m.api, 'POST', '${m.base(id)}/alter', body: body));
      final statements = asList(r['statements']).map((x) => '$x').toList();
      if (!mounted) return;
      if (!apply) {
        await showStatements(context, title: d.create ? 'Create table' : 'Structure changes', statements: statements);
        return;
      }
      if (statements.isEmpty) {
        toast(context, 'Nothing changed.');
        return;
      }
      final yes = await showStatements(
        context,
        title: d.create ? 'Create table' : 'Apply structure changes',
        statements: statements,
        ok: d.create ? 'Create' : 'Apply',
        danger: statements.any((x) => RegExp(r'\bDROP\b', caseSensitive: false).hasMatch(x)),
        note: meta['kind'] == 'mysql' ? 'MySQL and MariaDB commit each structure statement on its own; they cannot be rolled back together.' : 'The statements run in one transaction: if one fails, nothing is changed.',
      );
      if (!yes) return;
      final res = asMap(await req(m.api, 'POST', '${m.base(id)}/alter', body: {...body, 'apply': true}));
      if (mounted) toast(context, d.create ? 'Created ${res['name']}' : 'Changed ${res['name']}');
      m.structureChanged(id);
      d.ctx['name'] = res['name'];
      d.create = false;
      d.spec = null;
      d.data = null;
      d.grid = null;
      d.ddl = null;
      m.changed();
      await _openStructure();
    } catch (e) {
      d.error = '$e';
      d.changed();
    }
  }

  Widget _structure() {
    final nx = Nx.of(context);
    final s = d.spec;
    if (s == null) return d.error != null ? ErrorView(error: d.error!, onRetry: _openStructure) : const LoadingView();
    final types = asList(meta['types']).map((t) => '$t').toList();
    final comments = meta['noComments'] != true;
    final cols = asList(s['columns']).map(asMap).toList();
    final idx = asList(s['indexes']).map(asMap).toList();
    final fks = asList(s['foreignKeys']).map(asMap).toList();
    void edit(VoidCallback f) {
      f();
      d.changed();
    }

    Widget text(Map<String, dynamic> o, String k, String label, {bool mono = true, bool enabled = true, String? hint, String Function(Object?)? show, Object Function(String)? parse}) => Padding(
          padding: const EdgeInsets.only(bottom: 6),
          child: TextFormField(
            key: ValueKey('${identityHashCode(o)}-$k${k == 'type' ? '-${o[k]}' : ''}'),
            initialValue: show != null ? show(o[k]) : '${o[k] ?? ''}',
            enabled: enabled && !ro,
            autocorrect: false,
            style: TextStyle(fontFamily: mono ? 'JetBrainsMono' : null, fontSize: 13),
            decoration: InputDecoration(labelText: label, hintText: hint, isDense: true),
            onChanged: (v) => o[k] = parse != null ? parse(v) : v,
          ),
        );
    List<String> csv(String v) => [for (final x in v.split(',')) if (x.trim().isNotEmpty) x.trim()];
    return ListView(padding: const EdgeInsets.fromLTRB(12, 8, 12, 30), children: [
      text(s, 'name', 'Table name'),
      if (comments) text(s, 'comment', 'Comment', mono: false),
      Heading('Columns', trailing: ro ? null : IconButton(tooltip: 'Add a column', icon: const Icon(Icons.add), onPressed: () => edit(() => (s['columns'] as List).add({'name': '', 'type': types.where((t) => RegExp('char|text', caseSensitive: false).hasMatch(t)).firstOrNull ?? (types.isEmpty ? 'text' : types.first), 'nullable': true, 'default': '', 'autoIncrement': false, 'comment': '', 'pk': false, 'orig': null})))),
      for (final c in cols)
        Card(
          margin: const EdgeInsets.symmetric(vertical: 4),
          color: c['orig'] == null ? nx.good.withValues(alpha: 0.06) : null,
          child: Padding(
            padding: const EdgeInsets.fromLTRB(10, 8, 4, 4),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Row(children: [
                Expanded(child: text(c, 'name', 'Name', enabled: c['generated'] == null || c['generated'] == false)),
                if (!ro) IconButton(tooltip: 'Remove this column', icon: Icon(Icons.close, color: nx.bad), onPressed: () => edit(() => (s['columns'] as List).remove(c))),
              ]),
              Row(children: [
                Expanded(child: text(c, 'type', 'Type', enabled: c['generated'] == null || c['generated'] == false)),
                if (types.isNotEmpty && !ro)
                  PopupMenuButton<String>(
                    tooltip: 'Types',
                    icon: const Icon(Icons.arrow_drop_down),
                    onSelected: (v) => edit(() {
                      c['type'] = v;
                      d.spec = {...s};
                    }),
                    itemBuilder: (_) => [for (final t in types) PopupMenuItem(value: t, child: Text(t))],
                  ),
              ]),
              text(c, 'default', 'Default (SQL)', hint: c['generated'] != null && c['generated'] != false ? '(generated)' : null, enabled: c['generated'] == null || c['generated'] == false),
              if (comments) text(c, 'comment', 'Comment', mono: false),
              Wrap(children: [
                IntrinsicWidth(child: Check('Not null', c['nullable'] == false, ro ? null : (v) => edit(() => c['nullable'] = !v))),
                IntrinsicWidth(child: Check('Primary key', c['pk'] == true, ro ? null : (v) => edit(() {
                      c['pk'] = v;
                      if (v) c['nullable'] = false;
                    }))),
                IntrinsicWidth(child: Check(meta['kind'] == 'postgres' ? 'Identity' : 'Auto increment', c['autoIncrement'] == true, ro ? null : (v) => edit(() => c['autoIncrement'] = v))),
              ]),
            ]),
          ),
        ),
      Heading('Indexes', trailing: ro ? null : IconButton(tooltip: 'Add an index', icon: const Icon(Icons.add), onPressed: () => edit(() => (s['indexes'] as List).add({'name': '${'${s['name']}'.isEmpty ? 'table' : s['name']}_${idx.length + 1}_idx', 'columns': [], 'unique': false, 'orig': null})))),
      if (idx.isEmpty) const Note('No indexes besides the primary key.'),
      for (final x in idx)
        Card(
          margin: const EdgeInsets.symmetric(vertical: 4),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(10, 8, 4, 4),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Row(children: [
                Expanded(child: text(x, 'name', 'Name')),
                if (!ro) IconButton(icon: Icon(Icons.close, color: nx.bad), onPressed: () => edit(() => (s['indexes'] as List).remove(x))),
              ]),
              text(x, 'columns', 'Columns', hint: 'col1, col2', show: (v) => asList(v).join(', '), parse: csv),
              Check('Unique', x['unique'] == true, ro ? null : (v) => edit(() => x['unique'] = v)),
            ]),
          ),
        ),
      Heading('Foreign keys', trailing: ro ? null : IconButton(tooltip: 'Add a foreign key', icon: const Icon(Icons.add), onPressed: () => edit(() => (s['foreignKeys'] as List).add({'name': '${'${s['name']}'.isEmpty ? 'table' : s['name']}_${fks.length + 1}_fk', 'columns': [], 'refSchema': null, 'refTable': '', 'refColumns': [], 'onUpdate': 'NO ACTION', 'onDelete': 'NO ACTION', 'orig': null})))),
      if (fks.isEmpty) const Note('No foreign keys.'),
      for (final f in fks)
        Card(
          margin: const EdgeInsets.symmetric(vertical: 4),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(10, 8, 4, 4),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Row(children: [
                Expanded(child: text(f, 'name', 'Name')),
                if (!ro) IconButton(icon: Icon(Icons.close, color: nx.bad), onPressed: () => edit(() => (s['foreignKeys'] as List).remove(f))),
              ]),
              text(f, 'columns', 'Columns', hint: 'col1, col2', show: (v) => asList(v).join(', '), parse: csv),
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: TextFormField(
                  key: ValueKey('${identityHashCode(f)}-ref'),
                  initialValue: '${f['refSchema'] != null && '${f['refSchema']}'.isNotEmpty ? '${f['refSchema']}.' : ''}${f['refTable'] ?? ''}',
                  enabled: !ro,
                  style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13),
                  decoration: InputDecoration(labelText: 'References table', isDense: true, helperText: m.tableNames(id, d.ctx['db']?.toString(), d.ctx['schema']?.toString()).take(8).join(', ')),
                  onChanged: (v) {
                    final parts = v.trim().split('.');
                    f['refTable'] = parts.removeLast();
                    f['refSchema'] = parts.isEmpty ? null : parts.join('.');
                  },
                ),
              ),
              text(f, 'refColumns', 'Columns there', hint: 'id', show: (v) => asList(v).join(', '), parse: csv),
              Pick<String>(label: 'On update', value: '${f['onUpdate'] ?? 'NO ACTION'}', items: [for (final a in _fkActions) (a, a)], onChanged: ro ? null : (v) => edit(() => f['onUpdate'] = v)),
              Pick<String>(label: 'On delete', value: '${f['onDelete'] ?? 'NO ACTION'}', items: [for (final a in _fkActions) (a, a)], onChanged: ro ? null : (v) => edit(() => f['onDelete'] = v)),
            ]),
          ),
        ),
      if (d.error != null) Note(d.error!, error: true),
      if (ro)
        const Note('Read-only connection: the structure cannot be changed here.')
      else
        Buttons([
          OutlinedButton(onPressed: () => _saveStructure(false), child: const Text('Show SQL')),
          FilledButton(onPressed: () => _saveStructure(true), child: Text(d.create ? 'Create table' : 'Save changes')),
          if (!d.create)
            TextButton(
              onPressed: () {
                d.spec = null;
                d.changed();
                _openStructure();
              },
              child: const Text('Reset'),
            ),
        ]),
      if (asList(d.info?['unkept']).isNotEmpty) Note('A rebuild of this table would not keep: ${asList(d.info!['unkept']).join(', ')}. Changes that need one (dropping a column, changing a type or a key) are refused; adding and renaming columns work.', warn: true),
      if (meta['kind'] == 'sqlite' && !d.create) const Note('SQLite can only add and rename columns in place. Other changes rebuild the table: a new table is created, the rows are copied, the old table is dropped (inside one transaction).'),
    ]);
  }

  // ----- DDL -----

  Future<void> _loadDdl() async {
    try {
      d.ddl = '${asMap(await m.api.post('${m.base(id)}/ddl', {...d.ctx, 'kind': d.objectKind, ...d.extra}))['ddl'] ?? ''}';
      d.ddlCtl = null;
      d.error = null;
    } catch (e) {
      d.error = '$e';
    }
    d.changed();
  }

  Widget _ddl() {
    final ddl = d.ddl;
    if (ddl == null) return d.error != null ? ErrorView(error: d.error!, onRetry: _loadDdl) : const LoadingView();
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 6, 8, 0),
        child: Row(children: [
          Expanded(child: Text('The statement that creates this ${d.objectKind}', style: TextStyle(color: Nx.of(context).muted, fontSize: 12.5))),
          IconButton(tooltip: 'Copy', onPressed: () => copyText(context, ddl), icon: const Icon(Icons.copy)),
          IconButton(tooltip: 'Open in SQL editor', onPressed: () => m.openScript(connId: id, db: d.ctx['db']?.toString(), text: '$ddl\n'), icon: const Icon(Icons.code)),
          IconButton(
            tooltip: 'Refresh',
            onPressed: () {
              d.ddl = null;
              d.changed();
              _loadDdl();
            },
            icon: const Icon(Icons.refresh),
          ),
        ]),
      ),
      Expanded(child: Padding(padding: const EdgeInsets.all(8), child: CodeArea(controller: d.ddlCtl ??= CodeLineEditingController.fromText(ddl), readOnly: true, language: 'sql'))),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: Listenable.merge([m, d]),
      builder: (context, _) {
        final nx = Nx.of(context);
        final views = d.create
            ? [('structure', 'Structure')]
            : d.objectKind == 'table'
                ? [('data', 'Data'), ('structure', 'Structure'), ('ddl', 'DDL')]
                : d.objectKind == 'view'
                    ? [('data', 'Data'), ('ddl', 'DDL')]
                    : [('ddl', 'DDL')];
        final where = [d.ctx['db'], d.ctx['schema']].where((x) => x != null && '$x'.isNotEmpty).join('.');
        final head = Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
          child: Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
            Text('${d.objectKind}${where.isEmpty ? '' : ' in $where'} · ${m.connName(id)}', style: TextStyle(fontSize: 12.5, color: nx.muted)),
            Segments<String>(value: d.view, items: views, onChanged: (v) => _open(v)),
          ]),
        );
        if (!m.isConnected(id)) return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [head, Expanded(child: offline(context, m, id, () => _open(d.view, first: true)))]);
        final body = switch (d.view) { 'data' => _data(), 'structure' => _structure(), _ => _ddl() };
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [head, Expanded(child: body)]);
      },
    );
  }
}
