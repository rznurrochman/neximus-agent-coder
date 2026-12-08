// The MongoDB browser (web/js/nosql.js buildMongo): find documents of the collection picked (filter, sort,
// projection, skip, limit, pages), as cards or a table; a document opens as extended JSON to edit (replace), copy,
// delete; documents inserted; ticked ones deleted together; the indexes of the collection.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/code_lang.dart';
import '../sql/dev_shared.dart';
import 'nosql_model.dart';

class MongoBrowser extends StatefulWidget {
  const MongoBrowser({super.key, required this.model, required this.id});
  final NosqlModel model;
  final String id;
  @override
  State<MongoBrowser> createState() => _MongoBrowserState();
}

class _MongoBrowserState extends State<MongoBrowser> {
  // (extended JSON with bare keys: coloured as JavaScript)
  final _filter = HighlightController(language: 'javascript');
  final _sort = HighlightController(language: 'javascript');
  final _proj = HighlightController(language: 'javascript');
  final _skip = TextEditingController(text: '0');
  final _limit = TextEditingController(text: '50');
  String _sub = 'docs';
  String _view = 'cards';
  bool _more = false;
  Map<String, dynamic> _res = {'docs': [], 'columns': []};
  String _info = '';
  bool _finding = false;
  final Set<String> _ticked = {};
  List<Map<String, dynamic>>? _indexes;
  String? _idxError;
  String _where = '';
  NosqlModel get m => widget.model;
  NsSel get sel => m.sel(widget.id);

  @override
  void initState() {
    super.initState();
    m.addListener(_selChanged);
    WidgetsBinding.instance.addPostFrameCallback((_) => _find());
  }

  @override
  void dispose() {
    m.removeListener(_selChanged);
    super.dispose();
  }

  String get _key => '${sel.db}|${sel.coll ?? ''}';

  void _selChanged() {
    if (_key != _where && mounted) {
      _skip.text = '0';
      _ticked.clear();
      _indexes = null;
      _find();
      if (_sub == 'idx') _loadIdx();
    }
  }

  List<Map<String, dynamic>> get _docs => asList(_res['docs']).map(asMap).toList();

  Future<void> _find() async {
    _where = _key;
    if (sel.coll == null) {
      setState(() {
        _res = {'docs': [], 'columns': []};
        _info = '';
      });
      return;
    }
    setState(() {
      _finding = true;
      _info = 'Finding...';
    });
    final skip = int.tryParse(_skip.text) ?? 0;
    try {
      _res = asMap(await m.api.post('${m.base(widget.id)}/find', {
        'db': '${sel.db}',
        'coll': sel.coll,
        'filter': _filter.text,
        'sort': _sort.text,
        'projection': _proj.text,
        'skip': skip,
        'limit': int.tryParse(_limit.text) ?? 50,
      }));
      final n = _docs.length;
      final count = _res['count'] as num?;
      _info = n > 0 ? '${skip + 1}–${skip + n}${count != null ? ' of ${fmtCount(count)}' : ''}' : (count ?? 0) > 0 ? 'none here (of $count)' : 'no documents';
    } catch (e) {
      _res = {'docs': [], 'columns': []};
      _info = '$e';
    }
    _ticked.clear();
    if (mounted) setState(() => _finding = false);
  }

  void _page(int dir) {
    final lim = int.tryParse(_limit.text) ?? 50;
    _skip.text = '${((int.tryParse(_skip.text) ?? 0) + dir * lim).clamp(0, 1 << 40)}';
    _find();
  }

  String _did(int i) => '${_docs[i]['id'] ?? '#$i'}';

  Future<void> _insert() async {
    if (sel.coll == null) {
      toast(context, 'Pick a collection first.', error: true);
      return;
    }
    if (!await m.mayWrite(context, widget.id, 'Insert documents?')) return;
    if (!mounted) return;
    final text = HighlightController(text: '{\n  \n}', language: 'javascript');
    final r = await formSheet<Map<String, dynamic>>(
      context,
      title: 'Insert into ${sel.db}.${sel.coll}',
      ok: 'Insert',
      fields: (ctx, set) => [
        const Note('One document, or an array of documents (extended JSON: ObjectId("..."), ISODate("..."), NumberLong(...)).'),
        MonoField(controller: text, minLines: 8, maxLines: 20),
      ],
      submit: (ctx) async => asMap(await m.api.post('${m.base(widget.id)}/docs/insert', {'db': '${sel.db}', 'coll': sel.coll, 'text': text.text, 'many': text.text.trim().startsWith('[')})),
    );
    if (r != null && mounted) {
      toast(context, '${plural((r['inserted'] as num?)?.toInt() ?? 0, 'document')} inserted');
      _find();
    }
  }

  Future<void> _deleteDocs(List<String> ids) async {
    final ok = ids.where((i) => !i.startsWith('#')).toList();
    if (ok.isEmpty) {
      toast(context, 'These documents have no _id.', error: true);
      return;
    }
    if (!await confirm(context, 'Delete ${plural(ok.length, 'document')}', message: 'Each document is deleted by its _id. This cannot be undone.\nFrom ${sel.db}.${sel.coll}.', ok: 'Delete', danger: true)) return;
    if (!mounted || !await m.mayWrite(context, widget.id, 'Delete documents?')) return;
    if (!mounted) return;
    await bulkRun(context, title: 'Deleting documents', ids: ok, run: (chunk) async => asList(asMap(await m.api.post('${m.base(widget.id)}/bulk', {'action': 'doc.delete', 'db': '${sel.db}', 'coll': sel.coll, 'ids': chunk}))['results']));
    _find();
  }

  void _openDoc(int i) {
    final d = _docs[i];
    pushPage(context, d['id'] != null ? '_id ${asMap(d['cells'])['_id'] ?? ''}' : 'Document ${i + 1}', (ctx) => _DocEditor(model: m, id: widget.id, db: '${sel.db}', coll: sel.coll!, doc: d, onDone: _find, onDelete: () => _deleteDocs([_did(i)])));
  }

  Future<void> _loadIdx() async {
    if (sel.coll == null) {
      setState(() => _indexes = []);
      return;
    }
    try {
      final l = asList(await m.api.get('${m.base(widget.id)}/indexes', query: {'db': '${sel.db}', 'coll': sel.coll})).map(asMap).toList();
      if (mounted) {
        setState(() {
          _indexes = l;
          _idxError = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _idxError = '$e');
    }
  }

  Future<void> _newIndex() async {
    if (!await m.mayWrite(context, widget.id, 'Create an index?')) return;
    if (!mounted) return;
    final keys = HighlightController(text: '{ field: 1 }', language: 'javascript');
    final options = HighlightController(text: '{ }', language: 'javascript');
    final r = await formSheet<Map<String, dynamic>>(
      context,
      title: 'New index on ${sel.coll}',
      ok: 'Create',
      fields: (ctx, set) => [Field('Keys', keys, mono: true), Field('Options', options, mono: true, hint: '{ unique: true, name: "by_email", expireAfterSeconds: 3600 }')],
      submit: (ctx) async => asMap(await m.api.post('${m.base(widget.id)}/indexes/create', {'db': '${sel.db}', 'coll': sel.coll, 'keys': keys.text, 'options': options.text})),
    );
    if (r != null && mounted) {
      toast(context, 'Index ${r['name']} created');
      _loadIdx();
    }
  }

  Future<void> _dropIndex(String name) async {
    if (!await confirm(context, 'Drop index', message: 'Drop the index $name?', ok: 'Drop', danger: true)) return;
    if (!mounted || !await m.mayWrite(context, widget.id, 'Drop an index?')) return;
    if (!mounted) return;
    await run(context, () => m.api.post('${m.base(widget.id)}/indexes/drop', {'db': '${sel.db}', 'coll': sel.coll, 'name': name}), done: 'Dropped $name');
    _loadIdx();
  }

  Widget _query() {
    final wide = Breakpoint.of(context).isWide;
    final filter = TextField(
      controller: _filter,
      autocorrect: false,
      enableSuggestions: false,
      style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13),
      decoration: InputDecoration(hintText: 'Filter { status: "active" }', prefixIcon: const Icon(Icons.filter_alt_outlined, size: 20), suffixIcon: IconButton(icon: const Icon(Icons.tune), tooltip: 'Sort, projection, skip, limit', onPressed: () => setState(() => _more = !_more))),
      onSubmitted: (_) {
        _skip.text = '0';
        _find();
      },
    );
    final opts = Wrap(spacing: 8, runSpacing: 8, children: [
      SizedBox(width: wide ? 200 : 160, child: Field('Sort', _sort, hint: '{ _id: -1 }', mono: true, onSubmitted: (_) => _find())),
      SizedBox(width: wide ? 220 : 180, child: Field('Projection', _proj, hint: '{ name: 1 }', mono: true, onSubmitted: (_) => _find())),
      SizedBox(width: 90, child: Field('Skip', _skip, number: true)),
      SizedBox(width: 90, child: Field('Limit', _limit, number: true)),
    ]);
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          Expanded(child: filter),
          const Gap.h(8),
          FilledButton(
            onPressed: _finding
                ? null
                : () {
                    _skip.text = '0';
                    _find();
                  },
            child: const Text('Find'),
          ),
        ]),
        if (_more || wide) Padding(padding: const EdgeInsets.only(top: 8), child: opts),
      ]),
    );
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final docs = _docs;
    final cols = asList(_res['columns']).map((x) => '$x').toList();
    final selecting = _ticked.isNotEmpty;
    final bar = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12),
      child: Row(children: [
        Flexible(
          child: Segments<String>(value: _sub, items: const [('docs', 'Documents'), ('idx', 'Indexes')], onChanged: (v) {
            setState(() => _sub = v);
            if (v == 'idx' && _indexes == null) _loadIdx();
          }),
        ),
        const Gap.h(8),
        if (_sub == 'docs') Flexible(child: Text(_info, style: TextStyle(fontSize: 12, color: nx.muted), overflow: TextOverflow.ellipsis)),
      ]),
    );
    if (sel.coll == null) {
      return const Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [Gap(30), EmptyState(icon: Icons.folder_open, title: 'Pick a collection', message: 'Choose a database and a collection above.')]);
    }
    if (_sub == 'idx') {
      final idx = _indexes;
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        const Gap(8),
        bar,
        Padding(padding: const EdgeInsets.fromLTRB(12, 6, 12, 0), child: Buttons([FilledButton.icon(onPressed: _newIndex, icon: const Icon(Icons.add, size: 18), label: const Text('Index')), IconButton(onPressed: _loadIdx, icon: const Icon(Icons.refresh))])),
        if (_idxError != null) Padding(padding: const EdgeInsets.symmetric(horizontal: 12), child: Note(_idxError!, error: true)),
        Expanded(
          child: idx == null
              ? const LoadingView()
              : ListView(children: [
                  for (final x in idx)
                    ListTile(
                      title: Text('${x['name']}', style: const TextStyle(fontWeight: FontWeight.w600)),
                      subtitle: Text('${x['keys']}${'${x['flags'] ?? ''}'.isNotEmpty ? '\n${x['flags']}' : ''}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12)),
                      trailing: x['name'] == '_id_' ? null : IconButton(tooltip: 'Drop', icon: Icon(Icons.delete_outline, color: nx.bad), onPressed: () => _dropIndex('${x['name']}')),
                    ),
                ]),
        ),
      ]);
    }
    Widget list;
    if (docs.isEmpty) {
      list = ListView(children: [const Gap(30), EmptyState(icon: Icons.description_outlined, title: _finding ? 'Finding...' : 'No documents')]);
    } else if (_view == 'table') {
      list = SingleChildScrollView(
        padding: const EdgeInsets.all(12),
        child: TextTable(
          columns: cols,
          rows: [for (final d in docs) [for (final c in cols) '${asMap(d['cells'])[c] ?? ''}']],
          onTap: _openDoc,
        ),
      );
    } else {
      list = ListView.builder(
        padding: const EdgeInsets.only(bottom: 24),
        itemCount: docs.length,
        itemBuilder: (context, i) {
          final d = docs[i];
          final id = _did(i);
          final ticked = _ticked.contains(id);
          return Card(
            color: ticked ? nx.accentSoft : null,
            child: InkWell(
              borderRadius: BorderRadius.circular(12),
              onTap: () => selecting ? setState(() => ticked ? _ticked.remove(id) : _ticked.add(id)) : _openDoc(i),
              onLongPress: () => setState(() => ticked ? _ticked.remove(id) : _ticked.add(id)),
              child: Padding(
                padding: const EdgeInsets.all(10),
                child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  if (selecting) Checkbox(value: ticked, onChanged: (v) => setState(() => v == true ? _ticked.add(id) : _ticked.remove(id))),
                  Expanded(child: Text('${d['shell']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12, height: 1.3), maxLines: 12, overflow: TextOverflow.ellipsis)),
                ]),
              ),
            ),
          );
        },
      );
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      _query(),
      const Gap(4),
      bar,
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8),
        child: Row(children: [
          IconButton(tooltip: 'Previous page', onPressed: (int.tryParse(_skip.text) ?? 0) > 0 ? () => _page(-1) : null, icon: const Icon(Icons.chevron_left)),
          IconButton(tooltip: 'Next page', onPressed: docs.isEmpty ? null : () => _page(1), icon: const Icon(Icons.chevron_right)),
          Flexible(child: Segments<String>(value: _view, items: const [('cards', 'JSON'), ('table', 'Table')], onChanged: (v) => setState(() => _view = v))),
          const Spacer(),
          IconButton(tooltip: 'Insert', onPressed: _insert, icon: const Icon(Icons.add_box_outlined)),
        ]),
      ),
      if (selecting)
        Container(
          color: nx.accentSoft,
          padding: const EdgeInsets.symmetric(horizontal: 12),
          child: Row(children: [
            Expanded(child: Text('${_ticked.length} selected', style: const TextStyle(fontWeight: FontWeight.w600))),
            TextButton(onPressed: () => setState(() => _ticked.addAll([for (var i = 0; i < docs.length; i++) _did(i)])), child: const Text('All')),
            TextButton(onPressed: () => setState(_ticked.clear), child: const Text('None')),
            TextButton(onPressed: () => _deleteDocs(_ticked.toList()), child: Text('Delete', style: TextStyle(color: nx.bad))),
          ]),
        ),
      Expanded(child: RefreshIndicator(onRefresh: _find, child: list)),
    ]);
  }
}

class _DocEditor extends StatefulWidget {
  const _DocEditor({required this.model, required this.id, required this.db, required this.coll, required this.doc, required this.onDone, required this.onDelete});
  final NosqlModel model;
  final String id, db, coll;
  final Map<String, dynamic> doc;
  final VoidCallback onDone;
  final Future<void> Function() onDelete;
  @override
  State<_DocEditor> createState() => _DocEditorState();
}

class _DocEditorState extends State<_DocEditor> {
  late final _text = HighlightController(text: '${widget.doc['text'] ?? ''}', language: 'javascript');
  NosqlModel get m => widget.model;

  Future<void> _save() async {
    if (widget.doc['id'] == null) {
      toast(context, 'This document has no _id: it cannot be replaced.', error: true);
      return;
    }
    if (!await m.mayWrite(context, widget.id, 'Replace the document?')) return;
    if (!mounted) return;
    final ok = await run(context, () => m.api.post('${m.base(widget.id)}/docs/replace', {'db': widget.db, 'coll': widget.coll, 'id': widget.doc['id'], 'text': _text.text}), done: 'Saved');
    if (ok != null) widget.onDone();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 6, 12, 0),
        child: Buttons([
          FilledButton.icon(onPressed: _save, icon: const Icon(Icons.save, size: 18), label: const Text('Save')),
          OutlinedButton.icon(onPressed: () => copyText(context, _text.text), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy')),
          OutlinedButton.icon(
            onPressed: () async {
              await widget.onDelete();
              if (context.mounted) Navigator.of(context).maybePop();
            },
            icon: Icon(Icons.delete_outline, size: 18, color: nx.bad),
            label: Text('Delete', style: TextStyle(color: nx.bad)),
          ),
        ]),
      ),
      Expanded(
        child: Padding(
          padding: const EdgeInsets.all(12),
          child: TextField(
            controller: _text,
            expands: true,
            maxLines: null,
            minLines: null,
            textAlignVertical: TextAlignVertical.top,
            autocorrect: false,
            enableSuggestions: false,
            style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, height: 1.35),
          ),
        ),
      ),
    ]);
  }
}
