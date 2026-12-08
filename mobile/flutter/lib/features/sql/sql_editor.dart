// An SQL editor (web/js/sql-editor.js): the connection and database it runs on, Run (the statement at the cursor or
// the selection), Script (all of it, batch by batch on SQL Server), Explain (long press: measured), Cancel, auto-commit
// with Commit / Rollback, the row limit, the query builder, the AI helper, saved queries and scripts; the results as
// grids (fetch more, edit when the result has a key, export, chart), plans and the output. On a phone the editor and
// the results are two views; one above the other on a tablet.
import 'package:flutter/material.dart';
import 'package:re_editor/re_editor.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'dev_shared.dart';
import 'sql_extra.dart';
import 'sql_grid.dart';
import 'sql_model.dart';
import 'sql_split.dart';
import 'sql_tools.dart';

const _limits = [100, 200, 500, 1000, 5000, 20000];
const _maxResults = 20;

class EdResult {
  EdResult.grid(this.label, this.set, this.statement, this.cursor, this.ms, this.grid) : plan = null;
  EdResult.plan(this.label, this.plan)
      : set = null,
        statement = null,
        cursor = null,
        ms = 0,
        grid = null;
  final String label;
  final Map<String, dynamic>? set;
  final SqlStatement? statement;
  String? cursor;
  final num ms;
  final GridData? grid;
  final Map<String, dynamic>? plan;
}

class LogLine {
  LogLine(this.ok, this.text, {this.sql, this.ms, this.detail, this.at, this.notice = false, this.summary = false});
  final bool ok, notice, summary;
  final String text;
  final String? sql, detail, at;
  final num? ms;
}

class EditorDoc extends SqlDoc with ChangeNotifier {
  EditorDoc({super.connId, this.db, String text = '', String? title, this.script}) : super('sql') {
    ctl = CodeLineEditingController.fromText(text);
    saved = script != null ? text : '';
    _title = title ?? script ?? 'Script ${++count}';
  }
  static int count = 0;
  late final CodeLineEditingController ctl;
  String? db;
  String? script;
  late String saved;
  late String _title;
  bool auto = true;
  int limit = 200;
  bool tx = false;
  bool running = false;
  bool everRan = false;
  final List<EdResult> results = [];
  final List<LogLine> log = [];
  /// the result shown: an index of [results], -1 the output
  int active = -1;
  /// a phone: 'editor' | 'results'
  String view = 'editor';

  @override
  String get title => _title;
  set title(String v) => _title = v;
  @override
  IconData get icon => Icons.code;
  @override
  bool get dirty => script != null && ctl.text != saved;

  void changed() => notifyListeners();

  @override
  Map<String, dynamic>? state() {
    final text = ctl.text;
    return {'kind': 'sql', 'connId': connId, 'db': db, 'text': text.length > 400000 ? '' : text, 'title': title, 'script': script, 'auto': auto, 'limit': limit};
  }

  @override
  Listenable? get changes => this;

  /// An editor tab remembered by [state].
  static EditorDoc restore(Map<String, dynamic> s) {
    final title = s['title'] is String ? s['title'] as String : null;
    final n = RegExp(r'^Script (\d+)$').firstMatch(title ?? '');
    if (n != null) count = count < int.parse(n.group(1)!) ? int.parse(n.group(1)!) : count;
    return EditorDoc(connId: s['connId'] is String ? s['connId'] as String : null, db: s['db'] is String ? s['db'] as String : null, text: '${s['text'] ?? ''}', title: title, script: s['script'] is String ? s['script'] as String : null)
      ..auto = s['auto'] != false
      ..limit = s['limit'] is int ? s['limit'] as int : 200;
  }

  void insert(String text) {
    appendTo(ctl, text);
    view = 'editor';
    notifyListeners();
  }

  @override
  Future<bool> close(BuildContext context, SqlModel m) async {
    if (tx && !await confirm(context, 'Open transaction', message: '$title has changes that are not committed. Closing the tab rolls them back.', ok: 'Roll back and close', danger: true)) return false;
    if (!context.mounted) return false;
    if (dirty && !await confirm(context, 'Unsaved script', message: '$title has changes that are not saved.', ok: 'Close without saving', danger: true)) return false;
    if (connId != null && (tx || running || everRan)) {
      m.api.post('${m.base(connId!)}/tab/close', {'tab': id}).catchError((_) => null);
    }
    return true;
  }

  @override
  Widget build(BuildContext context, SqlModel m) => EditorView(doc: this, model: m);
}

class EditorView extends StatefulWidget {
  const EditorView({super.key, required this.doc, required this.model});
  final EditorDoc doc;
  final SqlModel model;
  @override
  State<EditorView> createState() => _EditorViewState();
}

class _EditorViewState extends State<EditorView> {
  EditorDoc get d => widget.doc;
  SqlModel get m => widget.model;
  Map<String, dynamic>? get conn => m.conn(d.connId);
  String get dialect => family('${conn?['kind'] ?? 'mysql'}');

  Future<bool> _ensureConnected() async {
    if (conn == null) {
      toast(context, 'Choose a connection for this script first.', error: true);
      return false;
    }
    if (m.isConnected(d.connId)) return true;
    return m.connect(context, d.connId!);
  }

  String _currentSql() {
    final sel = d.ctl.selectedText.trim();
    if (sel.isNotEmpty) return sel;
    return statementAt(d.ctl.text, cursorOffset(d.ctl), dialect: dialect)?.sql.trim() ?? '';
  }

  Future<void> _run(String mode) async {
    if (d.running || !await _ensureConnected()) return;
    final sel = d.ctl.selectedText;
    List<SqlStatement> statements;
    if (mode == 'script') {
      statements = splitSql(sel.trim().isNotEmpty ? sel : d.ctl.text, dialect: dialect, batches: dialect == 'mssql');
    } else if (sel.trim().isNotEmpty) {
      statements = splitSql(sel, dialect: dialect);
    } else {
      final s = statementAt(d.ctl.text, cursorOffset(d.ctl), dialect: dialect);
      statements = s == null ? [] : [s];
    }
    if (statements.isEmpty) {
      if (mounted) toast(context, 'Nothing to run: the editor is empty.');
      return;
    }
    await _execute(statements);
  }

  Future<void> _execute(List<SqlStatement> statements, {bool confirmed = false}) async {
    final id = d.connId!;
    final body = {'tab': d.id, 'db': ?d.db, 'statements': [for (final s in statements) s.sql], 'maxRows': d.limit, 'autocommit': d.auto, 'confirmed': confirmed, 'editable': statements.length == 1};
    d.running = true;
    d.everRan = true;
    d.log.clear();
    d.results.clear();
    d.active = -1;
    if (Breakpoint.of(context).isCompact) d.view = 'results';
    d.changed();
    final started = DateTime.now();
    Map<String, dynamic>? failed;
    SqlStatement? failedStatement;
    var cancelled = false;
    final ran = <int>{};
    final readOnly = conn?['readOnly'] == true;
    try {
      await for (final line in ndjson(m.api, 'POST', '${m.base(id)}/exec', body)) {
        if (line['done'] == true) {
          d.tx = line['tx'] == true;
          cancelled = line['cancelled'] == true;
          continue;
        }
        final i = (line['index'] as num?)?.toInt() ?? 0;
        final st = i < statements.length ? statements[i] : null;
        ran.add(i);
        d.tx = line['tx'] == true;
        final short = st?.sql.replaceAll(RegExp(r'\s+'), ' ');
        if (line['ok'] == true) {
          for (final set in asList(line['sets']).map(asMap)) {
            if (set['columns'] != null) {
              final cols = asList(set['columns']).map(asMap).toList();
              final rows = asList(set['rows']);
              if (d.results.length < _maxResults) {
                final e = asMap(set['edit']);
                final names = [for (final c in cols) '${c['name']}'];
                EditInfo? edit;
                if (e.isNotEmpty && !readOnly && names.toSet().length == names.length) {
                  // the result's names may be aliases of the table's columns
                  final real = asList(e['columns']).map((x) => '$x').toList();
                  String alias(String col) {
                    final at = real.indexOf(col);
                    return at >= 0 && at < names.length ? names[at] : '';
                  }

                  edit = EditInfo.of(names, asList(e['key']).map((k) => alias('$k')).toList(), asList(e['meta']).map(asMap).map((x) => {...x, 'name': alias('${x['name']}')}).toList());
                }
                d.results.add(EdResult.grid('Result ${d.results.length + 1}', set, st, set['more'] == true ? line['cursor']?.toString() : null, (line['ms'] as num?) ?? 0, GridData(cols, rows, edit: edit)));
              }
              d.log.add(LogLine(true, '${fmtCount(rows.length)} row${rows.length == 1 ? '' : 's'}${set['more'] == true ? ' fetched, more available' : ''}', sql: short, ms: line['ms'] as num?));
            } else {
              final aff = set['affected'] as num?;
              d.log.add(LogLine(true, aff != null ? '${fmtCount(aff)} row${aff == 1 ? '' : 's'} affected${set['insertId'] != null ? ' · new id ${set['insertId']}' : ''}' : 'OK${set['command'] != null ? ' · ${set['command']}' : ''}', sql: short, ms: line['ms'] as num?));
            }
          }
          for (final n in asList(line['notices'])) {
            d.log.add(LogLine(true, '$n', notice: true));
          }
        } else {
          final err = asMap(line['error']);
          failed = err;
          failedStatement = st;
          for (final n in asList(line['notices'])) {
            d.log.add(LogLine(true, '$n', notice: true));
          }
          d.log.add(LogLine(false, '${err['message']}', sql: short, ms: line['ms'] as num?, detail: err['detail']?.toString(), at: err['line'] != null ? 'line ${err['line']}' : err['position'] != null ? 'character ${err['position']}' : null));
        }
        d.changed();
      }
    } on ReqError catch (e) {
      d.running = false;
      final risky = e.data?['confirm'];
      if (risky is List && mounted) {
        d.changed();
        final prod = conn?['env'] == 'prod';
        final yes = await showStatements(
          context,
          title: prod ? 'Run on a production database?' : 'Are you sure?',
          intro: '${risky.length == 1 ? 'This statement' : '${risky.length} statements'} can destroy data${prod ? ' on ${conn?['name']}, a production connection' : ''}:',
          statements: [for (final r in risky.map(asMap)) '-- ${r['reason']}\n${r['sql']}'],
          ok: 'Run anyway',
          danger: true,
          note: d.auto ? 'Auto-commit is on: this cannot be rolled back.' : 'Auto-commit is off: you can still roll back afterwards.',
        );
        if (yes) return _execute(statements, confirmed: true);
        d.log.add(LogLine(false, 'Not run: cancelled at the confirmation.'));
        d.changed();
        return;
      }
      d.log.add(LogLine(false, e.message));
      failed ??= {'message': e.message};
    } catch (e) {
      d.log.add(LogLine(false, '$e'));
      failed ??= {'message': '$e'};
    }
    d.running = false;
    final total = DateTime.now().difference(started).inMilliseconds;
    if (statements.length > 1 || cancelled) {
      final what = dialect == 'mssql' && statements.length > 1 ? 'batch' : 'statement';
      d.log.add(LogLine(failed == null && !cancelled, '${cancelled ? 'Cancelled' : failed != null ? 'Stopped at the error' : 'Finished'}: ${ran.length} of ${statements.length} $what${statements.length == 1 ? '' : what == 'batch' ? 'es' : 's'} in ${fmtMs(total)}', summary: true));
    }
    if (failedStatement != null) d.log.add(LogLine(false, 'At: ${failedStatement.sql.length > 200 ? '${failedStatement.sql.substring(0, 200)}…' : failedStatement.sql}', notice: true));
    d.active = failed == null && d.results.isNotEmpty ? 0 : -1;
    d.changed();
    if (statements.any((s) => const {'create', 'drop', 'alter', 'rename'}.contains(firstWord(s.sql)))) m.structureChanged(id);
  }

  Future<void> _cancel() async {
    try {
      await m.api.post('${m.base(d.connId!)}/cancel', {'tab': d.id});
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<bool> _endTx(String action) async {
    try {
      await m.api.post('${m.base(d.connId!)}/tx', {'tab': d.id, 'action': action});
      d.tx = false;
      d.log.add(LogLine(true, action == 'commit' ? 'Committed.' : 'Rolled back.'));
      d.changed();
      if (mounted) toast(context, action == 'commit' ? 'Committed' : 'Rolled back');
      return true;
    } catch (e) {
      d.tx = false;
      d.changed();
      if (mounted) toast(context, '$e', error: true);
      return false;
    }
  }

  Future<void> _explain(bool analyze) async {
    if (d.running || !await _ensureConnected()) return;
    final sql = _currentSql();
    if (sql.isEmpty || !mounted) return;
    if (analyze && isWrite(sql) && !await confirm(context, 'Explain analyze', message: 'Analyze RUNS the statement to measure it. What it changes is rolled back afterwards.', ok: 'Run and measure')) return;
    try {
      final plan = asMap(await m.api.post('${m.base(d.connId!)}/explain', {'db': ?d.db, 'sql': sql, 'analyze': analyze}));
      d.results.removeWhere((r) => r.plan != null);
      d.results.add(EdResult.plan(plan['analyzed'] == true ? 'Plan (measured)' : 'Plan', plan));
      d.active = d.results.length - 1;
      if (mounted && Breakpoint.of(context).isCompact) d.view = 'results';
    } catch (e) {
      d.log.add(LogLine(false, 'Explain: $e'));
      d.active = -1;
    }
    d.changed();
  }

  Future<void> _save() async {
    final text = d.ctl.text;
    try {
      if (d.script == null) {
        final name = TextEditingController(text: RegExp(r'^Script \d+$').hasMatch(d.title) ? '' : d.title);
        final saved = await formSheet<String>(
          context,
          title: 'Save script',
          ok: 'Save',
          fields: (ctx, set) => [Field('Name', name, autofocus: true), const Note('Scripts are saved as .sql files in the Neximus data folder and show up in the Scripts list.')],
          submit: (ctx) async => '${asMap(await m.api.put('/api/sql/scripts/${Uri.encodeComponent(name.text.trim())}', {'text': text, 'create': true}))['name']}',
        );
        if (saved == null) return;
        d.script = saved;
        d.title = saved;
      } else {
        await m.api.put('/api/sql/scripts/${Uri.encodeComponent(d.script!)}', {'text': text});
      }
      d.saved = text;
      d.changed();
      m.changedScripts();
      if (mounted) toast(context, 'Saved ${d.script}');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _bookmark() async {
    final sql = _currentSql();
    if (sql.isEmpty) {
      toast(context, 'Nothing to save: the editor is empty.');
      return;
    }
    final done = await saveQueryDialog(context, m, connId: d.connId, sql: sql);
    if (done != null && mounted) {
      toast(context, 'Saved the query ${done['name']}');
      m.changedSaved();
    }
  }

  Future<void> _fetchMore(EdResult r, bool all) async {
    if (d.running || r.cursor == null) return;
    d.running = true;
    d.changed();
    try {
      do {
        final res = asMap(await m.api.post('${m.base(d.connId!)}/more', {'tab': d.id, 'cursor': r.cursor, 'maxRows': all ? 5000 : d.limit}));
        r.grid!.append(asList(res['rows']));
        if (res['more'] != true) r.cursor = null;
        for (final extra in asList(res['extra']).map(asMap)) {
          if (extra['columns'] != null && d.results.length < _maxResults) {
            d.results.add(EdResult.grid('Result ${d.results.length + 1}', extra, r.statement, null, r.ms, GridData(asList(extra['columns']).map(asMap).toList(), asList(extra['rows']))));
          }
        }
      } while (all && r.cursor != null && r.grid!.loaded < 2000000 && mounted);
    } catch (e) {
      r.cursor = null;
      if (mounted) toast(context, '$e', error: true);
    }
    d.running = false;
    d.changed();
  }

  Map<String, dynamic> _editBody(EdResult r) {
    final e = asMap(r.set!['edit']);
    final names = r.grid!.names;
    final real = asList(e['columns']).map((x) => '$x').toList();
    return {'db': e['db'] ?? d.db, 'schema': e['schema'], 'name': e['name'], 'changes': r.grid!.changes(realNames: [for (var i = 0; i < names.length; i++) i < real.length ? real[i] : names[i]])};
  }

  Future<void> _saveEdits(EdResult r) async {
    if (r.grid!.changeCount == 0) return;
    final res = asMap(await m.api.post('${m.base(d.connId!)}/edits', _editBody(r)));
    if (mounted) toast(context, 'Saved ${plural(((res['applied'] as num?) ?? 0).toInt(), 'change')} to ${asMap(r.set!['edit'])['name']}');
    if (r.statement != null) await _execute([r.statement!]);
  }

  Future<void> _previewEdits(EdResult r) async {
    try {
      final res = asMap(await m.api.post('${m.base(d.connId!)}/edits', {..._editBody(r), 'preview': true}));
      if (mounted) await showStatements(context, title: 'Changes to save', intro: 'Save runs these in one transaction:', statements: asList(res['statements']).map((x) => '$x').toList());
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  // ----- the bar -----

  Widget _bar() {
    final nx = Nx.of(context);
    final c = conn;
    final connected = m.isConnected(d.connId);
    final meta = connected ? m.meta(d.connId) : null;
    final wide = Breakpoint.of(context).isWide;
    final dbs = meta?['hasDatabases'] == true ? m.databases(d.connId!) : null;
    final dbNames = asList(dbs?.data).map((x) => '${asMap(x)['name']}').toList();
    final db = d.db ?? '${meta?['defaultDb'] ?? ''}';
    if (db.isNotEmpty && !dbNames.contains(db)) dbNames.insert(0, db);
    final label = c == null
        ? 'no connection'
        : d.running
            ? 'running...'
            : d.tx
                ? 'transaction open'
                : connected
                    ? '${c['env'] == 'prod' ? 'PRODUCTION · ' : ''}${c['readOnly'] == true ? 'read-only' : 'connected'}'
                    : m.connecting('${c['id']}')
                        ? 'connecting...'
                        : 'not connected';
    final statusColor = d.running || d.tx ? nx.warn : !connected ? nx.muted : c?['env'] == 'prod' ? nx.bad : nx.good;
    return Padding(
      padding: const EdgeInsets.fromLTRB(8, 6, 8, 0),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
          SizedBox(
            width: wide ? 230 : 170,
            child: Pick<String>(
              label: '',
              dense: true,
              value: d.connId ?? '',
              items: [if (c == null) ('', 'Choose a connection'), for (final x in m.connections) ('${x['id']}', '${x['name']}${m.isConnected('${x['id']}') ? '  ●' : ''}')],
              onChanged: (v) {
                if (d.tx) {
                  toast(context, 'Commit or roll back the open transaction before switching the connection.', error: true);
                  return;
                }
                if (d.connId != null && d.everRan) m.api.post('${m.base(d.connId!)}/tab/close', {'tab': d.id}).catchError((_) => null);
                d.connId = v.isEmpty ? null : v;
                d.db = null;
                d.changed();
              },
            ),
          ),
          if (meta?['hasDatabases'] == true)
            SizedBox(
              width: wide ? 180 : 140,
              child: Pick<String>(
                label: '',
                dense: true,
                value: db,
                items: dbNames.isEmpty ? [('', '(default)')] : [for (final n in dbNames) (n, n)],
                onChanged: (v) {
                  if (d.tx) {
                    toast(context, 'Commit or roll back the open transaction before switching the database.', error: true);
                    return;
                  }
                  d.db = v.isEmpty ? null : v;
                  d.changed();
                },
              ),
            ),
          Text(label, style: TextStyle(fontSize: 12, color: statusColor)),
        ]),
        Row(children: [
          Expanded(
            child: SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: Row(children: [
                FilledButton.icon(onPressed: d.running || c == null ? null : () => _run('current'), icon: const Icon(Icons.play_arrow, size: 18), label: const Text('Run')),
                const Gap.h(6),
                OutlinedButton(onPressed: d.running || c == null ? null : () => _run('script'), child: const Text('Script')),
                const Gap.h(6),
                GestureDetector(onLongPress: () => _explain(true), child: OutlinedButton(onPressed: d.running || c == null ? null : () => _explain(false), child: const Text('Explain'))),
                if (d.running) ...[const Gap.h(6), FilledButton.tonal(onPressed: _cancel, child: const Text('Cancel'))],
                if (d.tx) ...[
                  const Gap.h(6),
                  FilledButton(style: FilledButton.styleFrom(backgroundColor: nx.good), onPressed: () => _endTx('commit'), child: const Text('Commit')),
                  const Gap.h(6),
                  OutlinedButton(onPressed: () => _endTx('rollback'), child: const Text('Rollback')),
                ],
              ]),
            ),
          ),
          PopupMenuButton<String>(
            tooltip: 'More',
            onSelected: (a) async {
              switch (a) {
                case 'auto':
                  if (!d.auto && d.tx && !await _endTx('commit')) return;
                  d.auto = !d.auto;
                  d.changed();
                case 'builder':
                  if (!await _ensureConnected() || !mounted) return;
                  final meta = m.meta(d.connId);
                  final sql = await queryBuilderDialog(context, m, connId: d.connId!, db: d.db ?? meta?['defaultDb']?.toString(), schemaDefault: '${meta?['defaultSchema'] ?? ''}');
                  if (sql != null) d.insert(sql);
                case 'ai':
                  if (!await _ensureConnected() || !mounted) return;
                  final sql = await aiDialog(context, m, connId: d.connId!, db: d.db, sql: _currentSql());
                  if (sql != null && sql.trim().isNotEmpty) d.insert(sql.trim());
                case 'bookmark':
                  _bookmark();
                case 'save':
                  _save();
                case 'analyze':
                  _explain(true);
                default:
                  if (a.startsWith('limit:')) {
                    d.limit = int.parse(a.substring(6));
                    d.changed();
                  }
              }
            },
            itemBuilder: (_) => [
              CheckedPopupMenuItem(value: 'auto', checked: d.auto, enabled: !d.running, child: const Text('Auto-commit')),
              const PopupMenuItem(value: 'analyze', child: Text('Explain analyze (runs it)')),
              const PopupMenuDivider(),
              for (final n in _limits) CheckedPopupMenuItem(value: 'limit:$n', checked: d.limit == n, child: Text('Rows fetched: $n')),
              const PopupMenuDivider(),
              const PopupMenuItem(value: 'builder', child: Text('Query builder')),
              const PopupMenuItem(value: 'ai', child: Text('AI helper')),
              const PopupMenuItem(value: 'bookmark', child: Text('★ Save the query')),
              PopupMenuItem(value: 'save', child: Text(d.script == null ? 'Save as script…' : (d.dirty ? 'Save script *' : 'Save script'))),
            ],
          ),
        ]),
      ]),
    );
  }

  Widget _editor() => Padding(
        padding: const EdgeInsets.fromLTRB(8, 6, 8, 6),
        child: CodeArea(controller: d.ctl, hint: 'SELECT * FROM ...', onChanged: (_) => d.changed(), language: 'sql'),
      );

  // ----- the results -----

  Widget _output() {
    final nx = Nx.of(context);
    if (d.log.isEmpty) {
      return Center(child: Padding(padding: const EdgeInsets.all(20), child: Text(d.running ? 'Running...' : 'Run a statement (the one at the cursor, or the selection), or the whole Script. Results show up here.', textAlign: TextAlign.center, style: TextStyle(color: nx.muted))));
    }
    return ListView.builder(
      padding: const EdgeInsets.all(10),
      itemCount: d.log.length,
      itemBuilder: (context, i) {
        final l = d.log[i];
        final color = l.notice ? nx.accent2 : l.ok ? nx.good : nx.bad;
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text(l.notice ? 'ⓘ' : l.ok ? '✓' : '✗', style: TextStyle(color: color, fontWeight: FontWeight.w700)),
            const Gap.h(8),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                SelectableText('${l.text}${l.at != null ? ' (${l.at})' : ''}${l.ms != null ? ' · ${fmtMs(l.ms)}' : ''}', style: TextStyle(fontWeight: l.summary ? FontWeight.w600 : null, color: l.ok ? nx.text : nx.bad)),
                if (l.detail != null) Text(l.detail!, style: TextStyle(fontSize: 12, color: nx.text2)),
                if (l.sql != null && !l.notice) Text(l.sql!.length > 160 ? '${l.sql!.substring(0, 160)}…' : l.sql!, style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 11.5, color: nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
              ]),
            ),
          ]),
        );
      },
    );
  }

  Widget _result(EdResult r) {
    if (r.plan != null) return PlanView(plan: r.plan!);
    final g = r.grid!;
    final foot = GridFoot(
      data: g,
      info: '${fmtCount(g.loaded)} row${g.loaded == 1 ? '' : 's'}${r.cursor != null ? ' fetched' : ''}${g.shown < g.loaded ? ' · ${fmtCount(g.shown)} match' : ''} · ${fmtMs(r.ms)}',
      leading: [
        if (r.cursor != null) TextButton(onPressed: () => _fetchMore(r, false), child: const Text('Fetch more')),
        if (r.cursor != null) TextButton(onPressed: () => _fetchMore(r, true), child: const Text('All')),
      ],
      onPreview: () => _previewEdits(r),
      onSave: () async {
        try {
          await _saveEdits(r);
        } catch (e) {
          if (mounted) toast(context, '$e', error: true);
        }
      },
      trailing: [
        IconButton(tooltip: 'Chart', onPressed: () => chartDialog(context, g.columns, g.rows), icon: const Icon(Icons.bar_chart)),
        IconButton(
          tooltip: 'Export',
          onPressed: r.statement == null ? null : () => exportDialog(context, m, connId: d.connId!, db: d.db, source: {'sql': r.statement!.sql}, name: d.title),
          icon: const Icon(Icons.download),
        ),
        IconButton(tooltip: 'Copy the rows shown', onPressed: () => copyText(context, g.asText(g.view)), icon: const Icon(Icons.copy)),
      ],
    );
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Expanded(child: Padding(padding: const EdgeInsets.fromLTRB(8, 6, 8, 0), child: DataGrid(data: g, onSave: () => _saveEdits(r)))),
      foot,
    ]);
  }

  Widget _results() {
    final nx = Nx.of(context);
    final chips = SizedBox(
      height: 44,
      child: ListView(scrollDirection: Axis.horizontal, padding: const EdgeInsets.fromLTRB(8, 6, 8, 0), children: [
        for (var i = 0; i < d.results.length; i++)
          Padding(
            padding: const EdgeInsets.only(right: 6),
            child: ChoiceChip(
              label: Text(d.results[i].grid != null ? '${d.results[i].label} · ${fmtCount(d.results[i].grid!.loaded)}${d.results[i].cursor != null ? '+' : ''}' : d.results[i].label),
              selected: d.active == i,
              onSelected: (_) {
                d.active = i;
                d.changed();
              },
            ),
          ),
        ChoiceChip(
          label: Text('Output${d.log.any((l) => !l.ok) ? ' !' : ''}', style: TextStyle(color: d.log.any((l) => !l.ok) ? nx.bad : null)),
          selected: d.active < 0,
          onSelected: (_) {
            d.active = -1;
            d.changed();
          },
        ),
        if (d.running) const Padding(padding: EdgeInsets.all(10), child: SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2))),
      ]),
    );
    final r = d.active >= 0 && d.active < d.results.length ? d.results[d.active] : null;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [chips, Expanded(child: r == null ? _output() : KeyedSubtree(key: ObjectKey(r), child: _result(r)))]);
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: Listenable.merge([m, d]),
      builder: (context, _) {
        return LayoutBuilder(builder: (context, c) {
          final split = c.maxWidth >= 720 && c.maxHeight >= 560;
          if (split) {
            return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              _bar(),
              Expanded(flex: 2, child: _editor()),
              const Divider(),
              Expanded(flex: 3, child: _results()),
            ]);
          }
          final nRes = d.results.where((r) => r.grid != null).length;
          return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            _bar(),
            Padding(
              padding: const EdgeInsets.fromLTRB(8, 6, 8, 0),
              child: Segments<String>(
                value: d.view,
                items: [('editor', 'Editor'), ('results', d.running ? 'Results · running' : nRes > 0 ? 'Results · $nRes' : (d.log.any((l) => !l.ok) ? 'Results · error' : 'Results'))],
                onChanged: (v) {
                  d.view = v;
                  d.changed();
                },
              ),
            ),
            Expanded(child: d.view == 'editor' ? _editor() : _results()),
          ]);
        });
      },
    );
  }
}
