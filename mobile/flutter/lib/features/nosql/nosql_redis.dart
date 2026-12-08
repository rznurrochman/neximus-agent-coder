// The Redis browser (web/js/nosql.js buildRedis): keys by SCAN (pattern, type), ticked keys deleted together, a key's
// value by its type (string / JSON, hash, list, set, sorted set, stream) with its items added, edited, deleted, its
// TTL, its name. Keys travel as text for showing and base64 ("b") to name them back exactly.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../sql/dev_shared.dart';
import 'nosql_model.dart';

const _types = ['', 'string', 'hash', 'list', 'set', 'zset', 'stream', 'ReJSON-RL'];

Color typeColor(BuildContext context, String t) {
  final nx = Nx.of(context);
  return switch (t) {
    'string' => nx.accent2,
    'hash' => const Color(0xFFA78BFA),
    'list' => nx.good,
    'set' => nx.warn,
    'zset' => const Color(0xFFF472B6),
    'stream' => const Color(0xFF2DD4BF),
    'ReJSON-RL' => const Color(0xFFFB923C),
    _ => nx.muted,
  };
}

class RedisBrowser extends StatefulWidget {
  const RedisBrowser({super.key, required this.model, required this.id});
  final NosqlModel model;
  final String id;
  @override
  State<RedisBrowser> createState() => _RedisBrowserState();
}

class _RedisBrowserState extends State<RedisBrowser> {
  final _pattern = TextEditingController();
  String _type = '';
  List<Map<String, dynamic>> _keys = [];
  String _cursor = '0';
  String _info = '';
  bool _scanning = false;
  String? _picked;
  final Set<String> _ticked = {};
  int? _db;
  NosqlModel get m => widget.model;
  int get db => m.sel(widget.id).db is int ? m.sel(widget.id).db as int : 0;

  @override
  void initState() {
    super.initState();
    m.addListener(_dbChanged);
    WidgetsBinding.instance.addPostFrameCallback((_) => _scan(true));
  }

  @override
  void dispose() {
    m.removeListener(_dbChanged);
    super.dispose();
  }

  void _dbChanged() {
    if (_db != null && _db != db && mounted) {
      setState(() {
        _picked = null;
        _ticked.clear();
      });
      _scan(true);
    }
  }

  Future<void> _scan(bool fresh) async {
    if (fresh) {
      _keys = [];
      _cursor = '0';
    }
    _db = db;
    setState(() {
      _scanning = true;
      _info = 'Scanning...';
    });
    try {
      final r = asMap(await m.api.get('${m.base(widget.id)}/keys', query: {'db': db, 'cursor': _cursor, 'pattern': _pattern.text, 'type': _type}));
      final seen = _keys.map((k) => asMap(k['key'])['b']).toSet();
      for (final k in asList(r['keys']).map(asMap)) {
        if (!seen.contains(asMap(k['key'])['b'])) _keys.add(k);
      }
      _keys.sort((a, b) => '${asMap(a['key'])['t']}'.compareTo('${asMap(b['key'])['t']}'));
      _cursor = '${r['cursor'] ?? '0'}';
      _info = '${plural(_keys.length, 'key')}${_cursor != '0' ? ' so far' : ''}';
    } catch (e) {
      _info = '$e';
    }
    if (mounted) setState(() => _scanning = false);
  }

  Future<void> _addKey() async {
    if (!await m.mayWrite(context, widget.id, 'Add a key?')) return;
    if (!mounted) return;
    var type = 'string';
    final key = TextEditingController();
    final a = TextEditingController();
    final b2 = TextEditingController();
    final ttl = TextEditingController();
    final r = await formSheet<String>(
      context,
      title: 'New key in db$db',
      ok: 'Create',
      fields: (ctx, set) {
        final two = {'hash': ['Field', 'Value'], 'zset': ['Member', 'Score'], 'stream': ['Field', 'Value']}[type];
        final al = two?[0] ?? (type == 'list' ? 'First item' : type == 'set' ? 'First member' : type == 'ReJSON-RL' ? 'JSON document' : 'Value');
        return [
          Field('Key', key, mono: true),
          Pick<String>(label: 'Type', value: type, items: [for (final t in _types.skip(1)) (t, t == 'ReJSON-RL' ? 'JSON (RedisJSON)' : t)], onChanged: (v) => set(() => type = v)),
          MonoField(controller: a, label: al, minLines: 2, maxLines: 8),
          const Gap(10),
          if (two != null) Field(two[1], b2, mono: true),
          Field('TTL in seconds (empty: no expiry)', ttl, number: true),
        ];
      },
      submit: (ctx) async {
        await m.api.post('${m.base(widget.id)}/key/create', {'db': db, 'key': key.text, 'type': type, 'a': a.text, 'b2': b2.text, 'ttl': int.tryParse(ttl.text.trim())});
        return key.text;
      },
    );
    if (r != null) {
      _pattern.text = r.replaceAllMapped(RegExp(r'[*?\[\]\\]'), (x) => '\\${x[0]}');
      _scan(true);
    }
  }

  Future<void> _deleteKeys(List<String> ids) async {
    if (ids.isEmpty) return;
    if (!await confirm(context, 'Delete ${plural(ids.length, 'key')}', message: 'The keys and their values are deleted (UNLINK). This cannot be undone.\nFrom db$db of ${m.conn(widget.id)?['name']}.', ok: 'Delete', danger: true)) return;
    if (!mounted || !await m.mayWrite(context, widget.id, 'Delete keys?')) return;
    if (!mounted) return;
    final gone = await bulkRun(context, title: 'Deleting keys', ids: ids, run: (chunk) async => asList(asMap(await m.api.post('${m.base(widget.id)}/bulk', {'action': 'key.delete', 'db': db, 'ids': chunk}))['results']));
    setState(() {
      _keys.removeWhere((k) => gone.contains(asMap(k['key'])['b']));
      _ticked.removeAll(gone);
      if (gone.contains(_picked)) _picked = null;
      _info = plural(_keys.length, 'key');
    });
  }

  void _open(String b, bool split) {
    if (split) {
      setState(() => _picked = b);
      return;
    }
    final k = _keys.firstWhere((x) => asMap(x['key'])['b'] == b, orElse: () => {'key': {'t': b}});
    pushPage(context, '${asMap(k['key'])['t']}', (ctx) => RedisKeyView(model: m, id: widget.id, db: db, b: b, onGone: (gone) => _gone(gone), onRenamed: (_) => _scan(true)));
  }

  void _gone(String b) {
    setState(() {
      _keys.removeWhere((k) => asMap(k['key'])['b'] == b);
      if (_picked == b) _picked = null;
    });
  }

  Widget _keyList(bool split) {
    final nx = Nx.of(context);
    final selecting = _ticked.isNotEmpty;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
        child: Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
          SizedBox(
            width: 240,
            child: TextField(
              controller: _pattern,
              autocorrect: false,
              enableSuggestions: false,
              style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13),
              decoration: const InputDecoration(hintText: 'Pattern: user:* (glob)', prefixIcon: Icon(Icons.search, size: 20)),
              onSubmitted: (_) => _scan(true),
            ),
          ),
          SizedBox(
            width: 150,
            child: Pick<String>(label: '', dense: true, value: _type, items: [for (final t in _types) (t, t.isEmpty ? 'All types' : t)], onChanged: (v) {
              setState(() => _type = v);
              _scan(true);
            }),
          ),
          FilledButton.tonal(onPressed: _scanning ? null : () => _scan(true), child: const Text('Scan')),
          FilledButton.icon(onPressed: _addKey, icon: const Icon(Icons.add, size: 18), label: const Text('Key')),
        ]),
      ),
      if (selecting)
        Container(
          color: nx.accentSoft,
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 2),
          child: Row(children: [
            Expanded(child: Text('${_ticked.length} selected', style: const TextStyle(fontWeight: FontWeight.w600))),
            TextButton(onPressed: () => setState(() => _ticked.addAll(_keys.map((k) => '${asMap(k['key'])['b']}'))), child: const Text('All')),
            TextButton(onPressed: () => setState(_ticked.clear), child: const Text('None')),
            TextButton.icon(onPressed: () => _deleteKeys(_ticked.toList()), icon: Icon(Icons.delete_outline, color: nx.bad, size: 18), label: Text('Delete', style: TextStyle(color: nx.bad))),
          ]),
        ),
      Expanded(
        child: RefreshIndicator(
          onRefresh: () => _scan(true),
          child: _keys.isEmpty
              ? ListView(children: [const Gap(30), EmptyState(icon: Icons.key_off_outlined, title: _scanning ? 'Scanning...' : 'No key matches')])
              : ListView.builder(
                  itemCount: _keys.length,
                  itemBuilder: (context, i) {
                    final k = _keys[i];
                    final key = asMap(k['key']);
                    final b = '${key['b']}';
                    final t = '${k['type']}';
                    final ticked = _ticked.contains(b);
                    return ListTile(
                      dense: true,
                      selected: b == _picked || ticked,
                      selectedTileColor: nx.accentSoft,
                      leading: selecting
                          ? Checkbox(value: ticked, onChanged: (v) => setState(() => v == true ? _ticked.add(b) : _ticked.remove(b)))
                          : Container(
                              width: 46,
                              padding: const EdgeInsets.symmetric(vertical: 2),
                              alignment: Alignment.center,
                              decoration: BoxDecoration(color: typeColor(context, t).withValues(alpha: 0.15), borderRadius: BorderRadius.circular(4)),
                              child: Text(t == 'ReJSON-RL' ? 'json' : t, style: TextStyle(fontSize: 10.5, color: typeColor(context, t), fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
                            ),
                      title: Text('${key['t']}', style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, color: key['bin'] == true ? nx.warn : null), maxLines: 2, overflow: TextOverflow.ellipsis),
                      trailing: ((k['ttl'] as num?) ?? -1) >= 0 ? Text('${k['ttlText']}', style: TextStyle(fontSize: 11.5, color: nx.muted)) : null,
                      onTap: () => selecting ? setState(() => ticked ? _ticked.remove(b) : _ticked.add(b)) : _open(b, split),
                      onLongPress: () => setState(() => ticked ? _ticked.remove(b) : _ticked.add(b)),
                    );
                  },
                ),
        ),
      ),
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 0, 8, 4),
        child: Row(children: [
          Expanded(child: Text(_info, style: TextStyle(fontSize: 12, color: nx.muted), overflow: TextOverflow.ellipsis)),
          if (_cursor != '0') TextButton(onPressed: _scanning ? null : () => _scan(false), child: const Text('Scan more')),
        ]),
      ),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(builder: (context, c) {
      final split = c.maxWidth >= 860;
      if (!split) return _keyList(false);
      return Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        SizedBox(width: 380, child: _keyList(true)),
        const VerticalDivider(width: 1),
        Expanded(
          child: _picked == null
              ? const EmptyState(icon: Icons.key, title: 'Select a key')
              : KeyedSubtree(key: ValueKey('$db|$_picked'), child: RedisKeyView(model: m, id: widget.id, db: db, b: _picked!, onGone: _gone, onRenamed: (b) {
                  setState(() => _picked = b);
                  _scan(true);
                })),
        ),
      ]);
    });
  }
}

// ---------------------------------------------------------------- a key

class RedisKeyView extends StatefulWidget {
  const RedisKeyView({super.key, required this.model, required this.id, required this.db, required this.b, required this.onGone, required this.onRenamed});
  final NosqlModel model;
  final String id;
  final int db;
  final String b;
  final void Function(String b) onGone;
  final void Function(String b) onRenamed;
  @override
  State<RedisKeyView> createState() => _RedisKeyViewState();
}

class _RedisKeyViewState extends State<RedisKeyView> {
  late String _b = widget.b;
  Map<String, dynamic>? _k;
  String? _error;
  List<dynamic> _items = [];
  Map<String, dynamic> _at = {};
  final _text = TextEditingController();
  bool _pretty = false;
  NosqlModel get m => widget.model;
  String get base => m.base(widget.id);

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final k = asMap(await m.api.get('$base/key', query: {'db': widget.db, 'b': _b}));
      final v = asMap(k['value']);
      _items = [...asList(v['items'])];
      _at = {'cursor': v['cursor'], 'offset': ((v['start'] as num?) ?? 0) + _items.length, 'last': v['last'], 'total': v['total'], 'more': v['more']};
      _text.text = v['kind'] == 'string' ? '${asMap(v['value'])['t']}' : '${v['text'] ?? ''}';
      _pretty = false;
      if (mounted) {
        setState(() {
          _k = k;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _more() async {
    final v = asMap(_k?['value']);
    try {
      final r = asMap(await m.api.get('$base/key/more', query: {'db': widget.db, 'b': _b, 'kind': v['kind'], 'cursor': _at['cursor'] ?? '', 'offset': _at['offset'], 'last': _at['last'] ?? '', 'total': _at['total']}));
      setState(() {
        _items.addAll(asList(r['items']));
        _at = {'cursor': r['cursor'], 'offset': (_at['offset'] as num) + asList(r['items']).length, 'last': r['last'], 'total': r['total'], 'more': r['more']};
      });
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _change(Map<String, dynamic> body, [String what = 'Change the value?']) async {
    if (!await m.mayWrite(context, widget.id, what)) return;
    try {
      await m.api.post('$base/key/change', {'db': widget.db, 'b': _b, 'change': body});
      _load();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  /// A small form of named fields; their values, or null.
  Future<Map<String, String>?> _itemDialog(String title, List<(String, String, String, bool)> fields) {
    final cs = {for (final f in fields) f.$1: TextEditingController(text: f.$3)};
    return formSheet<Map<String, String>>(
      context,
      title: title,
      fields: (ctx, set) => [
        for (final f in fields) f.$4 ? Padding(padding: const EdgeInsets.only(bottom: 10), child: MonoField(controller: cs[f.$1]!, label: f.$2, minLines: 3, maxLines: 12)) : Field(f.$2, cs[f.$1]!, mono: true),
      ],
      submit: (ctx) async => {for (final e in cs.entries) e.key: e.value.text},
    );
  }

  Future<void> _add([String? where]) async {
    final kind = '${asMap(_k?['value'])['kind']}';
    if (kind == 'hash') {
      final r = await _itemDialog('New field', [('field', 'Field', '', false), ('value', 'Value', '', true)]);
      if (r != null) _change({'op': 'hset', 'field': r['field'], 'value': r['value']});
    } else if (kind == 'list') {
      final r = await _itemDialog('Push ${where == 'head' ? 'at the head' : 'at the tail'}', [('value', 'Value', '', true)]);
      if (r != null) _change({'op': 'lpush', 'head': where == 'head', 'value': r['value']});
    } else if (kind == 'set') {
      final r = await _itemDialog('New member', [('member', 'Member', '', true)]);
      if (r != null) _change({'op': 'sadd', 'member': r['member']});
    } else if (kind == 'zset') {
      final r = await _itemDialog('New member', [('member', 'Member', '', false), ('score', 'Score', '0', false)]);
      if (r != null) _change({'op': 'zadd', 'member': r['member'], 'score': r['score']});
    } else if (kind == 'stream') {
      final r = await _itemDialog('New entry', [('id', 'ID (empty: * , made by the server)', '', false), ('fields', 'Fields: one "name value" per line', '', true)]);
      if (r != null) {
        final fields = <Map<String, String>>[];
        for (final l in r['fields']!.split('\n').map((l) => l.trim()).where((l) => l.isNotEmpty)) {
          final i = l.indexOf(RegExp(r'\s'));
          fields.add(i < 0 ? {'k': l, 'v': ''} : {'k': l.substring(0, i), 'v': l.substring(i + 1).trim()});
        }
        _change({'op': 'xadd', 'id': r['id'], 'fields': fields});
      }
    }
  }

  Future<void> _edit(int i) async {
    final v = asMap(_k?['value']);
    final kind = '${v['kind']}';
    final it = _items[i];
    final start = ((v['start'] as num?) ?? 0).toInt();
    if (kind == 'hash') {
      final p = asList(it);
      final r = await _itemDialog('Edit field', [('field', 'Field', '${asMap(p[0])['t']}', false), ('value', 'Value', '${asMap(p[1])['t']}', true)]);
      if (r != null) _change({'op': 'hset', 'old': asMap(p[0])['b'], 'field': r['field'], 'value': r['value']});
    } else if (kind == 'list') {
      final r = await _itemDialog('Edit item ${start + i}', [('value', 'Value', '${asMap(it)['t']}', true)]);
      if (r != null) _change({'op': 'lset', 'index': start + i, 'value': r['value']});
    } else if (kind == 'set') {
      final r = await _itemDialog('Edit member', [('member', 'Member', '${asMap(it)['t']}', true)]);
      if (r != null) _change({'op': 'sadd', 'old': asMap(it)['b'], 'member': r['member']});
    } else if (kind == 'zset') {
      final p = asList(it);
      final r = await _itemDialog('Edit member', [('member', 'Member', '${asMap(p[0])['t']}', false), ('score', 'Score', '${p.length > 2 ? p[2] : p[1]}', false)]);
      if (r != null) _change({'op': 'zadd', 'old': asMap(p[0])['b'], 'member': r['member'], 'score': r['score']});
    }
  }

  Future<void> _del(int i) async {
    if (!await confirm(context, 'Delete', message: 'Delete this item?', ok: 'Delete', danger: true)) return;
    final v = asMap(_k?['value']);
    final kind = '${v['kind']}';
    final it = _items[i];
    final start = ((v['start'] as num?) ?? 0).toInt();
    switch (kind) {
      case 'hash':
        _change({'op': 'hdel', 'field': asMap(asList(it)[0])['b']});
      case 'list':
        _change({'op': 'ldel', 'index': start + i});
      case 'set':
        _change({'op': 'sdel', 'member': asMap(it)['b']});
      case 'zset':
        _change({'op': 'zdel', 'member': asMap(asList(it)[0])['b']});
      case 'stream':
        _change({'op': 'xdel', 'id': asList(it)[0]});
    }
  }

  Future<void> _ttl() async {
    final k = _k!;
    final ttl = (k['ttl'] as num?) ?? -1;
    final t = await prompt(context, 'Time to live (seconds, empty: no expiry)', initial: ttl > 0 ? '${(ttl / 1000).round()}' : '');
    if (t == null || !mounted || !await m.mayWrite(context, widget.id, 'Change the TTL?')) return;
    if (!mounted) return;
    await run(context, () => m.api.post('$base/key/ttl', {'db': widget.db, 'b': _b, 'secs': int.tryParse(t.trim())}), done: 'TTL changed');
    _load();
  }

  Future<void> _rename() async {
    final cur = '${asMap(_k!['key'])['t']}';
    final to = await prompt(context, 'Rename key', initial: cur);
    if (to == null || to.isEmpty || to == cur || !mounted || !await m.mayWrite(context, widget.id, 'Rename the key?')) return;
    if (!mounted) return;
    final r = await run(context, () => m.api.post('$base/key/rename', {'db': widget.db, 'b': _b, 'to': to}));
    if (r == null) return;
    _b = '${asMap(asMap(r)['key'])['b']}';
    widget.onRenamed(_b);
    _load();
  }

  Future<void> _delete() async {
    final name = '${asMap(_k!['key'])['t']}';
    if (!await confirm(context, 'Delete $name', message: 'The key and its value are deleted (UNLINK). This cannot be undone.', ok: 'Delete', danger: true)) return;
    if (!mounted || !await m.mayWrite(context, widget.id, 'Delete keys?')) return;
    if (!mounted) return;
    final r = await run(context, () => m.api.post('${m.base(widget.id)}/bulk', {'action': 'key.delete', 'db': widget.db, 'ids': [_b]}));
    final res = asList(asMap(r)['results']).map(asMap).firstOrNull;
    if (res?['ok'] == true) {
      widget.onGone(_b);
      if (mounted) {
        toast(context, 'Deleted $name');
        if (!Breakpoint.of(context).isWide || Navigator.of(context).canPop()) Navigator.of(context).maybePop();
      }
    } else if (res != null && mounted) {
      toast(context, '${res['error']}', error: true);
    }
  }

  Widget _cell(dynamic x, {int lines = 4}) {
    final b = asMap(x);
    final t = '${b['t'] ?? x}';
    return Text(t.length > 500 ? '${t.substring(0, 500)}...' : t, style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, color: b['bin'] == true ? Nx.of(context).warn : null), maxLines: lines, overflow: TextOverflow.ellipsis);
  }

  Widget _itemTile(int i, {required Widget title, Widget? subtitle, Widget? leading, bool edit = true}) => ListTile(
        dense: true,
        leading: leading,
        title: title,
        subtitle: subtitle,
        onTap: edit ? () => _edit(i) : null,
        trailing: PopupMenuButton<int>(
          onSelected: (a) => a == 0 ? _edit(i) : _del(i),
          itemBuilder: (_) => [if (edit) const PopupMenuItem(value: 0, child: Text('Edit')), const PopupMenuItem(value: 1, child: Text('Delete'))],
        ),
      );

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (_error != null) return ErrorView(error: _error!, onRetry: _load);
    final k = _k;
    if (k == null) return const LoadingView();
    final v = asMap(k['value']);
    final kind = '${v['kind']}';
    final key = asMap(k['key']);
    final ttl = (k['ttl'] as num?) ?? -1;
    final head = Padding(
      padding: const EdgeInsets.fromLTRB(16, 10, 8, 0),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          StatusChip('${k['type']}', color: typeColor(context, '${k['type']}')),
          const Gap.h(8),
          Expanded(child: SelectableText('${key['t']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13.5, fontWeight: FontWeight.w600), maxLines: 3)),
        ]),
        const Gap(4),
        Text('TTL ${ttl >= 0 ? k['ttlText'] : 'none'}${k['memory'] != null ? ' · ${humanBytes(k['memory'] as num)}' : ''}${v['total'] != null && kind != 'string' ? ' · ${plural((v['total'] as num).toInt(), 'item')}' : ''}', style: TextStyle(fontSize: 12.5, color: nx.muted)),
        Wrap(children: [
          TextButton.icon(onPressed: _ttl, icon: const Icon(Icons.timer_outlined, size: 18), label: const Text('TTL')),
          TextButton.icon(onPressed: _rename, icon: const Icon(Icons.drive_file_rename_outline, size: 18), label: const Text('Rename')),
          TextButton.icon(onPressed: () => copyText(context, '${key['t']}'), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy name')),
          TextButton.icon(onPressed: _load, icon: const Icon(Icons.refresh, size: 18), label: const Text('Reload')),
          TextButton.icon(onPressed: _delete, icon: Icon(Icons.delete_outline, size: 18, color: nx.bad), label: Text('Delete', style: TextStyle(color: nx.bad))),
        ]),
        const Divider(),
      ]),
    );
    if (kind == 'string' || kind == 'json') {
      final cut = v['cut'] == true;
      final bin = asMap(v['value'])['bin'] == true;
      final ro = cut || kind == 'json';
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        head,
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            if (cut) Note('Only the first ${humanBytes(_text.text.length)} of ${humanBytes((v['total'] as num?) ?? 0)} are shown: it cannot be edited here.', warn: true),
            if (bin) const Note('Binary data: shown as text (invalid bytes as �); saving writes the text.', warn: true),
            Row(children: [
              if (v['pretty'] != null)
                Expanded(
                  child: Check('Pretty JSON', _pretty, (p) {
                    setState(() {
                      _pretty = p;
                      _text.text = p ? '${v['pretty']}' : (kind == 'string' ? '${asMap(v['value'])['t']}' : '${v['text']}');
                    });
                  }),
                )
              else
                const Spacer(),
              if (kind == 'string' && !cut)
                FilledButton(
                  onPressed: () async {
                    if (!await m.mayWrite(context, widget.id, 'Save the string?')) return;
                    if (!context.mounted) return;
                    await run(context, () => m.api.post('$base/key/string', {'db': widget.db, 'b': _b, 'value': _text.text}), done: 'Saved');
                  },
                  child: const Text('Save'),
                ),
            ]),
          ]),
        ),
        Expanded(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(16, 4, 16, 12),
            child: TextField(
              controller: _text,
              readOnly: ro,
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
    if (kind == 'other') return ListView(children: [head, Note('  A ${v['type']} key: the browser cannot show this type (use the console).')]);
    final start = ((v['start'] as num?) ?? 0).toInt();
    final adds = <Widget>[
      if (kind == 'list') ...[
        OutlinedButton(onPressed: () => _add('head'), child: const Text('+ At the head')),
        OutlinedButton(onPressed: () => _add('tail'), child: const Text('+ At the tail')),
      ] else
        OutlinedButton(onPressed: _add, child: Text({'hash': '+ Field', 'set': '+ Member', 'zset': '+ Member', 'stream': '+ Entry'}[kind] ?? '+')),
    ];
    return ListView.builder(
      itemCount: _items.length + 3,
      itemBuilder: (context, i) {
        if (i == 0) return head;
        if (i == 1) return Padding(padding: const EdgeInsets.symmetric(horizontal: 16), child: Buttons(adds));
        if (i == _items.length + 2) {
          return _at['more'] == true
              ? Padding(padding: const EdgeInsets.all(12), child: Row(children: [OutlinedButton(onPressed: _more, child: const Text('Load more')), const Gap.h(10), Text('${_items.length} of ${_at['total']}', style: TextStyle(color: nx.muted))]))
              : const Gap(30);
        }
        final n = i - 2;
        final it = _items[n];
        switch (kind) {
          case 'hash':
            final p = asList(it);
            return _itemTile(n, title: _cell(p[0], lines: 2), subtitle: _cell(p[1]));
          case 'list':
            return _itemTile(n, leading: Text('${start + n}', style: TextStyle(color: nx.muted, fontSize: 12)), title: _cell(it));
          case 'set':
            return _itemTile(n, title: _cell(it));
          case 'zset':
            final p = asList(it);
            return _itemTile(n, title: _cell(p[0], lines: 2), subtitle: Text('score ${p.length > 2 ? p[2] : p[1]}', style: TextStyle(fontSize: 12, color: nx.muted)));
          case 'stream':
            final p = asList(it);
            final fields = asList(p.length > 1 ? p[1] : []).map(asList).map((f) => '${asMap(f[0])['t']}=${'${asMap(f[1])['t']}'.length > 200 ? '${'${asMap(f[1])['t']}'.substring(0, 200)}…' : asMap(f[1])['t']}').join('  ');
            return _itemTile(n, edit: false, title: Text('${p[0]}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5)), subtitle: Text(fields, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12), maxLines: 4, overflow: TextOverflow.ellipsis));
        }
        return const SizedBox.shrink();
      },
    );
  }
}
