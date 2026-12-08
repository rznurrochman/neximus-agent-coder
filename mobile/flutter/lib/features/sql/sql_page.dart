// SQL (web/js/sql.js): saved database connections (MySQL / MariaDB, PostgreSQL, SQLite and DuckDB files on the server,
// SQL Server, ClickHouse, CockroachDB, TiDB, libSQL) in folders, their navigator (databases, schemas, tables, views,
// routines, columns, indexes, foreign keys), saved scripts, saved queries and the history; documents opened from them
// (SQL editors, tables, ER diagrams, tools). A tablet keeps the navigator beside the open documents (as tabs); a phone
// opens each document as a page and lists the open ones under "Open". The live list comes on /ws/events ("sql").
import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'dev_shared.dart';
import 'sql_editor.dart';
import 'sql_extra.dart';
import 'sql_generate.dart';
import 'sql_migration.dart';
import 'sql_model.dart';
import 'sql_open.dart';
import 'sql_sync.dart';
import 'sql_tools.dart';

class SqlPage extends StatefulWidget {
  const SqlPage({super.key});

  @override
  State<SqlPage> createState() => _SqlPageState();
}

class _SqlPageState extends State<SqlPage> {
  late final SqlModel m = SqlModel(apiOf(context));
  bool _wide = false;

  @override
  void initState() {
    super.initState();
    m.presenter = _present;
    _restoreTabs();
    WidgetsBinding.instance.addPostFrameCallback((_) => m.attach(context, () => mounted && TickerMode.valuesOf(context).enabled));
  }

  @override
  void dispose() {
    m.dispose();
    super.dispose();
  }

  /// The editor tabs open last time, with their text (Prefs 'sql.tabs', as the web's browser storage).
  void _restoreTabs() {
    final saved = asMap(Prefs.json('sql.tabs'));
    for (final t in asList(saved['tabs'])) {
      final s = asMap(t);
      if (s['kind'] == 'sql') m.docs.add(EditorDoc.restore(s));
    }
    final a = saved['active'] is int ? saved['active'] as int : -1;
    m.activeDoc = a >= 0 && a < m.docs.length ? m.docs[a] : m.docs.firstOrNull;
    m.currentConn = Prefs.str('sql.conn');
    m.restored = true;
  }

  void _present(SqlDoc doc) {
    if (_wide || !mounted) return;
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => _DocPage(doc: doc, m: m)));
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: m,
      builder: (context, _) {
        final live = m.connections.where((c) => m.isConnected('${c['id']}')).length;
        Widget body;
        if (!m.loaded) {
          body = const LoadingView();
        } else if (m.error != null && m.connections.isEmpty) {
          body = ErrorView(error: m.error!, onRetry: m.refresh);
        } else {
          body = LayoutBuilder(builder: (context, c) {
            _wide = c.maxWidth >= 1000;
            if (!_wide) return SqlSide(m: m, phone: true);
            return Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              SizedBox(width: c.maxWidth >= 1300 ? 400 : 340, child: SqlSide(m: m, phone: false)),
              const VerticalDivider(width: 1),
              Expanded(child: _DocsArea(m: m)),
            ]);
          });
        }
        return NxPage(
          title: 'SQL',
          subtitle: m.connections.isEmpty ? null : '${plural(m.connections.length, 'connection')}${live > 0 ? ' · $live connected' : ''}',
          actions: [
            PageAction(Icons.add_link, 'Add a connection', () => connectionDialog(context, m), primary: true),
            PageAction(Icons.note_add_outlined, 'New SQL script', () => m.openScript()),
            PageAction(Icons.schedule, 'Tasks', () => m.openTool('tasks')),
            PageAction(Icons.refresh, 'Refresh', m.refresh),
          ],
          body: body,
        );
      },
    );
  }
}

/// A document on a page of its own (a phone).
class _DocPage extends StatelessWidget {
  const _DocPage({required this.doc, required this.m});
  final SqlDoc doc;
  final SqlModel m;
  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: m,
      builder: (context, _) {
        final c = m.conn(doc.connId);
        return Scaffold(
          appBar: AppBar(
            title: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text('${doc.title}${doc.dirty ? ' *' : ''}', overflow: TextOverflow.ellipsis),
              if (c != null) Text('${c['name']}', style: TextStyle(fontSize: 12, color: Nx.of(context).muted, fontFamily: 'Inter'), overflow: TextOverflow.ellipsis),
            ]),
            actions: [
              IconButton(
                tooltip: 'Close the document',
                icon: const Icon(Icons.close),
                onPressed: () async {
                  if (await m.closeDoc(context, doc) && context.mounted) Navigator.of(context).maybePop();
                },
              ),
            ],
          ),
          body: SafeArea(top: false, child: doc.build(context, m)),
        );
      },
    );
  }
}

/// The open documents as tabs, the active one below (a tablet).
class _DocsArea extends StatelessWidget {
  const _DocsArea({required this.m});
  final SqlModel m;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final active = m.activeDoc != null && m.docs.contains(m.activeDoc) ? m.activeDoc : m.docs.firstOrNull;
    final strip = SizedBox(
      height: 46,
      child: ListView(scrollDirection: Axis.horizontal, padding: const EdgeInsets.fromLTRB(8, 6, 8, 2), children: [
        for (final d in m.docs)
          Padding(
            padding: const EdgeInsets.only(right: 6),
            child: InputChip(
              selected: d == active,
              showCheckmark: false,
              avatar: Icon(d.icon, size: 16, color: hexColor('${m.conn(d.connId)?['color'] ?? ''}', nx.muted)),
              label: ConstrainedBox(constraints: const BoxConstraints(maxWidth: 180), child: Text('${d.title}${d.dirty ? ' *' : ''}', overflow: TextOverflow.ellipsis)),
              onSelected: (_) {
                m.activeDoc = d;
                m.changed();
              },
              onDeleted: () => m.closeDoc(context, d),
              deleteIcon: const Icon(Icons.close, size: 16),
            ),
          ),
        ActionChip(avatar: const Icon(Icons.add, size: 18), label: const Text('Script'), onPressed: () => m.openScript()),
      ]),
    );
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      strip,
      const Divider(),
      Expanded(child: active == null ? _Welcome(m: m) : KeyedSubtree(key: ObjectKey(active), child: active.build(context, m))),
    ]);
  }
}

class _Welcome extends StatelessWidget {
  const _Welcome({required this.m});
  final SqlModel m;
  @override
  Widget build(BuildContext context) {
    final n = m.connections.length;
    return EmptyState(
      icon: Icons.storage,
      title: 'SQL',
      message: n > 0
          ? 'Tap a connection to connect, a table to open its data, or start a script.'
          : 'Add a connection to a MySQL / MariaDB, PostgreSQL, SQLite, SQL Server, DuckDB, ClickHouse, CockroachDB, TiDB or libSQL database.',
      action: Wrap(spacing: 8, runSpacing: 8, alignment: WrapAlignment.center, children: [
        if (n > 0) FilledButton.icon(onPressed: () => m.openScript(), icon: const Icon(Icons.note_add_outlined), label: const Text('New SQL script')),
        OutlinedButton.icon(onPressed: () => connectionDialog(context, m), icon: const Icon(Icons.add_link), label: const Text('Connection')),
        if (n > 0) OutlinedButton.icon(onPressed: () => m.openTool('tasks'), icon: const Icon(Icons.schedule), label: const Text('Tasks')),
      ]),
    );
  }
}

// ---------------------------------------------------------------- the side

class SqlSide extends StatefulWidget {
  const SqlSide({super.key, required this.m, required this.phone});
  final SqlModel m;
  final bool phone;
  @override
  State<SqlSide> createState() => _SqlSideState();
}

class _SqlSideState extends State<SqlSide> {
  String _view = Prefs.str('sql.side') ?? 'tree';
  String _filter = '';
  final Set<String> _open = {};
  final Set<String> _closedFolders = {...asList(Prefs.json('sql.closedFolders')).map((e) => '$e')};
  List<Map<String, dynamic>>? _scripts;
  List<Map<String, dynamic>>? _saved;
  List<Map<String, dynamic>>? _history;
  String? _historyConn;
  int _scriptsV = -1, _savedV = -1;
  SqlModel get m => widget.m;

  static const _groups = [('tables', 'Tables', 'table'), ('views', 'Views', 'view'), ('procedures', 'Procedures', 'procedure'), ('functions', 'Functions', 'function'), ('sequences', 'Sequences', 'sequence'), ('triggers', 'Triggers', 'trigger')];

  Future<void> _loadScripts() async {
    _scriptsV = m.scriptsVersion;
    try {
      _scripts = asList(await m.api.get('/api/sql/scripts')).map(asMap).toList();
    } catch (e) {
      _scripts = [];
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() {});
  }

  Future<void> _loadSaved() async {
    _savedV = m.savedVersion;
    try {
      _saved = asList(await m.api.get('/api/sql/saved')).map(asMap).toList();
    } catch (e) {
      _saved = [];
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() {});
  }

  Future<void> _loadHistory() async {
    final id = _historyConn ?? (m.conn(m.currentConn) != null ? m.currentConn : m.connections.firstOrNull?['id']?.toString());
    _historyConn = id;
    if (id == null) {
      setState(() => _history = []);
      return;
    }
    try {
      _history = asList(await m.api.get('${m.base(id)}/history')).map(asMap).toList();
    } catch (_) {
      _history = [];
    }
    if (mounted) setState(() {});
  }

  // ----- the tree -----

  void _toggle(_Row r, [bool? force]) {
    final key = r.key;
    if (key.startsWith('f|')) {
      final path = key.substring(2);
      if (force ?? _closedFolders.contains(path)) {
        _closedFolders.remove(path);
      } else {
        _closedFolders.add(path);
      }
      Prefs.setJson('sql.closedFolders', _closedFolders.toList());
      setState(() {});
      return;
    }
    final want = force ?? !_open.contains(key);
    if (want) {
      _open.add(key);
    } else {
      _open.remove(key);
    }
    // the first look into a database or schema shows its tables at once
    if (want && (key.startsWith('d|') || key.startsWith('s|') || key.startsWith('c|'))) {
      final parts = key.split('|');
      final id = parts[1];
      final meta = m.meta(id);
      final prefix = key.startsWith('c|') ? '$id||' : key.startsWith('d|') ? '$id|${parts[2]}|' : '$id|${parts[2]}|${parts[3]}';
      if (meta != null && ((key.startsWith('c|') && meta['hasDatabases'] != true) || (key.startsWith('d|') && meta['hasSchemas'] != true) || key.startsWith('s|'))) _open.add('g|$prefix|tables');
      if (key.startsWith('c|') && meta?['hasDatabases'] == true && '${meta?['defaultDb'] ?? ''}'.isNotEmpty && !_open.any((k) => k.startsWith('d|$id|'))) {
        final db = '${meta!['defaultDb']}';
        _open.add('d|$id|$db');
        if (meta['hasSchemas'] == true && '${meta['defaultSchema'] ?? ''}'.isNotEmpty) {
          _open.add('s|$id|$db|${meta['defaultSchema']}');
          _open.add('g|$id|$db|${meta['defaultSchema']}|tables');
        } else if (meta['hasSchemas'] != true) {
          _open.add('g|$id|$db||tables');
        }
      }
    }
    setState(() {});
  }

  List<_Row> _rows() {
    final out = <_Row>[];
    void note(int depth, String text, {bool bad = false}) => out.add(_Row.note(depth, text, bad));
    void state(Loadable e, int depth) {
      if (e.error != null) {
        note(depth, e.error!, bad: true);
      } else if (e.loading && e.data == null) {
        note(depth, 'Loading...');
      }
    }

    void tableRows(Map<String, dynamic> c, Map<String, dynamic> ctx, String name, String kind, int depth, String key) {
      final id = '${c['id']}';
      final e = m.table(id, ctx['db']?.toString(), ctx['schema']?.toString(), name);
      state(e, depth);
      final info = asMap(e.data);
      if (info.isEmpty) return;
      for (final col in asList(info['columns']).map(asMap)) {
        out.add(_Row(key: '$key|col|${col['name']}', depth: depth, type: 'column', label: '${col['name']}', sub: '${col['type']}${col['nullable'] == false ? ' not null' : ''}', conn: c, ctx: {...ctx, 'name': name}, pk: col['pk'] == true));
      }
      if (kind != 'table') return;
      for (final i in asList(info['indexes']).map(asMap).where((x) => x['primary'] != true)) {
        out.add(_Row(key: '$key|idx|${i['name']}', depth: depth, type: 'index', label: '${i['name']}', sub: '${i['unique'] == true ? 'unique ' : ''}(${asList(i['columns']).join(', ')})', conn: c));
      }
      for (final f in asList(info['foreignKeys']).map(asMap)) {
        out.add(_Row(key: '$key|fk|${f['name']}', depth: depth, type: 'fk', label: '${f['name']}', sub: '(${asList(f['columns']).join(', ')}) → ${f['refTable']}', conn: c));
      }
    }

    void objectRows(Map<String, dynamic> c, Map<String, dynamic> ctx, int depth) {
      final id = '${c['id']}';
      final e = m.objects(id, ctx['db']?.toString(), ctx['schema']?.toString());
      state(e, depth);
      final data = asMap(e.data);
      if (data.isEmpty) return;
      final prefix = '$id|${ctx['db'] ?? ''}|${ctx['schema'] ?? ''}';
      for (final (group, label, kind) in _groups) {
        if (!data.containsKey(group)) continue;
        final all = asList(data[group]).map(asMap).toList();
        if (all.isEmpty && group != 'tables' && group != 'views') continue;
        final items = _filter.isEmpty ? all : all.where((x) => '${x['name']}'.toLowerCase().contains(_filter)).toList();
        if (_filter.isNotEmpty && items.isEmpty) continue;
        final gkey = 'g|$prefix|$group';
        final isOpen = _filter.isNotEmpty || _open.contains(gkey);
        out.add(_Row(key: gkey, depth: depth, type: 'group', label: label, sub: _filter.isNotEmpty ? '${items.length} of ${all.length}' : '${all.length}', expandable: true, open: isOpen, conn: c, ctx: ctx, group: group));
        if (!isOpen) continue;
        if (items.isEmpty) note(depth + 1, group == 'tables' ? 'No tables yet. ⋮ › New table.' : 'None.');
        for (final item in items) {
          final key = 'o|$prefix|$kind|${item['id'] ?? item['name']}';
          final expandable = kind == 'table' || kind == 'view';
          final sub = kind == 'table' ? (item['rows'] != null ? '~${fmtCount(item['rows'] as num)}' : '') : kind == 'trigger' ? 'on ${item['table'] ?? ''}' : '${item['info'] ?? ''}';
          out.add(_Row(key: key, depth: depth + 1, type: kind, label: '${item['label'] ?? item['name']}', sub: sub, expandable: expandable, open: _open.contains(key), conn: c, ctx: {...ctx, 'name': item['name']}, item: item));
          if (expandable && _open.contains(key)) tableRows(c, ctx, '${item['name']}', kind, depth + 2, key);
        }
      }
    }

    final conns = [...m.connections]..sort((a, b) {
        final f = '${a['folder'] ?? ''}'.compareTo('${b['folder'] ?? ''}');
        return f != 0 ? f : '${a['name']}'.toLowerCase().compareTo('${b['name']}'.toLowerCase());
      });
    final shownFolders = <String>{};
    for (final c in conns) {
      final folder = '${c['folder'] ?? ''}';
      var hidden = false;
      var path = '';
      for (final part in folder.isEmpty ? const <String>[] : folder.split('/')) {
        path = path.isEmpty ? part : '$path/$part';
        if (!hidden && !shownFolders.contains(path)) {
          shownFolders.add(path);
          out.add(_Row(key: 'f|$path', depth: path.split('/').length - 1, type: 'folder', label: part, expandable: true, open: !_closedFolders.contains(path), folder: path));
        }
        if (_closedFolders.contains(path)) hidden = true;
      }
      if (hidden) continue;
      final d0 = folder.isEmpty ? 0 : folder.split('/').length;
      final id = '${c['id']}';
      final key = 'c|$id';
      final connected = m.isConnected(id);
      out.add(_Row(key: key, depth: d0, type: 'conn', label: '${c['name']}', conn: c, expandable: connected, open: connected && _open.contains(key)));
      if (!connected || !_open.contains(key)) continue;
      final meta = m.meta(id);
      if (meta == null) {
        note(d0 + 1, 'Loading...');
        m.loadMeta(id);
        continue;
      }
      if (meta['hasDatabases'] != true) {
        objectRows(c, {}, d0 + 1);
        continue;
      }
      final dbs = m.databases(id);
      state(dbs, d0 + 1);
      for (final d in asList(dbs.data).map(asMap)) {
        final dkey = 'd|$id|${d['name']}';
        out.add(_Row(key: dkey, depth: d0 + 1, type: 'database', label: '${d['name']}', sub: d['name'] == meta['defaultDb'] ? 'default' : d['system'] == true ? 'system' : '', dim: d['system'] == true, expandable: true, open: _open.contains(dkey), conn: c, ctx: {'db': d['name']}));
        if (!_open.contains(dkey)) continue;
        if (meta['hasSchemas'] != true) {
          objectRows(c, {'db': d['name']}, d0 + 2);
          continue;
        }
        final schemas = m.schemas(id, '${d['name']}');
        state(schemas, d0 + 2);
        for (final s in asList(schemas.data).map(asMap)) {
          final skey = 's|$id|${d['name']}|${s['name']}';
          out.add(_Row(key: skey, depth: d0 + 2, type: 'schema', label: '${s['name']}', sub: s['name'] == meta['defaultSchema'] ? 'default' : s['system'] == true ? 'system' : '', dim: s['system'] == true, expandable: true, open: _open.contains(skey), conn: c, ctx: {'db': d['name'], 'schema': s['name']}));
          if (_open.contains(skey)) objectRows(c, {'db': d['name'], 'schema': s['name']}, d0 + 3);
        }
      }
    }
    return out;
  }

  void _refreshNode(_Row r) {
    final id = '${r.conn?['id']}';
    if (r.type == 'conn') {
      m.structureChanged(id);
    } else if (r.type == 'database') {
      m.forget('sch|$id|${r.ctx['db']}');
      m.forget('obj|$id|${r.ctx['db']}|');
      m.forget('tbl|$id|${r.ctx['db']}|');
    } else if (r.type == 'schema' || r.type == 'group') {
      m.forget('obj|$id|${r.ctx['db'] ?? ''}|${r.ctx['schema'] ?? ''}');
      m.forget('tbl|$id|${r.ctx['db'] ?? ''}|${r.ctx['schema'] ?? ''}|');
    } else if (r.ctx['name'] != null) {
      m.forget(SqlModel.kTable(id, r.ctx['db']?.toString(), r.ctx['schema']?.toString(), '${r.ctx['name']}'));
    }
    m.changed();
  }

  void _activate(_Row r) {
    final c = r.conn;
    switch (r.type) {
      case 'folder':
        _toggle(r);
      case 'conn':
        final id = '${c!['id']}';
        if (m.isConnected(id)) {
          _toggle(r);
        } else {
          m.connect(context, id).then((ok) {
            if (ok && mounted) _toggle(_Row(key: 'c|$id', depth: 0, type: 'conn', label: ''), true);
          });
        }
      case 'table':
      case 'view':
        m.openTableDoc('${c!['id']}', r.ctx, r.type);
      case 'procedure':
      case 'function':
      case 'sequence':
      case 'trigger':
        m.openTableDoc('${c!['id']}', r.ctx, r.type, extra: {'id': r.item?['id'], 'args': r.item?['args'], 'table': r.item?['table']});
      case 'column':
        copyText(context, r.label);
      default:
        if (r.expandable) _toggle(r);
    }
  }

  String _qualified(Map<String, dynamic>? meta, Map<String, dynamic> ctx) {
    final k = '${meta?['kind']}';
    String q(String n) => k == 'mysql' ? '`${n.replaceAll('`', '``')}`' : k == 'mssql' ? '[${n.replaceAll(']', ']]')}]' : '"${n.replaceAll('"', '""')}"';
    String plain(String n) => RegExp(r'^[a-z_][a-z0-9_]*$').hasMatch(n) || (k != 'postgres' && RegExp(r'^[A-Za-z_][A-Za-z0-9_]*$').hasMatch(n)) ? n : q(n);
    return [if (meta?['hasSchemas'] == true && ctx['schema'] != null) '${ctx['schema']}', '${ctx['name']}'].map(plain).join('.');
  }

  Future<void> _rowMenu(_Row r) async {
    if (r.type == 'folder') {
      await showActions(context, title: r.label, actions: [PageAction(Icons.add_link, 'New connection here…', () => connectionDialog(context, m, folder: r.folder ?? ''))]);
      return;
    }
    final c = r.conn;
    if (c == null) return;
    final id = '${c['id']}';
    final connected = m.isConnected(id);
    final meta = m.meta(id);
    final ro = c['readOnly'] == true;
    final defDb = meta?['hasDatabases'] == true ? meta!['defaultDb']?.toString() : null;
    final actions = <PageAction>[];
    switch (r.type) {
      case 'conn':
        actions.addAll([
          connected ? PageAction(Icons.link_off, 'Disconnect', () => m.disconnect(context, id)) : PageAction(Icons.link, 'Connect', () => _activate(r)),
          PageAction(Icons.note_add_outlined, 'New SQL script', () => m.openScript(connId: id)),
          if (connected && meta?['hasDatabases'] != true) PageAction(Icons.account_tree_outlined, 'ER diagram', () => m.openEr(id, {})),
          if (connected && meta?['sessions'] == true) PageAction(Icons.people_outline, 'Sessions', () => m.openTool('sessions', connId: id)),
          if (connected && meta?['users'] != null) PageAction(Icons.manage_accounts_outlined, 'Users and privileges', () => m.openTool('users', connId: id, db: defDb)),
          if (connected) PageAction(Icons.backup_outlined, 'Backup / Restore', () => m.openTool('backup', connId: id)),
          if (connected) PageAction(Icons.monitor_heart_outlined, 'Monitor', () => m.openTool('monitor', connId: id)),
          PageAction(Icons.compare_arrows, 'Transfer data…', () => m.openTool('transfer', connId: id, db: defDb)),
          if (connected && !ro) PageAction(Icons.auto_awesome_motion_outlined, 'Generate data…', () => m.openGenerate(id, {'db': defDb})),
          if (connected) PageAction(Icons.masks_outlined, 'Copy with masking…', () => m.openMask(id, {'db': defDb})),
          if (connected) PageAction(Icons.sync_alt, 'Sync databases…', () => m.openSync(id, {'db': defDb})),
          if (connected) PageAction(Icons.drive_file_move_outline, 'Migrate whole database…', () => m.openMigration(id, {'db': defDb})),
          PageAction(Icons.difference_outlined, 'Compare…', () => m.openTool('compare', connId: id, db: defDb)),
          PageAction(Icons.history_edu, 'Migrations', () => m.openTool('migrations', connId: id, db: defDb)),
          PageAction(Icons.schedule, 'Tasks', () => m.openTool('tasks')),
          if (connected && meta?['canCreateDatabase'] == true && !ro) PageAction(Icons.create_new_folder_outlined, 'Create database…', () => _createContainer(id, 'createDatabase')),
          if (connected) PageAction(Icons.refresh, 'Refresh', () => _refreshNode(r)),
          PageAction(Icons.edit_outlined, 'Edit connection…', () => connectionDialog(context, m, conn: c)),
          PageAction(Icons.copy_all, 'Duplicate', () => run(context, () async {
                await m.api.post('/api/sql/connections/${SqlModel.enc(id)}/duplicate');
                await m.refresh();
              })),
          PageAction(Icons.delete_outline, 'Delete…', () => _deleteConnection(c), primary: true),
        ]);
      case 'database':
        actions.addAll([
          PageAction(Icons.note_add_outlined, 'New SQL script', () => m.openScript(connId: id, db: '${r.ctx['db']}')),
          if (meta?['hasSchemas'] != true) PageAction(Icons.account_tree_outlined, 'ER diagram', () => m.openEr(id, r.ctx)),
          if (meta?['hasSchemas'] != true && !ro) PageAction(Icons.add_box_outlined, 'New table…', () => m.openTableDoc(id, r.ctx, 'table', create: true)),
          if (meta?['hasSchemas'] != true && !ro) PageAction(Icons.checklist, 'Select tables (truncate / drop)…', () => m.openTables(id, r.ctx)),
          PageAction(Icons.backup_outlined, 'Backup / Restore', () => m.openTool('backup', connId: id, db: '${r.ctx['db']}')),
          PageAction(Icons.compare_arrows, 'Transfer data…', () => m.openTool('transfer', connId: id, db: '${r.ctx['db']}')),
          if (!ro) PageAction(Icons.auto_awesome_motion_outlined, 'Generate data…', () => m.openGenerate(id, r.ctx)),
          PageAction(Icons.masks_outlined, 'Copy with masking…', () => m.openMask(id, r.ctx)),
          PageAction(Icons.sync_alt, 'Sync databases…', () => m.openSync(id, r.ctx)),
          PageAction(Icons.drive_file_move_outline, 'Migrate whole database…', () => m.openMigration(id, r.ctx)),
          PageAction(Icons.difference_outlined, 'Compare…', () => m.openTool('compare', connId: id, db: '${r.ctx['db']}')),
          PageAction(Icons.history_edu, 'Migrations', () => m.openTool('migrations', connId: id, db: '${r.ctx['db']}')),
          if (meta?['users'] != null && meta?['kind'] == 'mssql') PageAction(Icons.manage_accounts_outlined, 'Users and privileges', () => m.openTool('users', connId: id, db: '${r.ctx['db']}')),
          if (meta?['canCreateSchema'] == true && !ro) PageAction(Icons.create_new_folder_outlined, 'Create schema…', () => _createContainer(id, 'createSchema', '${r.ctx['db']}')),
          PageAction(Icons.refresh, 'Refresh', () => _refreshNode(r)),
          if (!ro) PageAction(Icons.delete_forever_outlined, 'Drop database…', () => _dropObject(r, 'database'), primary: true),
        ]);
      case 'schema':
        actions.addAll([
          PageAction(Icons.note_add_outlined, 'New SQL script', () => m.openScript(connId: id, db: '${r.ctx['db']}', text: meta?['kind'] == 'postgres' ? 'SET search_path TO "${r.ctx['schema']}";\n\n' : '')),
          PageAction(Icons.account_tree_outlined, 'ER diagram', () => m.openEr(id, r.ctx)),
          if (!ro) PageAction(Icons.add_box_outlined, 'New table…', () => m.openTableDoc(id, r.ctx, 'table', create: true)),
          if (!ro) PageAction(Icons.checklist, 'Select tables (truncate / drop)…', () => m.openTables(id, r.ctx)),
          PageAction(Icons.compare_arrows, 'Transfer data…', () => m.openTool('transfer', connId: id, db: r.ctx['db']?.toString(), schema: '${r.ctx['schema']}')),
          if (!ro) PageAction(Icons.auto_awesome_motion_outlined, 'Generate data…', () => m.openGenerate(id, r.ctx)),
          PageAction(Icons.masks_outlined, 'Copy with masking…', () => m.openMask(id, r.ctx)),
          PageAction(Icons.sync_alt, 'Sync databases…', () => m.openSync(id, r.ctx)),
          PageAction(Icons.drive_file_move_outline, 'Migrate whole database…', () => m.openMigration(id, r.ctx)),
          PageAction(Icons.difference_outlined, 'Compare…', () => m.openTool('compare', connId: id, db: r.ctx['db']?.toString(), schema: '${r.ctx['schema']}')),
          PageAction(Icons.refresh, 'Refresh', () => _refreshNode(r)),
          if (!ro) PageAction(Icons.delete_forever_outlined, 'Drop schema…', () => _dropObject(r, 'schema'), primary: true),
        ]);
      case 'group':
        actions.addAll([
          if (r.group == 'tables' && !ro) PageAction(Icons.add_box_outlined, 'New table…', () => m.openTableDoc(id, r.ctx, 'table', create: true)),
          if (r.group == 'tables' && !ro) PageAction(Icons.checklist, 'Select tables (truncate / drop)…', () => m.openTables(id, r.ctx)),
          PageAction(Icons.refresh, 'Refresh', () => _refreshNode(r)),
        ]);
      case 'table':
      case 'view':
        final qn = _qualified(meta, r.ctx);
        actions.addAll([
          PageAction(Icons.table_rows_outlined, 'Open data', () => m.openTableDoc(id, r.ctx, r.type, view: 'data')),
          if (r.type == 'table') PageAction(Icons.schema_outlined, 'Edit structure', () => m.openTableDoc(id, r.ctx, r.type, view: 'structure')),
          PageAction(Icons.code, 'View DDL', () => m.openTableDoc(id, r.ctx, r.type, view: 'ddl')),
          PageAction(Icons.note_add_outlined, 'New script: SELECT', () => m.openScript(connId: id, db: r.ctx['db']?.toString(), text: meta?['kind'] == 'mssql' ? 'SELECT TOP 100 *\nFROM $qn;\n' : 'SELECT *\nFROM $qn\nLIMIT 100;\n')),
          PageAction(Icons.download, 'Export…', () => exportDialog(context, m, connId: id, db: r.ctx['db']?.toString(), source: {'table': r.ctx}, name: '${r.ctx['name']}')),
          if (r.type == 'table' && !ro) PageAction(Icons.upload_file, 'Import CSV…', () => _importInto(r)),
          if (r.type == 'table' && !ro) PageAction(Icons.auto_awesome, 'Generate fake data…', () => m.openFake(id, r.ctx)),
          if (r.type == 'table' && !ro) PageAction(Icons.auto_awesome_motion_outlined, 'Generate data…', () => m.openGenerate(id, r.ctx)),
          if (r.type == 'table') PageAction(Icons.masks_outlined, 'Copy with masking…', () => m.openMask(id, r.ctx)),
          if (r.type == 'table') PageAction(Icons.sync_alt, 'Sync table…', () => m.openSync(id, r.ctx)),
          PageAction(Icons.copy, 'Copy name', () => copyText(context, qn)),
          PageAction(Icons.refresh, 'Refresh', () => _refreshNode(r)),
          if (r.type == 'table' && !ro) PageAction(Icons.cleaning_services_outlined, 'Truncate…', () => _truncate(r)),
          if (!ro) PageAction(Icons.delete_forever_outlined, 'Drop ${r.type}…', () => _dropObject(r, r.type), primary: true),
        ]);
      case 'procedure':
      case 'function':
      case 'sequence':
      case 'trigger':
        actions.addAll([
          PageAction(Icons.code, 'View DDL', () => _activate(r)),
          PageAction(Icons.copy, 'Copy name', () => copyText(context, '${r.item?['name']}')),
          if (!ro) PageAction(Icons.delete_forever_outlined, 'Drop ${r.type}…', () => _dropObject(r, r.type), primary: true),
        ]);
      case 'column':
        actions.add(PageAction(Icons.copy, 'Copy name', () => copyText(context, r.label)));
    }
    if (actions.isEmpty || !mounted) return;
    await showActions(context, title: r.label, actions: actions);
  }

  Future<void> _deleteConnection(Map<String, dynamic> c) async {
    if (!await confirm(context, 'Delete connection', message: 'Delete the connection ${c['name']}? Its query history goes with it. The database itself is not touched.', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    for (final d in [...m.docs.where((d) => d.connId == c['id'] && d.kind != 'sql')]) {
      m.docs.remove(d);
    }
    await run(context, () => m.api.delete('/api/sql/connections/${SqlModel.enc('${c['id']}')}'), done: 'Connection deleted');
    await m.refresh();
  }

  Future<void> _createContainer(String id, String action, [String? db]) async {
    final what = action == 'createDatabase' ? 'database' : 'schema';
    final name = TextEditingController();
    final done = await formSheet<String>(
      context,
      title: 'Create $what',
      ok: 'Create',
      fields: (ctx, set) => [Field('Name', name, mono: true, autofocus: true)],
      submit: (ctx) async {
        final n = name.text.trim();
        if (n.isEmpty) throw 'Type a name.';
        await req(m.api, 'POST', '${m.base(id)}/object', body: {'action': action, 'ctx': action == 'createDatabase' ? {'db': n} : {'db': db, 'schema': n}, 'apply': true});
        return n;
      },
    );
    if (done == null || !mounted) return;
    toast(context, 'Created $what $done');
    m.structureChanged(id);
  }

  Future<void> _dropObject(_Row r, String kind) async {
    final c = r.conn!;
    final id = '${c['id']}';
    final ctx = {...r.ctx, 'args': r.item?['args'], 'table': r.item?['table'], 'info': r.item?['info']};
    final body = {'action': 'drop', 'kind': kind, 'ctx': ctx};
    try {
      final s = asMap(await req(m.api, 'POST', '${m.base(id)}/object', body: body));
      final what = kind == 'database' ? r.ctx['db'] : kind == 'schema' ? r.ctx['schema'] : r.ctx['name'];
      if (!mounted) return;
      final yes = await showStatements(context, title: 'Drop $kind', intro: '$what${kind == 'table' || kind == 'database' || kind == 'schema' ? ' and everything in it' : ''} will be gone for good${c['env'] == 'prod' ? ' from ${c['name']}, a production connection' : ''}.', statements: asList(s['statements']).map((x) => '$x').toList(), ok: 'Drop $kind', danger: true);
      if (!yes) return;
      await req(m.api, 'POST', '${m.base(id)}/object', body: {...body, 'apply': true});
      if (mounted) toast(context, 'Dropped $what');
      m.docs.removeWhere((d) => d.connId == id && d.kind == 'table' && (d.title == '$what'));
      m.structureChanged(id);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _truncate(_Row r) async {
    final id = '${r.conn!['id']}';
    final body = {'action': 'truncate', 'kind': 'table', 'ctx': r.ctx};
    try {
      final s = asMap(await req(m.api, 'POST', '${m.base(id)}/object', body: body));
      if (!mounted) return;
      if (!await showStatements(context, title: 'Truncate table', intro: 'Every row of ${r.ctx['name']} is deleted. The table itself stays.', statements: asList(s['statements']).map((x) => '$x').toList(), ok: 'Delete all rows', danger: true)) return;
      await req(m.api, 'POST', '${m.base(id)}/object', body: {...body, 'apply': true});
      if (mounted) toast(context, '${r.ctx['name']} is empty now');
      m.structureChanged(id);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _importInto(_Row r) async {
    final id = '${r.conn!['id']}';
    try {
      final info = asMap(await m.api.get('${m.base(id)}/table', query: m.q(r.ctx)));
      if (!mounted) return;
      importDialog(context, m, connId: id, db: r.ctx['db']?.toString(), schema: r.ctx['schema']?.toString(), table: '${r.ctx['name']}', columns: asList(info['columns']).map(asMap).where((c) => c['generated'] == null || c['generated'] == false).toList(), onDone: () => _refreshNode(r));
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Widget _tree() {
    final nx = Nx.of(context);
    if (m.connections.isEmpty) {
      return ListView(children: [
        const Gap(30),
        EmptyState(icon: Icons.storage, title: 'No database connections yet', message: 'Add one: MySQL / MariaDB, PostgreSQL, SQLite, SQL Server, DuckDB, ClickHouse, CockroachDB, TiDB, libSQL.', action: FilledButton.icon(onPressed: () => connectionDialog(context, m), icon: const Icon(Icons.add_link), label: const Text('Connection'))),
      ]);
    }
    final rows = _rows();
    return ListView.builder(
      padding: const EdgeInsets.only(bottom: 40),
      itemCount: rows.length,
      itemBuilder: (context, i) {
        final r = rows[i];
        final pad = 6.0 + r.depth * 14.0;
        if (r.type == 'note') {
          return Padding(padding: EdgeInsets.fromLTRB(pad + 26, 4, 12, 4), child: Text(r.label, style: TextStyle(fontSize: 12, color: r.bad ? nx.bad : nx.muted)));
        }
        final twisty = r.expandable
            ? InkWell(onTap: () => _toggle(r), child: SizedBox(width: 26, height: 40, child: Icon(r.open ? Icons.expand_more : Icons.chevron_right, size: 20, color: nx.muted)))
            : const SizedBox(width: 26);
        Widget icon;
        Widget? trailing;
        if (r.type == 'conn') {
          final c = r.conn!;
          final id = '${c['id']}';
          final st = m.state(id);
          final err = asMap(c['status'])['error'];
          icon = Container(width: 10, height: 10, decoration: BoxDecoration(color: hexColor('${c['color'] ?? ''}'), shape: BoxShape.circle));
          trailing = Row(mainAxisSize: MainAxisSize.min, children: [
            if (c['env'] == 'prod') Padding(padding: const EdgeInsets.only(right: 4), child: StatusChip('PROD', color: nx.bad)),
            if (c['env'] == 'test') Padding(padding: const EdgeInsets.only(right: 4), child: StatusChip('TEST', color: nx.warn)),
            if (c['readOnly'] == true) Padding(padding: const EdgeInsets.only(right: 4), child: StatusChip('RO', color: nx.muted)),
            Text(
              m.connecting(id) ? 'connecting' : st == 'off' ? (err != null ? 'failed' : sqlKinds['${c['kind']}']?.split(' /').first ?? '') : st,
              style: TextStyle(fontSize: 11, color: st == 'connected' ? nx.good : err != null ? nx.bad : nx.muted),
            ),
            IconButton(icon: const Icon(Icons.more_vert, size: 20), onPressed: () => _rowMenu(r), visualDensity: VisualDensity.compact),
          ]);
        } else {
          const glyphs = {'database': Icons.storage, 'schema': Icons.folder_special_outlined, 'group': Icons.folder_outlined, 'folder': Icons.folder, 'table': Icons.table_chart_outlined, 'view': Icons.visibility_outlined, 'procedure': Icons.settings_suggest_outlined, 'function': Icons.functions, 'sequence': Icons.tag, 'trigger': Icons.bolt, 'index': Icons.sort, 'fk': Icons.link};
          icon = r.type == 'column'
              ? Icon(r.pk ? Icons.key : Icons.circle, size: r.pk ? 14 : 5, color: r.pk ? nx.warn : nx.muted)
              : Icon(glyphs[r.type] ?? Icons.circle, size: 17, color: r.dim ? nx.muted : nx.text2);
          trailing = r.sub.isEmpty ? null : ConstrainedBox(constraints: const BoxConstraints(maxWidth: 130), child: Text(r.sub, style: TextStyle(fontSize: 11, color: nx.muted), overflow: TextOverflow.ellipsis));
        }
        return InkWell(
          onTap: () => _activate(r),
          onLongPress: () => _rowMenu(r),
          child: SizedBox(
            height: r.type == 'conn' ? 46 : 38,
            child: Padding(
              padding: EdgeInsets.only(left: pad, right: 6),
              child: Row(children: [
                twisty,
                SizedBox(width: 22, child: Center(child: icon)),
                const Gap.h(6),
                Expanded(
                  child: Text(r.label, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: r.type == 'conn' ? 14.5 : 13.5, fontWeight: r.type == 'conn' || r.type == 'folder' ? FontWeight.w600 : null, color: r.dim ? nx.muted : nx.text, fontFamily: r.type == 'column' ? 'JetBrainsMono' : null)),
                ),
                ?trailing,
              ]),
            ),
          ),
        );
      },
    );
  }

  // ----- scripts, saved queries, history, open documents -----

  Widget _scriptsView() {
    final nx = Nx.of(context);
    if (_scripts == null || _scriptsV != m.scriptsVersion) {
      if (_scriptsV != m.scriptsVersion) WidgetsBinding.instance.addPostFrameCallback((_) => _loadScripts());
      if (_scripts == null) return const LoadingView();
    }
    final list = _scripts!.where((s) => _filter.isEmpty || '${s['name']}'.toLowerCase().contains(_filter)).toList();
    return RefreshIndicator(
      onRefresh: _loadScripts,
      child: ListView(children: [
        Padding(padding: const EdgeInsets.fromLTRB(12, 4, 12, 0), child: Buttons([FilledButton.tonalIcon(onPressed: () => m.openScript(), icon: const Icon(Icons.add, size: 18), label: const Text('New script'))])),
        if (list.isEmpty) Padding(padding: const EdgeInsets.all(20), child: Text(_scripts!.isEmpty ? 'No saved scripts yet. Write a script and Save it.' : 'No script matches.', style: TextStyle(color: nx.muted))),
        for (final s in list)
          ListTile(
            dense: true,
            leading: const Icon(Icons.description_outlined),
            title: Text('${s['name']}', overflow: TextOverflow.ellipsis),
            subtitle: Text('${humanBytes(s['size'] as num?)} · ${when(s['mtime'] as num?)}', style: TextStyle(fontSize: 11.5, color: nx.muted)),
            onTap: () => m.openScriptByName(context, '${s['name']}'),
            onLongPress: () => _scriptMenu('${s['name']}'),
            trailing: IconButton(icon: const Icon(Icons.more_vert, size: 20), onPressed: () => _scriptMenu('${s['name']}')),
          ),
      ]),
    );
  }

  Future<void> _scriptMenu(String name) async {
    await showActions(context, title: name, actions: [
      PageAction(Icons.open_in_new, 'Open', () => m.openScriptByName(context, name)),
      PageAction(Icons.drive_file_rename_outline, 'Rename…', () async {
        final to = await prompt(context, 'Rename script', initial: name);
        if (to == null || to.trim().isEmpty || !mounted) return;
        final r = await run(context, () => m.api.post('/api/sql/scripts/${Uri.encodeComponent(name)}/rename', {'to': to.trim()}));
        if (r == null) return;
        final newName = '${asMap(r)['name']}';
        final d = m.findDoc<EditorDoc>((d) => d.script == name);
        if (d != null) {
          d.script = newName;
          d.title = newName;
          d.changed();
        }
        m.changedScripts();
      }),
      PageAction(Icons.delete_outline, 'Delete…', () async {
        if (!await confirm(context, 'Delete script', message: 'Delete the saved script $name?', ok: 'Delete', danger: true)) return;
        if (!mounted) return;
        await run(context, () => m.api.delete('/api/sql/scripts/${Uri.encodeComponent(name)}'));
        final d = m.findDoc<EditorDoc>((d) => d.script == name);
        if (d != null) {
          d.script = null;
          d.changed();
        }
        m.changedScripts();
      }, primary: true),
    ]);
  }

  Future<void> _openSaved(Map<String, dynamic> q) async {
    final sql = await fillParams(context, q);
    if (sql == null) return;
    m.api.put('/api/sql/saved/${SqlModel.enc('${q['id']}')}', {'used': true}).catchError((_) => null);
    final active = m.activeDoc;
    final cid = '${q['connId'] ?? ''}';
    if (active is EditorDoc && (cid.isEmpty || active.connId == cid) && m.docs.contains(active)) {
      active.insert(sql);
      m.show(active);
    } else {
      m.openScript(connId: cid.isEmpty ? null : cid, text: '$sql\n', title: '${q['name']}');
    }
  }

  Widget _savedView() {
    final nx = Nx.of(context);
    if (_saved == null || _savedV != m.savedVersion) {
      if (_savedV != m.savedVersion) WidgetsBinding.instance.addPostFrameCallback((_) => _loadSaved());
      if (_saved == null) return const LoadingView();
    }
    final list = _saved!.where((q) => _filter.isEmpty || '${q['name']} ${q['folder']} ${q['sql']}'.toLowerCase().contains(_filter)).toList();
    final groups = <String, List<Map<String, dynamic>>>{};
    for (final q in list) {
      final g = '${q['folder'] ?? ''}'.isNotEmpty ? '${q['folder']}' : '${q['connId'] ?? ''}'.isNotEmpty ? (m.conn('${q['connId']}')?['name']?.toString() ?? 'Other') : 'Any connection';
      groups.putIfAbsent(g, () => []).add(q);
    }
    return RefreshIndicator(
      onRefresh: _loadSaved,
      child: ListView(children: [
        const Padding(padding: EdgeInsets.fromLTRB(16, 6, 16, 0), child: Note('Save a query from the editor (⋮ › ★ Save the query).')),
        if (list.isEmpty) Padding(padding: const EdgeInsets.all(20), child: Text(_saved!.isEmpty ? 'No saved queries yet.' : 'Nothing matches.', style: TextStyle(color: nx.muted))),
        for (final g in groups.entries) ...[
          Padding(padding: const EdgeInsets.fromLTRB(16, 12, 16, 2), child: Text(g.key.toUpperCase(), style: TextStyle(fontSize: 11, letterSpacing: 0.6, color: nx.muted, fontWeight: FontWeight.w600))),
          for (final q in g.value)
            ListTile(
              dense: true,
              title: Text('${q['favorite'] == true ? '★ ' : ''}${q['name']}', overflow: TextOverflow.ellipsis),
              subtitle: Text('${q['sql']}'.replaceAll(RegExp(r'\s+'), ' '), maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 11.5)),
              onTap: () => _openSaved(q),
              onLongPress: () => _savedMenu(q),
              trailing: IconButton(icon: const Icon(Icons.more_vert, size: 20), onPressed: () => _savedMenu(q)),
            ),
        ],
      ]),
    );
  }

  Future<void> _savedMenu(Map<String, dynamic> q) async {
    final sid = SqlModel.enc('${q['id']}');
    await showActions(context, title: '${q['name']}', actions: [
      PageAction(Icons.open_in_new, 'Open', () => _openSaved(q)),
      PageAction(q['favorite'] == true ? Icons.star : Icons.star_border, q['favorite'] == true ? 'Not a favourite' : 'Favourite', () async {
        await run(context, () => m.api.put('/api/sql/saved/$sid', {'favorite': q['favorite'] != true}));
        m.changedSaved();
      }),
      PageAction(Icons.edit_outlined, 'Edit…', () async {
        final r = await saveQueryDialog(context, m, connId: '${q['connId'] ?? ''}'.isEmpty ? m.currentConn : '${q['connId']}', sql: '${q['sql']}', existing: q);
        if (r != null) m.changedSaved();
      }),
      PageAction(Icons.delete_outline, 'Delete…', () async {
        if (!await confirm(context, 'Delete saved query', message: 'Delete ${q['name']}?', ok: 'Delete', danger: true)) return;
        if (!mounted) return;
        await run(context, () => m.api.delete('/api/sql/saved/$sid'));
        m.changedSaved();
      }, primary: true),
    ]);
  }

  Widget _historyView() {
    final nx = Nx.of(context);
    if (_history == null) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _loadHistory());
      return const LoadingView();
    }
    final list = _history!.where((h) => _filter.isEmpty || '${h['sql']}'.toLowerCase().contains(_filter)).toList();
    return RefreshIndicator(
      onRefresh: _loadHistory,
      child: ListView(children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 6, 4, 0),
          child: Row(children: [
            Expanded(
              child: Pick<String>(label: 'Connection', dense: true, value: _historyConn ?? '', items: [for (final c in m.connections) ('${c['id']}', '${c['name']}')], onChanged: (v) {
                _historyConn = v;
                _loadHistory();
              }),
            ),
            TextButton(
              onPressed: _history!.isEmpty
                  ? null
                  : () async {
                      if (!await confirm(context, 'Clear history', message: 'Forget every statement that was run on ${m.connName(_historyConn)}?', ok: 'Clear', danger: true)) return;
                      if (!mounted) return;
                      await run(context, () => m.api.delete('${m.base(_historyConn!)}/history'));
                      _loadHistory();
                    },
              child: Text('Clear', style: TextStyle(color: nx.bad)),
            ),
          ]),
        ),
        if (list.isEmpty) Padding(padding: const EdgeInsets.all(20), child: Text(_history!.isEmpty ? 'Statements you run on this connection show up here.' : 'Nothing matches.', style: TextStyle(color: nx.muted))),
        for (final h in list)
          ListTile(
            dense: true,
            title: Text('${h['sql']}'.replaceAll(RegExp(r'\s+'), ' '), maxLines: 3, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12, color: h['ok'] == true ? nx.text : nx.bad)),
            subtitle: Text(
              '${when(h['at'] as num?)} · ${fmtMs(h['ms'] as num?)}${'${h['db'] ?? ''}'.isNotEmpty ? ' · ${h['db']}' : ''}${h['ok'] == true ? (h['affected'] != null ? ' · ${h['affected']} affected' : ((h['rows'] as num?) ?? 0) > 0 ? ' · ${h['rows']} rows' : '') : ' · failed${h['error'] != null ? ': ${h['error']}' : ''}'}',
              style: TextStyle(fontSize: 11.5, color: nx.muted),
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
            ),
            onTap: () {
              final text = '${'${h['sql']}'.replaceAll(RegExp(r';\s*$'), '')};';
              final active = m.activeDoc;
              if (active is EditorDoc && active.connId == _historyConn && m.docs.contains(active)) {
                active.insert(text);
                m.show(active);
              } else {
                m.openScript(connId: _historyConn, db: '${h['db'] ?? ''}'.isEmpty ? null : '${h['db']}', text: '$text\n');
              }
            },
          ),
      ]),
    );
  }

  Widget _openDocs() {
    final nx = Nx.of(context);
    if (m.docs.isEmpty) return const EmptyState(icon: Icons.tab_unselected, title: 'Nothing open', message: 'Scripts, tables and tools you open stay here.');
    return ListView(children: [
      for (final d in m.docs)
        ListTile(
          leading: Icon(d.icon, color: hexColor('${m.conn(d.connId)?['color'] ?? ''}', nx.muted)),
          title: Text('${d.title}${d.dirty ? ' *' : ''}', overflow: TextOverflow.ellipsis),
          subtitle: d.connId == null ? null : Text(m.connName(d.connId), style: TextStyle(fontSize: 12, color: nx.muted)),
          onTap: () => m.show(d),
          trailing: IconButton(tooltip: 'Close', icon: const Icon(Icons.close), onPressed: () => m.closeDoc(context, d)),
        ),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final items = <(String, String)>[('tree', 'Navigator'), ('scripts', 'Scripts'), ('saved', 'Saved'), ('history', 'History'), if (widget.phone) ('open', 'Open · ${m.docs.length}')];
    // (the view remembered may be 'open', which only a phone has)
    final view = items.any((i) => i.$1 == _view) ? _view : 'tree';
    final body = switch (view) {
      'scripts' => _scriptsView(),
      'saved' => _savedView(),
      'history' => _historyView(),
      'open' => _openDocs(),
      _ => _tree(),
    };
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
        child: Segments<String>(value: view, items: items, onChanged: (v) {
          setState(() => _view = v);
          Prefs.setStr('sql.side', v);
          if (v == 'scripts') _loadScripts();
          if (v == 'saved') _loadSaved();
          if (v == 'history') _loadHistory();
        }),
      ),
      if (view != 'open')
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 6, 12, 4),
          child: SearchField(
            hint: switch (_view) { 'scripts' => 'Filter scripts', 'saved' => 'Filter saved queries', 'history' => 'Filter the history', _ => 'Filter tables, views...' },
            onChanged: (v) => setState(() => _filter = v.trim().toLowerCase()),
          ),
        ),
      Expanded(child: body),
    ]);
  }
}

class _Row {
  _Row({required this.key, required this.depth, required this.type, required this.label, this.sub = '', this.expandable = false, this.open = false, this.conn, this.ctx = const {}, this.item, this.pk = false, this.dim = false, this.group, this.folder}) : bad = false;
  _Row.note(this.depth, this.label, this.bad)
      : key = '',
        type = 'note',
        sub = '',
        expandable = false,
        open = false,
        conn = null,
        ctx = const {},
        item = null,
        pk = false,
        dim = false,
        group = null,
        folder = null;
  final String key, type, label, sub;
  final int depth;
  final bool expandable, open, pk, dim, bad;
  final Map<String, dynamic>? conn;
  final Map<String, dynamic> ctx;
  final Map<String, dynamic>? item;
  final String? group, folder;
}

// ---------------------------------------------------------------- the connection dialog

Future<void> connectionDialog(BuildContext context, SqlModel m, {Map<String, dynamic>? conn, String folder = ''}) async {
  final servers = await m.sshServers();
  if (!context.mounted) return;
  final c = conn;
  String v(String k, [String d = '']) => '${c?[k] ?? d}';
  var kind = v('kind', 'mysql');
  var color = v('color', sqlKindColors[kind] ?? '#38bdf8');
  var colorTouched = c != null;
  final name = TextEditingController(text: v('name'));
  final url = TextEditingController(text: kind == 'libsql' ? v('host') : '');
  final token = TextEditingController();
  final host = TextEditingController(text: kind == 'libsql' ? '' : v('host'));
  final port = TextEditingController(text: v('port'));
  final user = TextEditingController(text: v('user'));
  final password = TextEditingController();
  final database = TextEditingController(text: v('database'));
  var ssl = v('ssl', 'off');
  final ca = TextEditingController(text: v('sslCa'));
  final cert = TextEditingController(text: v('sslCert'));
  final key = TextEditingController(text: v('sslKey'));
  var ssh = v('sshServerId');
  var jump = v('sshJumpServerId');
  var savePassword = c?['savePassword'] != false;
  final file = TextEditingController(text: v('file'));
  var createIfMissing = c?['createIfMissing'] != false;
  var env = v('env', 'dev');
  final folderC = TextEditingController(text: c?['folder']?.toString() ?? folder);
  var readOnly = c?['readOnly'] == true;
  var autoReconnect = c?['autoReconnect'] != false;
  // "From the Vault…" beside user and password (linked after the save)
  final vault = VaultLink(collection: 'databases', user: user, passwords: [password]);
  await vault.load(m.api, c);
  if (!context.mounted) return;
  final folders = m.connections.map((x) => '${x['folder'] ?? ''}').where((f) => f.isNotEmpty).toSet().toList();
  final serverItems = [for (final s in servers) ('${s['id']}', '${s['name']} (${'${s['username'] ?? ''}'.isEmpty ? '' : '${s['username']}@'}${s['host']})')];

  Map<String, dynamic> body() {
    final isUrl = kind == 'libsql';
    final pw = isUrl ? token.text : password.text;
    return {
      'kind': kind,
      'name': name.text,
      'color': color,
      'host': isUrl ? url.text : host.text,
      'port': isUrl ? '' : port.text,
      'user': user.text,
      if (pw.isNotEmpty) 'password': pw,
      'savePassword': savePassword,
      'database': database.text,
      'ssl': ssl,
      'sslCa': ca.text,
      'sslCert': cert.text,
      'sslKey': key.text,
      'sshServerId': ssh,
      'sshJumpServerId': ssh.isEmpty ? '' : jump,
      'file': file.text,
      'createIfMissing': createIfMissing,
      'env': env,
      'folder': folderC.text,
      'readOnly': readOnly,
      'autoReconnect': autoReconnect,
    };
  }

  final saved = await formSheet<Map<String, dynamic>>(
    context,
    title: c != null ? 'Edit connection' : 'Add connection',
    ok: c != null ? 'Save' : 'Add connection',
    fields: (ctx, set) {
      final nx = Nx.of(ctx);
      final isFile = isFileKind(kind);
      final isUrl = kind == 'libsql';
      return [
        Pick<String>(label: 'Database type', value: kind, items: [for (final e in sqlKinds.entries) (e.key, e.value)], onChanged: c != null
            ? null
            : (x) => set(() {
                  kind = x;
                  if (!colorTouched) color = sqlKindColors[x] ?? color;
                })),
        Field('Name (optional)', name, hint: 'e.g. shop production'),
        Wrap(spacing: 6, runSpacing: 6, children: [
          for (final sw in {...sqlKindColors.values, '#94a3b8', '#ec4899'})
            InkWell(
              onTap: () => set(() {
                color = sw;
                colorTouched = true;
              }),
              child: Container(width: 28, height: 28, decoration: BoxDecoration(color: hexColor(sw), shape: BoxShape.circle, border: Border.all(color: color.toLowerCase() == sw ? nx.text : Colors.transparent, width: 2.5))),
            ),
        ]),
        const Gap(10),
        if (isUrl) ...[
          Field('URL', url, hint: 'libsql://mydb-me.turso.io or http://127.0.0.1:8080', mono: true),
          Field('Auth token (empty for a server without tokens)', token, obscure: true, hint: c?['hasPassword'] == true ? '(saved - leave empty to keep it)' : null),
        ],
        if (!isFile && !isUrl) ...[
          Field('Host', host, hint: 'localhost or db.example.com', mono: true),
          Field('Port', port, hint: '${sqlPorts[kind] ?? ''}', number: true),
          Field('User', user, mono: true, enabled: !vault.linked),
          Field('Password', password, obscure: true, enabled: !vault.linked, hint: vault.linked ? '(from the Vault)' : c?['hasPassword'] == true ? '(saved - leave empty to keep it)' : null),
          vault.row(ctx, () => set(() {})),
          Field('Database (optional)', database, hint: 'the one to open first', mono: true),
          Pick<String>(label: 'Encryption (TLS)', value: ssl, items: const [('off', 'Off'), ('require', 'On, without checking the certificate'), ('verify', 'On, and the certificate must be valid')], onChanged: (x) => set(() => ssl = x)),
          if (ssl != 'off' && kind != 'clickhouse') ...[
            Field('CA certificate (file on the server)', ca, hint: '/etc/ssl/db-ca.pem', mono: true),
            Field('Client certificate', cert, mono: true),
            Field('Client key', key, mono: true),
          ],
          Pick<String>(label: 'Reach it through an SSH tunnel', value: ssh, items: [('', 'No tunnel: connect directly'), ...serverItems], onChanged: (x) => set(() => ssh = x)),
          if (ssh.isNotEmpty) ...[
            Pick<String>(label: 'Through a jump server first', value: jump, items: [('', 'No jump server'), ...serverItems], onChanged: (x) => set(() => jump = x)),
            const Note('Host and port are then seen from that SSH server: a database on the server itself is 127.0.0.1. The SSH servers are the ones saved in the SSH menu.'),
          ],
          Check('Save the password (encrypted on the server). Off: ask each time I connect.', savePassword, (x) => set(() => savePassword = x)),
        ],
        if (isFile) ...[
          Field('Database file on the server', file, hint: '/home/me/data/app.db', mono: true),
          Check('Create the file if it is missing', createIfMissing, (x) => set(() => createIfMissing = x)),
          if (kind == 'duckdb') const Note('DuckDB: :memory: opens a database that lives until you disconnect.'),
        ],
        Pick<String>(label: 'Kind of data', value: env, items: const [('dev', 'Development'), ('test', 'Test'), ('prod', 'Production (asks before destructive statements)')], onChanged: (x) => set(() => env = x)),
        Field('Folder (optional, a/b nests)', folderC, mono: true, helper: folders.isEmpty ? null : 'Folders: ${folders.join(', ')}'),
        Check('Read-only: never change anything', readOnly, (x) => set(() => readOnly = x)),
        Check('Reconnect automatically when the connection is lost', autoReconnect, (x) => set(() => autoReconnect = x)),
      ];
    },
    extra: [
      (
        'Test connection',
        (ctx) async {
          String? trust;
          for (;;) {
            try {
              final res = asMap(await req(m.api, 'POST', '/api/sql/test', body: {...body(), 'id': ?c?['id'], 'trustHostKey': ?trust}));
              return 'Connected${res['tunnel'] != null ? ' through ${res['tunnel']}' : ''}: ${sqlKinds[kind]?.split(' /').first} ${res['version']}';
            } on ReqError catch (e) {
              final hk = e.data?['hostKey'];
              if (hk != null && ctx.mounted) {
                final k = asMap(hk);
                if (await confirm(ctx, 'Unknown host', message: '${k['host']}:${k['port']}\n\n${k['type']} ${k['fingerprint']}\n\nTrust it?', ok: 'Trust')) {
                  trust = '${k['fingerprint']}';
                  continue;
                }
                throw "Not connected: the SSH server's host key was not trusted.";
              }
              rethrow;
            }
          }
        },
      ),
    ],
    submit: (ctx) async {
      final saved = asMap(c != null ? await req(m.api, 'PUT', '/api/sql/connections/${SqlModel.enc('${c['id']}')}', body: body()) : await req(m.api, 'POST', '/api/sql/connections', body: body()));
      if (!isFileKind(kind) && kind != 'libsql') await vault.commit(m.api, '${saved['id'] ?? c?['id'] ?? ''}');
      return saved;
    },
  );
  if (saved == null) return;
  if (context.mounted) toast(context, c != null ? 'Saved ${saved['name']}' : 'Added ${saved['name']}');
  await m.refresh();
}
