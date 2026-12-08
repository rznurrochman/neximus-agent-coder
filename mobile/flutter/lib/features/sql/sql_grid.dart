// The result grid of the SQL menu (web/js/sql-grid.js), for a phone: rows built as they scroll into view, columns
// scrolling sideways in their box, a sticky header (tap: sort), a cell opens its value in full (JSON formatted,
// binary as hex; copy, filter), a row opens as a form. When the result has a key, edits are staged here (changed
// cells, new rows, deleted rows; highlighted) until the caller saves or discards them. Values are as the server
// sends them: big numbers as text, binary `{$bin, size}`, cut text `{$text, size}`.
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'dev_shared.dart';

bool _isObj(Object? v) => v is Map;

/// What a cell shows (one line).
String cellText(Object? v) {
  if (v == null) return 'NULL';
  if (v is Map) {
    if (v[r'$bin'] != null) {
      final hex = '${v[r'$bin']}';
      return '[${v['size']} bytes] ${hex.length > 48 ? '${hex.substring(0, 48)}…' : hex}';
    }
    final t = '${v[r'$text'] ?? ''}';
    return '${t.length > 300 ? t.substring(0, 300) : t}…';
  }
  final s = '$v';
  return s.length > 400 ? '${s.substring(0, 400)}…' : s.replaceAll('\n', '⏎');
}

/// The whole value as text (copy, the value view).
String fullText(Object? v) {
  if (v == null) return '';
  if (v is Map) return v[r'$bin'] != null ? '0x${v[r'$bin']}${((v['size'] as num?) ?? 0) * 2 > '${v[r'$bin']}'.length ? '…' : ''}' : '${v[r'$text'] ?? ''}';
  return '$v';
}

/// What a result allows to edit: the key columns, those that cannot be set, and each column's details.
class EditInfo {
  EditInfo({required this.key, required this.readonly, required this.meta});
  final List<int> key;
  final Set<int> readonly;
  /// per column index: {name, type, nullable, default, autoIncrement, generated, pk}
  final Map<int, Map<String, dynamic>> meta;

  /// From names (the server's `key`, `meta` with generated flags) over the result's columns.
  static EditInfo? of(List<String> names, List<dynamic>? key, List<dynamic>? meta) {
    if (key == null || key.isEmpty) return null;
    final k = key.map((x) => names.indexOf('$x')).toList();
    if (k.any((i) => i < 0)) return null;
    final m = <int, Map<String, dynamic>>{};
    final ro = <int>{};
    for (final x in (meta ?? const []).map(asMap)) {
      final i = names.indexOf('${x['name']}');
      if (i < 0) continue;
      m[i] = x;
      if (x['generated'] == true) ro.add(i);
    }
    return EditInfo(key: k, readonly: ro, meta: m);
  }
}

/// The rows of a grid and the edits staged on them.
class GridData extends ChangeNotifier {
  GridData(this.columns, List<dynamic> rows, {this.edit}) : rows = [for (final r in rows) [...asList(r)]] {
    base = this.rows.length;
    _rebuild();
  }
  final List<Map<String, dynamic>> columns;
  final List<List<dynamic>> rows;
  late int base;
  final EditInfo? edit;
  final Map<int, Map<int, Object?>> edits = {};
  final Set<int> deleted = {};
  bool editMode = false;
  String filter = '';
  int? sortCol;
  bool sortDesc = false;
  /// rows ticked (the table's Select mode)
  final Set<int> ticked = {};
  List<int> view = [];

  List<String> get names => [for (final c in columns) '${c['name']}'];
  bool get editable => edit != null;
  int get loaded => rows.length;
  int get shown => view.length;

  int get changeCount {
    var n = deleted.where((r) => r < base).length + (rows.length - base) - deleted.where((r) => r >= base).length;
    for (final e in edits.entries) {
      if (e.key < base && !deleted.contains(e.key) && e.value.isNotEmpty) n++;
    }
    return n;
  }

  Object? value(int ri, int c) {
    final e = edits[ri];
    if (e != null && e.containsKey(c)) return e[c];
    final r = rows[ri];
    return c < r.length ? r[c] : null;
  }

  bool isEdited(int ri, int c) => edits[ri]?.containsKey(c) == true;

  void _rebuild() {
    final f = filter.toLowerCase();
    view = [
      for (var i = 0; i < rows.length; i++)
        if (f.isEmpty || [for (var c = 0; c < columns.length; c++) cellText(value(i, c))].any((t) => t.toLowerCase().contains(f))) i,
    ];
    final sc = sortCol;
    if (sc != null) {
      int cmp(int a, int b) {
        final x = value(a, sc), y = value(b, sc);
        if (x == null || y == null) return (x == null ? 1 : 0) - (y == null ? 1 : 0);
        if (x is num && y is num) return x.compareTo(y);
        final nx = num.tryParse('$x'), ny = num.tryParse('$y');
        if (nx != null && ny != null) return nx.compareTo(ny);
        return cellText(x).compareTo(cellText(y));
      }

      view.sort((a, b) => sortDesc ? cmp(b, a) : cmp(a, b));
    }
  }

  void setFilter(String f) {
    filter = f;
    _rebuild();
    notifyListeners();
  }

  /// Sorts here (a result of the editor).
  void sortBy(int? c, bool desc) {
    sortCol = c;
    sortDesc = desc;
    _rebuild();
    notifyListeners();
  }

  void append(List<dynamic> more) {
    final shift = more.length;
    rows.insertAll(base, [for (final r in more) [...asList(r)]]);
    final moved = {for (final e in edits.entries) (e.key >= base ? e.key + shift : e.key): e.value};
    edits
      ..clear()
      ..addAll(moved);
    final del = {for (final r in deleted) r >= base ? r + shift : r};
    deleted
      ..clear()
      ..addAll(del);
    base += shift;
    _rebuild();
    notifyListeners();
  }

  /// Stages a value; false when that cell cannot change.
  bool set(int ri, int c, Object? v) {
    final e = edit;
    if (e == null || e.readonly.contains(c) || deleted.contains(ri)) return false;
    final orig = ri < base && c < rows[ri].length ? rows[ri][c] : null;
    if (ri < base && _isObj(orig)) return false;
    final same = ri < base && (v == orig || (v != null && orig != null && '$v' == '$orig'));
    if (same) {
      edits[ri]?.remove(c);
      if (edits[ri]?.isEmpty == true) edits.remove(ri);
    } else {
      edits.putIfAbsent(ri, () => {})[c] = v;
    }
    _rebuild();
    notifyListeners();
    return true;
  }

  void addRow({int? copyOf}) {
    final r = List<dynamic>.filled(columns.length, null);
    rows.add(r);
    final ri = rows.length - 1;
    if (copyOf != null) {
      final e = edit;
      for (var c = 0; c < columns.length; c++) {
        final v = value(copyOf, c);
        final m = e?.meta[c];
        if (e != null && (e.readonly.contains(c) || m?['autoIncrement'] == true || (e.key.contains(c) && m?['autoIncrement'] == true))) continue;
        if (v != null && !_isObj(v)) edits.putIfAbsent(ri, () => {})[c] = '$v';
      }
    }
    editMode = true;
    _rebuild();
    notifyListeners();
  }

  void toggleDelete(int ri) {
    if (deleted.contains(ri)) {
      deleted.remove(ri);
    } else {
      deleted.add(ri);
    }
    editMode = true;
    _rebuild();
    notifyListeners();
  }

  void discard() {
    rows.removeRange(base, rows.length);
    edits.clear();
    deleted.clear();
    _rebuild();
    notifyListeners();
  }

  /// [{type: update, key, set} | {type: insert, values} | {type: delete, key}] by column name.
  List<Map<String, dynamic>> changes({List<String>? realNames}) {
    final e = edit;
    if (e == null) return [];
    final nm = realNames ?? names;
    Map<String, Object?> keyOf(int ri) => {for (final c in e.key) nm[c]: rows[ri][c]};
    final out = <Map<String, dynamic>>[];
    for (final ri in deleted) {
      if (ri < base) out.add({'type': 'delete', 'key': keyOf(ri)});
    }
    for (final en in edits.entries) {
      if (en.key >= base || deleted.contains(en.key) || en.value.isEmpty) continue;
      out.add({'type': 'update', 'key': keyOf(en.key), 'set': {for (final x in en.value.entries) nm[x.key]: x.value}});
    }
    for (var ri = base; ri < rows.length; ri++) {
      if (deleted.contains(ri)) continue;
      out.add({'type': 'insert', 'values': {for (final x in (edits[ri] ?? const {}).entries) nm[x.key]: x.value}});
    }
    return out;
  }

  /// Rows as tab-separated text (with the header) or JSON.
  String asText(List<int> ris, {bool json = false}) {
    if (json) {
      return prettyJson([
        for (final ri in ris) {for (var c = 0; c < columns.length; c++) names[c]: _isObj(value(ri, c)) ? fullText(value(ri, c)) : value(ri, c)},
      ]);
    }
    String clean(Object? v) => v == null ? 'NULL' : fullText(v).replaceAll(RegExp(r'[\t\r\n]+'), ' ');
    return [names.join('\t'), for (final ri in ris) [for (var c = 0; c < columns.length; c++) clean(value(ri, c))].join('\t')].join('\n');
  }

  void changed() => notifyListeners();
}

/// The grid of a [GridData].
class DataGrid extends StatefulWidget {
  const DataGrid({super.key, required this.data, this.onSort, this.cellMenu, this.selecting = false, this.onSave});
  final GridData data;
  /// a sort asked by a tap on a header: null sorts here (a result), else the caller loads again (a table)
  final void Function(String? column, bool desc)? onSort;
  /// extra actions of a cell (Filter = this value)
  final List<PageAction> Function(int ri, int c)? cellMenu;
  /// rows show a check box (the table's Select mode)
  final bool selecting;
  /// the row form's Save (stages, then saves at once)
  final Future<void> Function()? onSave;
  @override
  State<DataGrid> createState() => _DataGridState();
}

class _DataGridState extends State<DataGrid> {
  final _h = ScrollController();
  late List<double> _widths = _measure();
  static const _rowH = 34.0;
  static const _gutter = 52.0;

  GridData get d => widget.data;

  @override
  void didUpdateWidget(DataGrid old) {
    super.didUpdateWidget(old);
    if (old.data != widget.data) _widths = _measure();
  }

  @override
  void dispose() {
    _h.dispose();
    super.dispose();
  }

  List<double> _measure() {
    final cols = widget.data.columns;
    return [
      for (var c = 0; c < cols.length; c++)
        () {
          var len = '${cols[c]['name']}'.length + 2;
          for (var r = 0; r < widget.data.rows.length && r < 60; r++) {
            final t = cellText(widget.data.value(r, c));
            if (t.length > len) len = t.length;
          }
          return (len * 7.4 + 22).clamp(64.0, 300.0);
        }(),
    ];
  }

  void _sortTap(int c) {
    final name = '${d.columns[c]['name']}';
    var desc = false;
    String? col = name;
    if (d.sortCol == c) {
      if (!d.sortDesc) {
        desc = true;
      } else {
        col = null;
      }
    }
    if (widget.onSort != null) {
      d.sortCol = col == null ? null : c;
      d.sortDesc = desc;
      widget.onSort!(col, desc);
    } else {
      d.sortBy(col == null ? null : c, desc);
    }
  }

  Future<void> _cell(int ri, int c) async {
    final v = d.value(ri, c);
    final col = d.columns[c];
    final e = d.edit;
    final canEdit = e != null && d.editMode && !e.readonly.contains(c) && !d.deleted.contains(ri) && !(ri < d.base && _isObj(d.rows[ri][c]));
    if (canEdit) {
      await _editCell(ri, c);
      return;
    }
    final binary = v is Map && v[r'$bin'] != null;
    var text = v == null ? 'NULL' : fullText(v);
    var kind = binary ? '${v['size']} bytes' : v == null ? 'NULL' : '${text.length} characters';
    if (!binary && v != null && RegExp(r'^\s*[\[{]').hasMatch(text)) {
      try {
        text = prettyJson(jsonDecode(text));
        kind += ' · JSON';
      } catch (_) {}
    }
    if (binary) {
      final hex = '${v[r'$bin']}';
      final lines = <String>[];
      for (var i = 0; i < hex.length; i += 32) {
        final part = hex.substring(i, (i + 32).clamp(0, hex.length));
        lines.add([for (var j = 0; j < part.length; j += 2) part.substring(j, (j + 2).clamp(0, part.length))].join(' '));
      }
      text = lines.join('\n');
    }
    final extra = widget.cellMenu?.call(ri, c) ?? const <PageAction>[];
    await showTextSheet(context, '${col['name']}', text, intro: '${col['type'] ?? ''} · $kind', extra: [
      ...extra,
      if (e != null) PageAction(Icons.edit, d.editMode ? 'Edit' : 'Edit (switches to edit mode)', () {
        Navigator.of(context).pop();
        d.editMode = true;
        d.changed();
        _editCell(ri, c);
      }),
      PageAction(Icons.view_agenda_outlined, 'Row', () {
        Navigator.of(context).pop();
        rowForm(context, d, ri, onSave: widget.onSave);
      }),
    ]);
  }

  Future<void> _editCell(int ri, int c) async {
    final v = d.value(ri, c);
    final info = d.edit?.meta[c];
    final ctl = TextEditingController(text: v == null ? '' : fullText(v));
    var isNull = v == null;
    final nullable = info?['nullable'] != false && !(d.edit?.key.contains(c) ?? false);
    final r = await formSheet<(bool, String)>(
      context,
      title: '${d.columns[c]['name']}',
      ok: 'Stage',
      fields: (ctx, set) => [
        Note('${info?['type'] ?? d.columns[c]['type'] ?? ''}${info?['nullable'] == false ? ' · required' : ''}${'${info?['default'] ?? ''}'.isNotEmpty ? ' · default ${info!['default']}' : ''}'),
        MonoField(controller: ctl, minLines: 1, maxLines: 10, readOnly: isNull),
        if (nullable) Check('NULL', isNull, (x) => set(() => isNull = x)),
      ],
      submit: (ctx) async => (isNull, ctl.text),
    );
    if (r == null) return;
    // an empty, untouched NULL / unset cell stays NULL / unset
    if (!r.$1 && r.$2.isEmpty && v == null) return;
    if (!d.set(ri, c, r.$1 ? null : r.$2) && mounted) toast(context, 'This cell cannot be changed here.', error: true);
  }

  Future<void> _rowActions(int ri) async {
    final e = d.edit;
    await showActions(context, title: ri >= d.base ? 'New row' : 'Row ${d.view.indexOf(ri) + 1}', actions: [
      PageAction(Icons.view_agenda_outlined, e == null ? 'View the row' : 'Edit the row', () => rowForm(context, d, ri, onSave: widget.onSave)),
      PageAction(Icons.copy, 'Copy (tab-separated)', () => copyText(context, d.asText([ri]))),
      PageAction(Icons.data_object, 'Copy as JSON', () => copyText(context, d.asText([ri], json: true))),
      if (e != null) PageAction(Icons.control_point_duplicate, 'Duplicate row', () => d.addRow(copyOf: ri)),
      if (e != null) PageAction(Icons.delete_outline, d.deleted.contains(ri) ? 'Keep the row (undo delete)' : 'Delete row', () => d.toggleDelete(ri), primary: !d.deleted.contains(ri)),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return AnimatedBuilder(
      animation: d,
      builder: (context, _) {
        if (d.columns.isEmpty) return const Center(child: Text('No columns'));
        final total = _gutter + _widths.fold<double>(0, (a, b) => a + b);
        final headStyle = TextStyle(fontWeight: FontWeight.w600, fontSize: 12, color: nx.text);
        const cellStyle = TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12);
        final header = Container(
          height: 40,
          decoration: BoxDecoration(color: nx.panel2, border: Border(bottom: BorderSide(color: nx.line))),
          child: Row(children: [
            SizedBox(width: _gutter, child: Center(child: Text('#', style: TextStyle(color: nx.muted, fontSize: 11)))),
            for (var c = 0; c < d.columns.length; c++)
              InkWell(
                onTap: () => _sortTap(c),
                child: Container(
                  width: _widths[c],
                  padding: const EdgeInsets.symmetric(horizontal: 6),
                  decoration: BoxDecoration(border: Border(left: BorderSide(color: nx.line))),
                  child: Row(children: [
                    if (d.edit?.key.contains(c) == true) Icon(Icons.key, size: 12, color: nx.warn),
                    Expanded(
                      child: Column(mainAxisAlignment: MainAxisAlignment.center, crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Text('${d.columns[c]['name']}', style: headStyle, overflow: TextOverflow.ellipsis),
                        Text('${d.columns[c]['type'] ?? ''}', style: TextStyle(fontSize: 10, color: nx.muted), overflow: TextOverflow.ellipsis),
                      ]),
                    ),
                    if (d.sortCol == c) Icon(d.sortDesc ? Icons.arrow_downward : Icons.arrow_upward, size: 14, color: nx.accent),
                  ]),
                ),
              ),
          ]),
        );
        final body = ListView.builder(
          itemExtent: _rowH,
          itemCount: d.view.length,
          itemBuilder: (context, vi) {
            final ri = d.view[vi];
            final isNew = ri >= d.base;
            final gone = d.deleted.contains(ri);
            final ticked = d.ticked.contains(ri);
            final bg = gone
                ? nx.bad.withValues(alpha: 0.12)
                : isNew
                    ? nx.good.withValues(alpha: 0.10)
                    : ticked
                        ? nx.accentSoft
                        : (vi.isOdd ? nx.panel2.withValues(alpha: 0.5) : null);
            return Container(
              color: bg,
              child: Row(children: [
                InkWell(
                  onTap: widget.selecting && !isNew
                      ? () {
                          ticked ? d.ticked.remove(ri) : d.ticked.add(ri);
                          d.changed();
                        }
                      : () => _rowActions(ri),
                  child: SizedBox(
                    width: _gutter,
                    height: _rowH,
                    child: widget.selecting && !isNew
                        ? Checkbox(
                            value: ticked,
                            visualDensity: VisualDensity.compact,
                            onChanged: (v) {
                              v == true ? d.ticked.add(ri) : d.ticked.remove(ri);
                              d.changed();
                            },
                          )
                        : Center(child: Text(isNew ? '+' : '${vi + 1}', style: TextStyle(fontSize: 11, color: nx.muted))),
                  ),
                ),
                for (var c = 0; c < d.columns.length; c++)
                  InkWell(
                    onTap: () => _cell(ri, c),
                    onLongPress: () => _rowActions(ri),
                    child: Container(
                      width: _widths[c],
                      height: _rowH,
                      alignment: Alignment.centerLeft,
                      padding: const EdgeInsets.symmetric(horizontal: 6),
                      decoration: BoxDecoration(
                        color: d.isEdited(ri, c) ? nx.warn.withValues(alpha: 0.18) : null,
                        border: Border(left: BorderSide(color: nx.line.withValues(alpha: 0.6))),
                      ),
                      child: Builder(builder: (context) {
                        final v = d.value(ri, c);
                        final isNum = v is num;
                        return Text(
                          cellText(v),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          textAlign: isNum ? TextAlign.right : TextAlign.left,
                          style: cellStyle.copyWith(
                            color: v == null ? nx.muted : (_isObj(v) ? nx.accent2 : nx.text),
                            fontStyle: v == null ? FontStyle.italic : null,
                            decoration: gone ? TextDecoration.lineThrough : null,
                          ),
                        );
                      }),
                    ),
                  ),
              ]),
            );
          },
        );
        return Container(
          decoration: BoxDecoration(border: Border.all(color: nx.line), borderRadius: BorderRadius.circular(6)),
          clipBehavior: Clip.antiAlias,
          child: Scrollbar(
            controller: _h,
            child: SingleChildScrollView(
              controller: _h,
              scrollDirection: Axis.horizontal,
              child: SizedBox(
                width: total,
                child: Column(children: [
                  header,
                  Expanded(child: d.view.isEmpty ? Center(child: Text(d.rows.isEmpty ? 'No rows' : 'No row matches the filter', style: TextStyle(color: nx.muted))) : body),
                ]),
              ),
            ),
          ),
        );
      },
    );
  }
}

/// One row as a form: a field per column with its name, type and flags. Changes are staged (the grid switches to
/// edit mode); Save also saves them at once. Without a key the form only shows the row.
Future<void> rowForm(BuildContext context, GridData d, int? ri, {Future<void> Function()? onSave}) async {
  final adding = ri == null;
  final e = d.edit;
  final canEdit = e != null && (adding || !d.deleted.contains(ri));
  final ctls = <int, TextEditingController>{};
  final nulls = <int, bool>{};
  final dirty = <int>{};
  for (var c = 0; c < d.columns.length; c++) {
    final v = adding ? null : d.value(ri, c);
    ctls[c] = TextEditingController(text: v == null ? '' : fullText(v));
    nulls[c] = !adding && v == null;
  }
  var find = '';
  Future<(bool,)?> apply(bool save) async {
    var target = ri;
    if (adding) {
      d.addRow();
      target = d.rows.length - 1;
    }
    for (final c in dirty) {
      d.set(target!, c, nulls[c]! ? null : ctls[c]!.text);
    }
    d.editMode = true;
    d.changed();
    if (save && onSave != null) await onSave();
    return (true,);
  }

  await showForm<void>(context, title: adding ? 'Add row' : '${canEdit ? 'Edit' : 'View'} row', builder: (ctx) {
    final nx = Nx.of(ctx);
    return StatefulBuilder(builder: (ctx, set) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        if (e == null) const Note('This result cannot be edited (no key, a view, or a read-only connection); the form only shows the row.'),
        if (e != null && !d.editMode) const Note('The result is in read-only mode: applying switches it to edit mode with these changes staged.'),
        if (d.columns.length > 6) SearchField(hint: 'Find a column (${d.columns.length})', onChanged: (v) => set(() => find = v.trim().toLowerCase())),
        const Gap(8),
        for (var c = 0; c < d.columns.length; c++)
          if (find.isEmpty || '${d.columns[c]['name']}'.toLowerCase().contains(find))
            Builder(builder: (ctx) {
              final info = e?.meta[c];
              final v = adding ? null : d.value(ri, c);
              final special = _isObj(v);
              final isKey = e?.key.contains(c) == true;
              final locked = !canEdit || e.readonly.contains(c) || special || (adding && info?['generated'] == true);
              final flags = [
                if (isKey) 'key',
                if (info?['autoIncrement'] == true) 'auto',
                if (info?['generated'] == true) 'generated',
                if (info?['nullable'] == false) 'required',
                if ('${info?['default'] ?? ''}'.isNotEmpty) 'default ${info!['default']}',
                if (special) (v as Map)[r'$bin'] != null ? 'binary' : 'cut off',
              ];
              final type = '${info?['type'] ?? d.columns[c]['type'] ?? ''}';
              final long = ctls[c]!.text.contains('\n') || ctls[c]!.text.length > 80 || RegExp('json|xml', caseSensitive: false).hasMatch(type);
              return Padding(
                padding: const EdgeInsets.only(bottom: 10),
                child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                  Wrap(spacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
                    Text('${d.columns[c]['name']}', style: const TextStyle(fontWeight: FontWeight.w600)),
                    Text(type.isEmpty ? 'unknown type' : type, style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 11, color: nx.muted)),
                    for (final f in flags) Text(f, style: TextStyle(fontSize: 11, color: isKey && f == 'key' ? nx.warn : nx.accent2)),
                  ]),
                  TextField(
                    controller: ctls[c],
                    readOnly: locked,
                    enabled: !nulls[c]!,
                    minLines: 1,
                    maxLines: long ? 8 : 1,
                    keyboardType: d.columns[c]['cat'] == 'num' ? const TextInputType.numberWithOptions(decimal: true, signed: true) : null,
                    style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13),
                    decoration: InputDecoration(isDense: true, hintText: adding ? (info?['autoIncrement'] == true || info?['generated'] == true ? '(set by the database)' : '${info?['default'] ?? ''}'.isNotEmpty ? '(default)' : '') : (v == null && !nulls[c]! ? '(not set)' : null)),
                    onChanged: (_) => dirty.add(c),
                  ),
                  if (!locked && !isKey && info?['nullable'] != false)
                    Check('NULL', nulls[c]!, (x) => set(() {
                          nulls[c] = x;
                          dirty.add(c);
                        })),
                ]),
              );
            }),
        Buttons([
          TextButton(onPressed: () => Navigator.pop(ctx), child: Text(canEdit ? 'Cancel' : 'Close')),
          if (canEdit)
            OutlinedButton(
              onPressed: () async {
                await apply(false);
                if (ctx.mounted) Navigator.pop(ctx);
              },
              child: const Text('Apply (stage)'),
            ),
          if (canEdit && onSave != null)
            FilledButton(
              onPressed: () async {
                try {
                  await apply(true);
                  if (ctx.mounted) Navigator.pop(ctx);
                } catch (err) {
                  if (ctx.mounted) toast(ctx, '$err', error: true);
                }
              },
              child: const Text('Save'),
            ),
        ], end: true),
      ]);
    });
  });
}

/// The footer of a grid: what is loaded, the edit switch and its actions, the filter.
class GridFoot extends StatelessWidget {
  const GridFoot({super.key, required this.data, required this.info, this.leading = const [], this.trailing = const [], this.onPreview, this.onSave, this.notEditable});
  final GridData data;
  final String info;
  final List<Widget> leading, trailing;
  final VoidCallback? onPreview;
  final Future<void> Function()? onSave;
  /// why it cannot be edited (shown instead of the switch)
  final String? notEditable;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return AnimatedBuilder(
      animation: data,
      builder: (context, _) {
        final n = data.changeCount;
        final wide = Breakpoint.of(context).isWide;
        return Padding(
          padding: const EdgeInsets.fromLTRB(8, 4, 8, 4),
          child: Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
            Text(info, style: TextStyle(fontSize: 12, color: nx.muted)),
            ...leading,
            if (data.editable)
              Segments<bool>(
                value: data.editMode,
                items: const [(false, 'Read only'), (true, 'Edit')],
                onChanged: (v) {
                  if (!v && n > 0) {
                    toast(context, 'Save or cancel the ${plural(n, 'staged change')} first.', error: true);
                    return;
                  }
                  data.editMode = v;
                  data.changed();
                },
              )
            else if (notEditable != null)
              Text('not editable: $notEditable', style: TextStyle(fontSize: 11.5, color: nx.muted)),
            if (data.editable && data.editMode) ...[
              IconButton(tooltip: 'Add a row', onPressed: () => rowForm(context, data, null, onSave: onSave), icon: const Icon(Icons.add_box_outlined)),
              if (onPreview != null) TextButton(onPressed: n > 0 ? onPreview : null, child: const Text('SQL')),
              FilledButton(onPressed: n > 0 && onSave != null ? () => onSave!() : null, child: Text(n > 0 ? 'Save ($n)' : 'Save')),
              TextButton(onPressed: n > 0 ? data.discard : null, child: const Text('Cancel')),
            ],
            SizedBox(
              width: wide ? 200 : 150,
              child: TextField(
                style: const TextStyle(fontSize: 12.5),
                decoration: const InputDecoration(hintText: 'Filter these rows', isDense: true, prefixIcon: Icon(Icons.filter_list, size: 18)),
                onChanged: data.setFilter,
              ),
            ),
            ...trailing,
          ]),
        );
      },
    );
  }
}
