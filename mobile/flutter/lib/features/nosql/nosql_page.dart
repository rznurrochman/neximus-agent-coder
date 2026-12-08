// Redis & MongoDB (web/js/nosql.js): the saved connections; a connection opens beside the list on a tablet (a page of
// its own on a phone) with what is picked (a Redis database, a MongoDB database and collection) and four parts:
// Browser (keys / documents), Console, Monitor, Import / Export. The clients run on the server (/api/nosql/*).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../sql/dev_shared.dart';
import 'nosql_model.dart';
import 'nosql_mongo.dart';
import 'nosql_redis.dart';

class NosqlPage extends StatefulWidget {
  const NosqlPage({super.key});

  @override
  State<NosqlPage> createState() => _NosqlPageState();
}

class _NosqlPageState extends State<NosqlPage> {
  late final NosqlModel m = NosqlModel(apiOf(context));
  String _filter = '';
  /// the connection open last (remembered: Prefs 'nosql.conn'; shown at the start beside the list on a tablet)
  String? _current = Prefs.str('nosql.conn');

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => m.refresh());
  }

  @override
  void dispose() {
    m.dispose();
    super.dispose();
  }

  Color _color(Map<String, dynamic> c) => parseColor('${c['color'] ?? ''}') ?? (c['kind'] == 'mongo' ? const Color(0xFF13AA52) : const Color(0xFFDC382D));

  Future<void> _actions(Map<String, dynamic> c) async {
    final id = '${c['id']}';
    final connected = c['connected'] == true;
    await showActions(context, title: '${c['name']}', actions: [
      connected ? PageAction(Icons.link_off, 'Disconnect', () => m.disconnect(id)) : PageAction(Icons.link, 'Connect', () => m.connect(context, id)),
      PageAction(Icons.edit, 'Edit...', () => connDialog(context, m, c)),
      PageAction(Icons.copy_all, 'Duplicate', () => run(context, () async {
            await m.api.post('/api/nosql/conns/${NosqlModel.enc(id)}/dup');
            await m.refresh();
          })),
      if (connected) PageAction(Icons.refresh, 'Reload the databases', () {
        m.forget(id);
        m.loadDbs(id);
      }),
      if (connected && c['kind'] == 'mongo') PageAction(Icons.create_new_folder_outlined, 'New database...', () => newCollection(context, m, id, null)),
      PageAction(Icons.delete_outline, 'Delete...', () async {
        if (!await confirm(context, 'Delete connection', message: 'Delete the connection ${c['name']}? Its server and data are not touched.', ok: 'Delete', danger: true)) return;
        if (!mounted) return;
        await run(context, () => m.api.delete('/api/nosql/conns/${NosqlModel.enc(id)}'));
        if (_current == id) _current = null;
        await m.refresh();
      }, primary: true),
    ]);
  }

  Widget _list(void Function(String) open) {
    final nx = Nx.of(context);
    final list = m.conns.where((c) => _filter.isEmpty || '${c['name']} ${c['address']}'.toLowerCase().contains(_filter)).toList();
    return Column(children: [
      Padding(padding: const EdgeInsets.fromLTRB(12, 10, 12, 4), child: SearchField(hint: 'Filter connections', onChanged: (v) => setState(() => _filter = v.trim().toLowerCase()))),
      Expanded(
        child: RefreshIndicator(
          onRefresh: m.refresh,
          child: m.conns.isEmpty
              ? ListView(children: [
                  const Gap(40),
                  EmptyState(
                    icon: Icons.data_object,
                    title: 'No connections yet',
                    message: 'Add a Redis server (host and port, or a redis:// URL) or a MongoDB server (mongodb:// or mongodb+srv:// connection string).',
                    action: FilledButton.icon(onPressed: () => connDialog(context, m, null), icon: const Icon(Icons.add), label: const Text('Connection')),
                  ),
                ])
              : ListView.builder(
                  padding: const EdgeInsets.only(bottom: 90),
                  itemCount: list.length,
                  itemBuilder: (context, i) {
                    final c = list[i];
                    final id = '${c['id']}';
                    final connected = c['connected'] == true;
                    final connecting = m.busy.contains(id) || c['connecting'] == true;
                    final mongo = c['kind'] == 'mongo';
                    final dbs = m.dbsOf[id];
                    final info = connected && dbs != null
                        ? (mongo ? plural(asList(dbs['dbs']).length, 'database') : '${asList(dbs['dbs']).fold<int>(0, (a, d) => a + ((asList(d).length > 1 ? asList(d)[1] as num? : 0) ?? 0).toInt())} keys')
                        : '';
                    return ListTile(
                      selected: id == _current,
                      selectedTileColor: nx.accentSoft,
                      leading: CircleAvatar(
                        radius: 18,
                        backgroundColor: _color(c).withValues(alpha: 0.18),
                        child: Text(mongo ? 'M' : 'R', style: TextStyle(color: _color(c), fontWeight: FontWeight.w700)),
                      ),
                      title: Row(children: [
                        Flexible(child: Text('${c['name']}', overflow: TextOverflow.ellipsis)),
                        if (c['env'] == 'prod') const Padding(padding: EdgeInsets.only(left: 6), child: StatusChip('PROD', icon: Icons.warning_amber)),
                        if (c['env'] == 'test') Padding(padding: const EdgeInsets.only(left: 6), child: StatusChip('TEST', color: nx.warn)),
                        if (c['readOnly'] == true) Padding(padding: const EdgeInsets.only(left: 6), child: StatusChip('RO', color: nx.muted)),
                      ]),
                      subtitle: Text(
                        [connecting ? 'connecting...' : connected ? 'connected${c['version'] != null ? ' · ${c['version']}' : ''}' : (m.lastError[id] ?? '${c['address']}'), if (info.isNotEmpty) info].join(' · '),
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(fontSize: 12.5, color: connected ? nx.good : m.lastError[id] != null ? nx.bad : nx.muted),
                      ),
                      trailing: IconButton(icon: const Icon(Icons.more_vert), onPressed: () => _actions(c)),
                      onTap: () {
                        setState(() => _current = id);
                        Prefs.setStr('nosql.conn', id);
                        open(id);
                      },
                      onLongPress: () => _actions(c),
                    );
                  },
                ),
        ),
      ),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: m,
      builder: (context, _) {
        Widget body;
        if (!m.loaded) {
          body = const LoadingView();
        } else if (m.error != null && m.conns.isEmpty) {
          body = ErrorView(error: m.error!, onRetry: m.refresh);
        } else {
          body = ListDetail<String>(
            selected: m.conn(_current ?? '') != null ? _current : null,
            listWidth: 330,
            detailTitle: (id) => '${m.conn(id)?['name'] ?? ''}',
            empty: const EmptyState(icon: Icons.data_object, title: 'Redis & MongoDB', message: 'Pick a connection: browse keys and documents, run commands and queries, watch the server, import and export.'),
            list: (ctx, open) => _list(open),
            detail: (ctx, id) => NsConnView(model: m, id: id),
          );
        }
        return NxPage(
          title: 'Redis & MongoDB',
          subtitle: m.conns.isEmpty ? null : plural(m.conns.length, 'connection'),
          actions: [PageAction(Icons.refresh, 'Refresh', m.refresh)],
          fab: FloatingActionButton.extended(onPressed: () => connDialog(context, m, null), icon: const Icon(Icons.add), label: const Text('Connection')),
          body: body,
        );
      },
    );
  }
}

Color? parseColor(String hex) {
  var h = hex.trim().replaceFirst('#', '');
  if (h.length == 3) h = h.split('').map((c) => '$c$c').join();
  if (h.length != 6) return null;
  final v = int.tryParse(h, radix: 16);
  return v == null ? null : Color(0xFF000000 | v);
}

const _swatches = ['#dc382d', '#13aa52', '#38bdf8', '#818cf8', '#f59e0b', '#ec4899', '#14b8a6', '#a3e635', '#94a3b8'];

/// The connection dialog (new or edit), with Test.
Future<void> connDialog(BuildContext context, NosqlModel m, Map<String, dynamic>? e) async {
  final existing = e != null;
  var kind = '${e?['kind'] ?? 'redis'}';
  var color = '${e?['color'] ?? ''}'.isEmpty ? (kind == 'mongo' ? '#13aa52' : '#dc382d') : '${e!['color']}';
  var urlMode = '${e?['url'] ?? ''}'.isNotEmpty;
  final name = TextEditingController(text: '${e?['name'] ?? ''}');
  final url = TextEditingController(text: '${e?['url'] ?? ''}');
  final host = TextEditingController(text: urlMode ? '' : '${e?['host'] ?? ''}');
  final port = TextEditingController(text: urlMode ? '' : '${e?['port'] ?? ''}');
  final user = TextEditingController(text: urlMode ? '' : '${e?['user'] ?? ''}');
  final database = TextEditingController(text: urlMode ? '' : '${e?['database'] ?? ''}');
  final password = TextEditingController();
  final ca = TextEditingController(text: '${e?['tlsCa'] ?? ''}');
  final cert = TextEditingController(text: '${e?['tlsCert'] ?? ''}');
  final key = TextEditingController(text: '${e?['tlsKey'] ?? ''}');
  var savePassword = e?['savePassword'] != false;
  var tls = e?['tls'] == true;
  var insecure = e?['tlsInsecure'] == true;
  var ssh = '${e?['sshServerId'] ?? ''}';
  var jump = '${e?['sshJumpServerId'] ?? ''}';
  var env = '${e?['env'] ?? 'dev'}';
  var readOnly = e?['readOnly'] == true;

  Map<String, dynamic> body() => {
        'id': e?['id'] ?? '',
        'kind': kind,
        'name': name.text,
        'color': color,
        'url': urlMode ? url.text : '',
        'host': urlMode ? '' : host.text,
        'port': urlMode ? '' : port.text,
        'user': urlMode ? '' : user.text,
        'database': urlMode ? '' : database.text,
        'password': password.text,
        'savePassword': savePassword,
        'tls': tls,
        'tlsInsecure': insecure,
        'tlsCa': ca.text,
        'tlsCert': cert.text,
        'tlsKey': key.text,
        'sshServerId': ssh,
        'sshJumpServerId': ssh.isEmpty ? '' : jump,
        'env': env,
        'readOnly': readOnly,
      };

  // "From the Vault…" beside user and password (linked after the save)
  final vault = VaultLink(collection: 'nosqlConnections', user: user, passwords: [password]);
  await vault.load(m.api, e);
  if (!context.mounted) return;
  final servers = [for (final s in m.servers) ('${s['id']}', '${s['name']} (${'${s['username'] ?? ''}'.isEmpty ? '' : '${s['username']}@'}${s['host']})')];
  final saved = await formSheet<Map<String, dynamic>>(
    context,
    title: existing ? 'Edit ${e['name']}' : 'New connection',
    ok: existing ? 'Save' : 'Add',
    fields: (ctx, set) {
      final mongo = kind == 'mongo';
      final nx = Nx.of(ctx);
      return [
        Pick<String>(
          label: 'Server',
          value: kind,
          items: const [('redis', 'Redis'), ('mongo', 'MongoDB')],
          onChanged: existing
              ? null
              : (v) => set(() {
                    kind = v;
                    color = v == 'mongo' ? '#13aa52' : '#dc382d';
                  }),
        ),
        Field('Name (optional)', name, hint: 'e.g. cache production'),
        Wrap(spacing: 6, runSpacing: 6, children: [
          for (final sw in _swatches)
            InkWell(
              onTap: () => set(() => color = sw),
              child: Container(
                width: 30,
                height: 30,
                decoration: BoxDecoration(color: parseColor(sw), shape: BoxShape.circle, border: Border.all(color: color.toLowerCase() == sw ? nx.text : Colors.transparent, width: 2.5)),
              ),
            ),
        ]),
        const Gap(10),
        Segments<bool>(value: urlMode, items: const [(false, 'Host and port'), (true, 'Connection string (URL)')], onChanged: (v) => set(() => urlMode = v)),
        const Gap(8),
        if (urlMode) ...[
          Field('Connection string', url, mono: true, hint: mongo ? 'mongodb+srv://user@cluster0.example.net/app' : 'redis://user@host:6379/0 or rediss://host:6380'),
          Note(mongo
              ? 'mongodb:// or mongodb+srv://. Options read from the string: authSource, authMechanism, tls, tlsCAFile, tlsCertificateKeyFile, tlsAllowInvalidCertificates, replicaSet, directConnection. A password in the string is moved to the password field (saved encrypted).'
              : 'redis:// or rediss:// (TLS on). A password in the URL is moved to the password field (saved encrypted).'),
        ] else ...[
          Field('Host', host, hint: 'localhost or cache.example.com', mono: true),
          Field('Port', port, hint: mongo ? '27017' : '6379', number: true),
          Field(mongo ? 'User (optional)' : 'User (Redis 6 ACL, optional)', user, mono: true, enabled: !vault.linked),
          Field(mongo ? 'Database (optional)' : 'Database index', database, hint: mongo ? 'test' : '0', mono: true),
        ],
        Field('Password', password, obscure: true, enabled: !vault.linked, hint: vault.linked ? '(from the Vault)' : e?['hasPassword'] == true ? '(saved - leave empty to keep it)' : null),
        vault.row(ctx, () => set(() {})),
        Check('Save the password', savePassword, (v) => set(() => savePassword = v), subtitle: "encrypted, for the server's user; off: asked for each time"),
        Check('Encrypt the connection (TLS)', tls, (v) => set(() => tls = v)),
        if (tls || urlMode) ...[
          Check('Do not check the certificate', insecure, (v) => set(() => insecure = v), subtitle: 'only for self-signed test servers'),
          Field('CA certificate (PEM file on the server)', ca, hint: 'system CAs', mono: true),
          Field('Client certificate', cert, hint: 'none', mono: true),
          Field('Client key', key, hint: 'none', mono: true),
        ],
        Pick<String>(label: 'Reach it through an SSH tunnel', value: ssh, items: [('', 'No tunnel: connect directly'), ...servers], onChanged: (v) => set(() => ssh = v)),
        if (ssh.isNotEmpty && servers.length > 1) Pick<String>(label: 'Jump server', value: jump, items: [('', 'No jump server: reach it directly'), for (final s in servers) (s.$1, 'Through ${s.$2}')], onChanged: (v) => set(() => jump = v)),
        if (ssh.isNotEmpty) const Note('Hosts are then seen from that SSH server: a server on the SSH machine itself is 127.0.0.1. The SSH servers are the ones saved in the SSH menu.'),
        Pick<String>(label: 'Kind of data', value: env, items: const [('dev', 'Development'), ('test', 'Test'), ('prod', 'Production (asks before every change)')], onChanged: (v) => set(() => env = v)),
        Check('Read-only: never change anything', readOnly, (v) => set(() => readOnly = v)),
      ];
    },
    extra: [
      (
        'Test',
        (ctx) async {
          Future<Map<String, dynamic>> tryIt(List<String> trust) async {
            final r = asMap(await m.api.post('/api/nosql/conns/test', {...body(), 'trust': trust}));
            if (r['hostKey'] != null && ctx.mounted) {
              final hk = asMap(r['hostKey']);
              final ok = await confirm(ctx, 'Unknown host', message: '${hk['host']}:${hk['port']}\n\n${hk['keyType']} ${hk['fingerprint']}\n\nTrust it?', ok: 'Trust');
              return ok ? tryIt([...trust, '${hk['fingerprint']}']) : {'ok': false, 'error': 'The host key was not trusted.'};
            }
            return r;
          }

          final r = await tryIt([]);
          if (r['ok'] == true) return '✓ ${r['version']}${r['via'] != null ? ' (through ${r['via']})' : ''}';
          throw '✗ ${'${r['error'] ?? ''}'.isEmpty ? 'A password is needed.' : r['error']}';
        },
      ),
    ],
    submit: (ctx) async {
      final done = asMap(existing ? await m.api.put('/api/nosql/conns/${NosqlModel.enc('${e['id']}')}', body()) : await m.api.post('/api/nosql/conns', body()));
      await vault.commit(m.api, '${done['id'] ?? e?['id'] ?? ''}');
      return done;
    },
  );
  if (saved == null) return;
  await m.refresh();
  if (!existing && context.mounted) m.connect(context, '${saved['id']}');
}

/// A new collection in [db] (or a new database with its first collection when [db] is null).
Future<void> newCollection(BuildContext context, NosqlModel m, String id, String? db) async {
  final dbName = TextEditingController();
  final name = TextEditingController();
  final r = await formSheet<String>(
    context,
    title: db == null ? 'New database' : 'New collection in $db',
    ok: 'Create',
    fields: (ctx, set) => [
      if (db == null) ...[const Note('A MongoDB database exists once it has a collection.'), Field('Database', dbName, mono: true)],
      Field('Collection', name, mono: true),
    ],
    submit: (ctx) async {
      final d = db ?? dbName.text.trim();
      await m.api.post('${m.base(id)}/coll/create', {'db': d, 'name': name.text});
      return d;
    },
  );
  if (r == null) return;
  if (db == null) await m.loadDbs(id);
  m.pick(id, db: r, coll: name.text.trim());
  await m.loadColls(id, r);
}

// ---------------------------------------------------------------- a connection

class NsConnView extends StatefulWidget {
  const NsConnView({super.key, required this.model, required this.id});
  final NosqlModel model;
  final String id;
  @override
  State<NsConnView> createState() => _NsConnViewState();
}

class _NsConnViewState extends State<NsConnView> with SingleTickerProviderStateMixin {
  // (the tab is remembered: Prefs 'nosql.tab')
  late final TabController _tabs = TabController(length: 4, vsync: this, initialIndex: (Prefs.number('nosql.tab') ?? 0).clamp(0, 3))
    ..addListener(() {
      setState(() {});
      if (!_tabs.indexIsChanging && Prefs.number('nosql.tab') != _tabs.index) Prefs.setNumber('nosql.tab', _tabs.index);
    });
  final _consoleIn = TextEditingController();
  NosqlModel get m => widget.model;
  String get id => widget.id;

  @override
  void dispose() {
    _tabs.dispose();
    super.dispose();
  }

  Future<void> _dropColl(String db, String coll) async {
    if (!await confirm(context, 'Drop collection', message: 'Drop $db.$coll and all its documents and indexes? This cannot be undone.', ok: 'Drop', danger: true)) return;
    if (!mounted || !await m.mayWrite(context, id, 'Drop a collection?')) return;
    if (!mounted) return;
    await run(context, () => m.api.post('${m.base(id)}/coll/drop', {'db': db, 'name': coll}), done: 'Dropped $coll');
    m.pick(id, clearColl: true);
    await m.loadColls(id, db);
  }

  Future<void> _dropDb(String db) async {
    if (!await confirm(context, 'Drop database', message: 'Drop the database $db with all its collections? This cannot be undone.', ok: 'Drop', danger: true)) return;
    if (!mounted || !await m.mayWrite(context, id, 'Drop a database?')) return;
    if (!mounted) return;
    await run(context, () => m.api.post('${m.base(id)}/db/drop', {'db': db}), done: 'Dropped $db');
    m.collsOf.remove('$id|$db');
    m.pick(id, db: '', clearColl: true);
    await m.loadDbs(id);
  }

  Widget _where(Map<String, dynamic> c) {
    final d = m.dbsOf[id];
    final s = m.sel(id);
    if (d == null) return const LinearProgressIndicator(minHeight: 2);
    if (c['kind'] == 'redis') {
      final dbs = asList(d['dbs']).map(asList).toList();
      final items = dbs.isEmpty ? [(0, 'db0')] : [for (final x in dbs) ((x[0] as num).toInt(), 'db${x[0]}${x.length > 1 && (x[1] as num? ?? 0) > 0 ? ' · ${plural((x[1] as num).toInt(), 'key')}' : ''}')];
      final count = (d['count'] as num?)?.toInt() ?? 0;
      final all = [...items];
      for (var i = 0; i < count && all.length < 64; i++) {
        if (!all.any((x) => x.$1 == i)) all.add((i, 'db$i'));
      }
      all.sort((a, b) => a.$1.compareTo(b.$1));
      return SizedBox(width: 260, child: Pick<int>(label: 'Database', dense: true, value: s.db is int ? s.db as int : 0, items: all, onChanged: (v) => m.pick(id, db: v)));
    }
    final dbs = asList(d['dbs']).map(asList).toList();
    final colls = m.collsOf['$id|${s.db}'];
    return Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
      SizedBox(
        width: 220,
        child: Pick<String>(label: 'Database', dense: true, value: '${s.db}', items: [for (final x in dbs) ('${x[0]}', '${x[0]}${x.length > 1 && (x[1] as num? ?? 0) > 0 ? ' · ${humanBytes(x[1] as num)}' : ''}')], onChanged: (v) => m.pick(id, db: v, clearColl: true)),
      ),
      SizedBox(
        width: 240,
        child: colls == null
            ? const LinearProgressIndicator(minHeight: 2)
            : Pick<String>(
                label: 'Collection',
                dense: true,
                value: s.coll ?? '',
                items: [('', colls.isEmpty ? '(none)' : '(pick one)'), for (final x in colls) ('${x['name']}', '${x['kind'] == 'view' ? '[view] ' : ''}${x['name']}${x['count'] != null ? ' · ${fmtCount(x['count'] as num)}' : ''}')],
                onChanged: (v) => v.isEmpty ? m.pick(id, clearColl: true) : m.pick(id, coll: v),
              ),
      ),
      PopupMenuButton<int>(
        tooltip: 'Database actions',
        icon: const Icon(Icons.more_horiz),
        onSelected: (i) {
          final db = '${s.db}';
          switch (i) {
            case 0:
              newCollection(context, m, id, db);
            case 1:
              m.loadColls(id, db);
            case 2:
              if (s.coll != null) {
                _consoleIn.text = 'db.${s.coll}.find({})';
                _tabs.animateTo(1);
              }
            case 3:
              if (s.coll != null) _dropColl(db, s.coll!);
            case 4:
              _dropDb(db);
            case 5:
              newCollection(context, m, id, null);
          }
        },
        itemBuilder: (_) => [
          const PopupMenuItem(value: 0, child: Text('New collection...')),
          const PopupMenuItem(value: 5, child: Text('New database...')),
          const PopupMenuItem(value: 1, child: Text('Reload the collections')),
          if (s.coll != null) const PopupMenuItem(value: 2, child: Text('Open in the console')),
          if (s.coll != null) PopupMenuItem(value: 3, child: Text('Drop collection ${s.coll}...')),
          PopupMenuItem(value: 4, child: Text('Drop database ${s.db}...')),
        ],
      ),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: m,
      builder: (context, _) {
        final nx = Nx.of(context);
        final c = m.conn(id);
        if (c == null) return const EmptyState(icon: Icons.help_outline, title: 'This connection is gone');
        final connected = c['connected'] == true;
        final busy = m.busy.contains(id) || c['connecting'] == true;
        final mongo = c['kind'] == 'mongo';
        final status = busy
            ? 'Connecting...'
            : connected
                ? [c['version'] ?? '', if (c['via'] != null) 'through ${c['via']}', if (c['readOnly'] == true) 'read-only'].where((x) => '$x'.isNotEmpty).join(' · ')
                : m.lastError[id] ?? 'Not connected';
        final head = Padding(
          padding: const EdgeInsets.fromLTRB(16, 8, 8, 4),
          child: Row(children: [
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Wrap(spacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  if (Breakpoint.of(context).isWide) Text('${c['name']}', style: const TextStyle(fontFamily: 'Exo2', fontSize: 18, fontWeight: FontWeight.w600)),
                  StatusChip(mongo ? 'MongoDB' : 'Redis', color: mongo ? nx.good : nx.bad),
                  if (c['env'] == 'prod') StatusChip('Production', color: nx.bad),
                  if (c['env'] == 'test') StatusChip('Test', color: nx.warn),
                ]),
                Text(status, style: TextStyle(fontSize: 12.5, color: m.lastError[id] != null && !connected ? nx.bad : nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
              ]),
            ),
            if (connected) IconButton(tooltip: 'Disconnect', icon: const Icon(Icons.link_off), onPressed: () => m.disconnect(id)),
            IconButton(tooltip: 'Edit the connection', icon: const Icon(Icons.edit_outlined), onPressed: () => connDialog(context, m, c)),
          ]),
        );
        if (!connected) {
          return ListView(children: [
            head,
            const Gap(30),
            EmptyState(
              icon: mongo ? Icons.data_object : Icons.storage,
              title: '${c['name']}',
              message: '${mongo ? 'MongoDB' : 'Redis'} · ${c['address']}${'${c['sshServerId'] ?? ''}'.isNotEmpty ? ' · through an SSH tunnel' : ''}\n\nBrowse keys and documents, run commands and queries, watch the server, import and export.',
              action: FilledButton.icon(onPressed: busy ? null : () => m.connect(context, id), icon: const Icon(Icons.link), label: Text(busy ? 'Connecting...' : 'Connect')),
            ),
          ]);
        }
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          head,
          Padding(padding: const EdgeInsets.fromLTRB(16, 4, 16, 4), child: _where(c)),
          TabBar(
            controller: _tabs,
            isScrollable: true,
            tabAlignment: TabAlignment.start,
            tabs: const [Tab(text: 'Browser'), Tab(text: 'Console'), Tab(text: 'Monitor'), Tab(text: 'Import / Export')],
          ),
          Expanded(
            child: IndexedStack(index: _tabs.index, children: [
              mongo ? MongoBrowser(model: m, id: id) : RedisBrowser(model: m, id: id),
              NsConsole(model: m, id: id, input: _consoleIn),
              NsMonitor(model: m, id: id, active: _tabs.index == 2),
              NsTransfer(model: m, id: id),
            ]),
          ),
        ]);
      },
    );
  }
}

// ---------------------------------------------------------------- console

class NsConsole extends StatefulWidget {
  const NsConsole({super.key, required this.model, required this.id, required this.input});
  final NosqlModel model;
  final String id;
  final TextEditingController input;
  @override
  State<NsConsole> createState() => _NsConsoleState();
}

class _NsConsoleState extends State<NsConsole> {
  Map<String, dynamic>? _last;
  String _view = 'text';
  bool _running = false;
  String _status = '';
  int _hi = -1;
  NosqlModel get m => widget.model;

  static final _redisWrites = RegExp(r'^\s*(set|del|unlink|flushdb|flushall|hset|hdel|lpush|rpush|lpop|rpop|sadd|srem|zadd|zrem|expire|persist|rename|incr|decr|append|mset|xadd|xdel|json\.set|json\.del)\b', caseSensitive: false, multiLine: true);
  static final _mongoWrites = RegExp(r'\.(insert|update|replace|delete|remove|drop|createIndex|dropIndex|rename|bulkWrite|findOneAnd)\w*\s*\(', caseSensitive: false);

  Future<void> _run() async {
    final c = m.conn(widget.id);
    final text = widget.input.text.trim();
    if (text.isEmpty || c == null) return;
    final kind = '${c['kind']}';
    final writes = kind == 'redis' ? _redisWrites.hasMatch(text) : _mongoWrites.hasMatch(text) || text.contains('dropDatabase');
    if (writes && c['env'] == 'prod' && !await m.mayWrite(context, widget.id, 'This changes data.')) return;
    m.remember(kind, text);
    _hi = -1;
    setState(() {
      _running = true;
      _status = 'Running...';
    });
    try {
      final r = asMap(await m.api.post('${m.base(widget.id)}/console', {'input': text, 'db': '${m.sel(widget.id).db}'}));
      _last = r;
      _status = '${r['ms']} ms';
      if (r['newDb'] != null) m.pick(widget.id, db: '${r['newDb']}', clearColl: true);
    } catch (e) {
      _last = {'error': '$e'};
      _status = '';
    }
    if (mounted) setState(() => _running = false);
  }

  void _history(int dir) {
    final h = m.history['${m.conn(widget.id)?['kind']}'] ?? [];
    if (h.isEmpty) return;
    _hi = (_hi < 0 ? h.length : _hi) + dir;
    _hi = _hi.clamp(0, h.length);
    widget.input.text = _hi < h.length ? h[_hi] : '';
  }

  String _outText() {
    final l = _last;
    if (l == null) return '';
    if (l['error'] != null) return '(error) ${l['error']}';
    if (l['kind'] == 'redis') return asList(l['results']).map(asMap).map((r) => '> ${r['cmd']}\n${r['text']}').join('\n\n');
    return asList(l['docs']).map(asMap).map((d) => '${d['shell']}').join('\n');
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = m.conn(widget.id);
    final redis = c?['kind'] == 'redis';
    final l = _last;
    final where = redis ? 'console of ${c?['name']}${l?['db'] != null ? ' · db${l!['db']}' : ''}' : 'database: ${'${m.sel(widget.id).db}'.isEmpty ? '(default)' : m.sel(widget.id).db}';
    Widget out;
    if (l == null) {
      out = const Note('Results show up here.');
    } else if (l['error'] != null) {
      out = Text('(error) ${l['error']}', style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, color: nx.bad));
    } else if (l['kind'] == 'redis') {
      out = Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        for (final r in asList(l['results']).map(asMap)) ...[
          Text('> ${r['cmd']}', style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12, color: nx.muted)),
          SelectableText('${r['text']}', style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5, color: r['error'] == true ? nx.bad : nx.text)),
          const Gap(8),
        ],
      ]);
    } else {
      final docs = asList(l['docs']).map(asMap).toList();
      final cols = asList(l['columns']).map((x) => '$x').toList();
      out = Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        if (docs.isEmpty && '${l['note'] ?? ''}'.isEmpty) const Note('// no documents'),
        if (docs.isNotEmpty)
          _view == 'table'
              ? TextTable(columns: cols, rows: [for (final d in docs) [for (final c in cols) '${asMap(d['cells'])[c] ?? ''}']])
              : MonoBlock(docs.map((d) => '${d['shell']}').join('\n')),
        if ('${l['note'] ?? ''}'.isNotEmpty) Note('${l['note']}'),
        if (l['more'] == true) Note('Only the first ${docs.length} documents are shown: add .limit() or a filter.', warn: true),
      ]);
    }
    return ListView(padding: const EdgeInsets.fromLTRB(16, 8, 16, 24), children: [
      Text(where, style: TextStyle(fontSize: 12.5, color: nx.muted)),
      const Gap(6),
      TextField(
        controller: widget.input,
        minLines: 3,
        maxLines: 10,
        autocorrect: false,
        enableSuggestions: false,
        style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13),
        decoration: InputDecoration(hintText: redis ? 'GET user:1     (one command per line)' : 'db.users.find({ age: { \$gt: 30 } }).sort({ age: -1 }).limit(20)'),
      ),
      Buttons([
        FilledButton.icon(onPressed: _running ? null : _run, icon: const Icon(Icons.play_arrow, size: 18), label: const Text('Run')),
        IconButton(tooltip: 'Older command', onPressed: () => _history(-1), icon: const Icon(Icons.arrow_upward)),
        IconButton(tooltip: 'Newer command', onPressed: () => _history(1), icon: const Icon(Icons.arrow_downward)),
        if (!redis) Segments<String>(value: _view, items: const [('text', 'Text'), ('table', 'Table')], onChanged: (v) => setState(() => _view = v)),
        TextButton.icon(onPressed: () => copyText(context, _outText()), icon: const Icon(Icons.copy, size: 16), label: const Text('Copy')),
        TextButton.icon(onPressed: () => setState(() => _last = null), icon: const Icon(Icons.clear_all, size: 16), label: const Text('Clear')),
        if (_status.isNotEmpty) Text(_status, style: TextStyle(color: nx.muted, fontSize: 12.5)),
      ]),
      const Gap(6),
      out,
    ]);
  }
}

// ---------------------------------------------------------------- monitor

class NsMonitor extends StatefulWidget {
  const NsMonitor({super.key, required this.model, required this.id, required this.active});
  final NosqlModel model;
  final String id;
  final bool active;
  @override
  State<NsMonitor> createState() => _NsMonitorState();
}

class _NsMonitorState extends State<NsMonitor> {
  Map<String, dynamic>? _m;
  String? _error;
  Map<String, dynamic>? _prev;
  Map<String, double>? _rates;
  final Map<String, List<double>> _series = {};
  Timer? _timer;
  NosqlModel get m => widget.model;

  @override
  void initState() {
    super.initState();
    _sync();
  }

  @override
  void didUpdateWidget(NsMonitor old) {
    super.didUpdateWidget(old);
    if (old.active != widget.active) _sync();
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  void _sync() {
    _timer?.cancel();
    _timer = null;
    if (!widget.active) return;
    _prev = null;
    _series.clear();
    _tick();
    _timer = Timer.periodic(const Duration(seconds: 2), (_) {
      if (mounted && widget.active && TickerMode.valuesOf(context).enabled) _tick();
    });
  }

  void _push(String k, num v) {
    final s = _series.putIfAbsent(k, () => []);
    s.add(v.toDouble());
    if (s.length > 60) s.removeAt(0);
  }

  Future<void> _tick() async {
    try {
      final r = asMap(await m.api.get('${m.base(widget.id)}/monitor'));
      if (r['kind'] == 'redis') {
        final s = asMap(r['stats']);
        _push('ops', (s['ops'] as num?) ?? 0);
        _push('mem', (s['usedMemory'] as num?) ?? 0);
        _push('clients', (s['clients'] as num?) ?? 0);
      } else {
        final s = asMap(r['status']);
        final now = <String, num>{'t': DateTime.now().millisecondsSinceEpoch, ...asMap(s['opcounters']).map((k, v) => MapEntry(k, (v as num?) ?? 0)), 'in': (s['bytesIn'] as num?) ?? 0, 'out': (s['bytesOut'] as num?) ?? 0};
        final p = _prev;
        if (p != null) {
          final dt = ((now['t']! - (p['t'] as num)) / 1000).clamp(0.001, 1e9);
          _rates = {for (final k in ['insert', 'query', 'update', 'delete', 'getmore', 'command', 'in', 'out']) k: (((now[k] ?? 0) - ((p[k] as num?) ?? 0)) / dt).clamp(0, double.infinity).toDouble()};
          _push('ops', ['insert', 'query', 'update', 'delete', 'getmore', 'command'].fold<double>(0, (a, k) => a + _rates![k]!));
        }
        _prev = now;
        _push('conns', (s['connections'] as num?) ?? 0);
        _push('mem', (s['resident'] as num?) ?? 0);
      }
      if (mounted) {
        setState(() {
          _m = r;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _kill(String label, Map<String, dynamic> body) async {
    final redis = _m?['kind'] == 'redis';
    if (!await confirm(context, redis ? 'Kill client' : 'Kill operation', message: redis ? 'Close the connection of client $label? Its program sees the connection drop.' : 'Stop operation $label?', ok: 'Kill', danger: true)) return;
    if (!mounted || !await m.mayWrite(context, widget.id, 'Kill it?')) return;
    if (!mounted) return;
    await run(context, () => m.api.post('${m.base(widget.id)}/monitor/kill', body), done: 'Done');
  }

  String _uptime(num s) => s >= 86400 ? '${s ~/ 86400} d ${(s % 86400) ~/ 3600} h' : s >= 3600 ? '${s ~/ 3600} h ${(s % 3600) ~/ 60} min' : '${s ~/ 60} min';
  String _kbps(num k) => k >= 1024 ? '${(k / 1024).toStringAsFixed(1)} MB/s' : '${k.toStringAsFixed(1)} KB/s';

  Widget _tile(String label, String value, {String? sub, String? spark}) => Tile(label, value, sub: sub, child: spark == null ? null : Spark(_series[spark] ?? const []));

  @override
  Widget build(BuildContext context) {
    final r = _m;
    final redis = m.conn(widget.id)?['kind'] == 'redis';
    final children = <Widget>[
      Row(children: [
        const Expanded(child: Note('A reading every 2 s while this tab shows.')),
        if (redis)
          TextButton(
            onPressed: () async {
              if (!await confirm(context, 'Reset slow log', message: "Empty the server's slow log (SLOWLOG RESET)? Everyone using this server loses it.", ok: 'Reset', danger: true)) return;
              if (!context.mounted || !await m.mayWrite(context, widget.id, 'Reset the slow log?')) return;
              if (!context.mounted) return;
              await run(context, () => m.api.post('${m.base(widget.id)}/monitor/slowreset'), done: 'Slow log emptied');
            },
            child: const Text('Reset slow log'),
          ),
      ]),
      if (_error != null) Note(_error!, error: true),
      if (r == null && _error == null) const Padding(padding: EdgeInsets.all(30), child: LoadingView()),
    ];
    if (r != null && r['kind'] == 'redis') {
      final s = asMap(r['stats']);
      final keyspace = asList(s['keyspace']).map(asList).toList();
      final keys = keyspace.fold<num>(0, (a, k) => a + ((k.length > 1 ? k[1] as num? : 0) ?? 0));
      children.addAll([
        Wrap(spacing: 8, runSpacing: 8, children: [
          _tile('Server', 'Redis ${s['version']}', sub: '${s['role'] ?? '?'} · ${s['mode'] ?? 'standalone'}'),
          _tile('Uptime', _uptime((s['uptime'] as num?) ?? 0)),
          _tile('Ops/s', ((s['ops'] as num?) ?? 0).toStringAsFixed(0), sub: '${fmtCount(s['commands'] as num?)} commands since start', spark: 'ops'),
          _tile('Memory', humanBytes(((s['usedMemory'] as num?) ?? 0).clamp(0, double.infinity)), sub: '${((s['maxMemory'] as num?) ?? 0) > 0 ? 'of ${humanBytes(s['maxMemory'] as num)} · ' : ''}peak ${humanBytes(((s['peakMemory'] as num?) ?? 0).clamp(0, double.infinity))} · frag ${((s['frag'] as num?) ?? 0).toStringAsFixed(2)}', spark: 'mem'),
          _tile('Clients', '${s['clients']}', sub: '${s['blocked']} blocked', spark: 'clients'),
          _tile('Hit rate', s['hitRate'] != null ? '${((s['hitRate'] as num) * 100).toStringAsFixed(1)} %' : '—', sub: '${fmtCount(s['hits'] as num?)} hits · ${fmtCount(s['misses'] as num?)} misses'),
          _tile('Network', '▼ ${_kbps((s['netIn'] as num?) ?? 0)}', sub: '▲ ${_kbps((s['netOut'] as num?) ?? 0)}'),
          _tile('Keys', fmtCount(keys), sub: '${s['expired']} expired · ${s['evicted']} evicted'),
        ]),
        const Heading('Keyspace'),
        keyspace.isEmpty ? const Note('No keys in any database.') : TextTable(columns: const ['database', 'keys', 'with TTL'], rows: [for (final k in keyspace) ['db${k[0]}', '${k.length > 1 ? k[1] : ''}', '${k.length > 2 ? k[2] : ''}']]),
        const Heading('Slow log'),
        asList(r['slow']).isEmpty
            ? const Note('Nothing slow logged.')
            : TextTable(columns: const ['id', 'when', 'took', 'command', 'client'], rows: [
                for (final e in asList(r['slow']).map(asMap))
                  [
                    '${e['id']}',
                    DateTime.fromMillisecondsSinceEpoch((((e['at'] as num?) ?? 0) * 1000).toInt()).toString().substring(0, 19),
                    ((e['micros'] as num?) ?? 0) >= 1000 ? '${(((e['micros'] as num?) ?? 0) / 1000).toStringAsFixed(1)} ms' : '${e['micros']} µs',
                    '${e['command']}',
                    '${e['client']}${'${e['name'] ?? ''}'.isNotEmpty ? ' (${e['name']})' : ''}',
                  ],
              ]),
        const Heading('Clients'),
        asList(r['clients']).isEmpty
            ? Note(r['clientsAllowed'] == true ? 'No clients.' : 'CLIENT LIST is not allowed for this user.')
            : TextTable(
                columns: const ['id', 'address', 'name', 'age', 'idle', 'db', 'last command'],
                rows: [for (final x in asList(r['clients']).map(asMap)) ['${x['id']}', '${x['addr']}', '${x['name'] ?? ''}', '${x['age']} s', '${x['idle']} s', '${x['db']}', '${x['cmd']}']],
                trailing: (i) {
                  final x = asMap(asList(r['clients'])[i]);
                  return TextButton(onPressed: () => _kill('${x['id']}', {'client': '${x['id']}'}), child: const Text('Kill'));
                },
              ),
      ]);
    } else if (r != null) {
      final s = asMap(r['status']);
      final rates = _rates;
      final total = rates == null ? null : ['insert', 'query', 'update', 'delete', 'getmore', 'command'].fold<double>(0, (a, k) => a + rates[k]!);
      final ops = asList(r['ops']).map(asMap).toList();
      children.addAll([
        Wrap(spacing: 8, runSpacing: 8, children: [
          _tile('Server', 'MongoDB ${s['version'] ?? ''}', sub: '${s['host'] ?? ''}'),
          _tile('Uptime', _uptime((s['uptime'] as num?) ?? 0), sub: '${s['process'] ?? ''}'),
          _tile('Ops/s', total == null ? '…' : total.toStringAsFixed(0), sub: total == null ? 'needs two readings' : ['insert', 'query', 'update', 'delete', 'getmore', 'command'].map((k) => '$k ${rates![k]!.toStringAsFixed(0)}').join(' · '), spark: 'ops'),
          _tile('Connections', '${s['connections']}', sub: '${s['available']} available', spark: 'conns'),
          _tile('Memory', '${s['resident']} MB', sub: 'virtual ${s['virtual']} MB', spark: 'mem'),
          _tile('Network', rates == null ? '…' : '▼ ${_kbps(rates['in']! / 1024)}', sub: rates == null ? '' : '▲ ${_kbps(rates['out']! / 1024)}'),
        ]),
        const Heading('Running operations'),
        ops.isEmpty
            ? Note(r['opsError'] != null ? 'currentOp is not available: ${r['opsError']}' : 'Nothing runs right now.')
            : TextTable(
                columns: const ['opid', 'op', 'namespace', 'seconds', 'client', 'command'],
                rows: [for (final o in ops) ['${o['opidText'] ?? ''}', '${o['op'] ?? ''}', '${o['ns'] ?? ''}', '${o['secs'] ?? ''}', '${o['client'] ?? ''}', '${o['command'] ?? ''}']],
                trailing: (i) => ops[i]['opid'] == null ? const SizedBox.shrink() : TextButton(onPressed: () => _kill('${ops[i]['opidText']}', {'opid': '${ops[i]['opid']}'}), child: const Text('Kill')),
              ),
      ]);
    }
    return ListView(padding: const EdgeInsets.fromLTRB(16, 8, 16, 24), children: children);
  }
}

/// A small line of the last readings.
class Spark extends StatelessWidget {
  const Spark(this.values, {super.key});
  final List<double> values;
  @override
  Widget build(BuildContext context) => values.length < 2 ? const SizedBox(height: 26) : SizedBox(height: 26, width: 120, child: CustomPaint(painter: _SparkPainter(values, Nx.of(context).accent)));
}

class _SparkPainter extends CustomPainter {
  _SparkPainter(this.values, this.color);
  final List<double> values;
  final Color color;
  @override
  void paint(Canvas canvas, Size size) {
    final max = values.fold<double>(1e-9, (a, b) => a > b ? a : b);
    final p = Path();
    for (var i = 0; i < values.length; i++) {
      final x = size.width * i / 59;
      final y = size.height - 2 - (values[i] / max) * (size.height - 4);
      i == 0 ? p.moveTo(x, y) : p.lineTo(x, y);
    }
    canvas.drawPath(p, Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.5);
  }

  @override
  bool shouldRepaint(_SparkPainter old) => true;
}

// ---------------------------------------------------------------- import / export

class NsTransfer extends StatefulWidget {
  const NsTransfer({super.key, required this.model, required this.id});
  final NosqlModel model;
  final String id;
  @override
  State<NsTransfer> createState() => _NsTransferState();
}

class _NsTransferState extends State<NsTransfer> {
  final _pattern = TextEditingController(text: '*');
  final _filter = TextEditingController();
  final _into = TextEditingController();
  String _format = 'relaxed|0';
  bool _replace = false, _upsert = false, _drop = false;
  PickedFile? _file;
  DevJob? _job;
  String _progress = '';
  bool _bad = false;
  NosqlModel get m => widget.model;

  @override
  void dispose() {
    _job?.detach();
    super.dispose();
  }

  void _export() {
    final s = m.sel(widget.id);
    final redis = m.conn(widget.id)?['kind'] == 'redis';
    if (redis) {
      downloadAndSave(context, '${m.base(widget.id)}/export', query: {'db': s.db, 'pattern': _pattern.text}, fallback: 'keys.json');
      return;
    }
    if (s.coll == null) {
      toast(context, 'Pick a collection first.', error: true);
      return;
    }
    final parts = _format.split('|');
    downloadAndSave(context, '${m.base(widget.id)}/export', query: {'db': s.db, 'coll': s.coll, 'filter': _filter.text, 'mode': parts[0], 'lines': parts[1]}, fallback: '${s.coll}.json');
  }

  Future<void> _import() async {
    final f = _file;
    if (f == null || _job != null) return;
    final s = m.sel(widget.id);
    final c = m.conn(widget.id);
    final redis = c?['kind'] == 'redis';
    final into = redis ? 'db${s.db}' : '${s.db}.${_into.text.isEmpty ? s.coll ?? '' : _into.text}';
    if (!await confirm(context, 'Import', message: 'Import ${f.name} (${humanBytes(f.bytes.length)}) into $into of ${c?['name']}?', ok: 'Import')) return;
    if (!mounted || !await m.mayWrite(context, widget.id, 'Import data?')) return;
    final body = redis ? {'db': s.db, 'text': f.text, 'replace': _replace} : {'db': s.db, 'coll': _into.text.isEmpty ? s.coll ?? '' : _into.text, 'text': f.text, 'upsert': _upsert, 'drop': _drop};
    setState(() {
      _progress = 'Sending...';
      _bad = false;
    });
    try {
      final r = asMap(await m.api.post('${m.base(widget.id)}/import', body));
      final job = _job = DevJob(m.api, '${r['job']}', onProgress: (x) {
        if (mounted) setState(() => _progress = '${asMap(x)['done']} of ${asMap(x)['total']}...');
      });
      setState(() {});
      final end = await job.done;
      final res = asMap(end.result);
      _bad = end.error != null;
      _progress = end.error ?? (redis ? 'Imported ${res['written']} of ${res['total']} (${res['skipped']} skipped)${end.stopped ? ', stopped' : ''}' : 'Imported ${res['written']} of ${res['total']}${end.stopped ? ', stopped' : ''}');
      if (!redis) m.loadColls(widget.id, '${s.db}');
    } catch (e) {
      _bad = true;
      _progress = '$e';
    }
    _job = null;
    if (mounted) setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    final redis = m.conn(widget.id)?['kind'] == 'redis';
    final s = m.sel(widget.id);
    return ListView(padding: const EdgeInsets.fromLTRB(16, 8, 16, 24), children: [
      Section(title: 'Export', children: [
        if (redis) ...[
          Note('The keys of the database picked above (db${s.db}) that match a pattern, as JSON (their type, value and TTL).'),
          Field('Pattern', _pattern, mono: true),
        ] else ...[
          Note('The documents of a collection (picked above: ${s.coll == null ? 'none' : '${s.db}.${s.coll}'}) that match a filter.'),
          Field('Filter', _filter, hint: '{ }', mono: true),
          Pick<String>(
            label: 'Format',
            value: _format,
            items: const [('relaxed|0', 'JSON array, relaxed extended JSON'), ('canonical|0', 'JSON array, canonical extended JSON'), ('relaxed|1', 'One document per line, relaxed'), ('canonical|1', 'One document per line, canonical')],
            onChanged: (v) => setState(() => _format = v),
          ),
        ],
        Buttons([FilledButton.icon(onPressed: _export, icon: const Icon(Icons.download, size: 18), label: const Text('Export (download)'))]),
      ]),
      Section(title: 'Import', children: [
        if (redis) ...[
          const Note('A JSON file exported here (or by the desktop app): into the database picked above.'),
          Check('Replace keys that exist (else they are skipped)', _replace, (v) => setState(() => _replace = v)),
        ] else ...[
          const Note('A JSON array or one document per line (extended JSON), into the collection picked above (or type another name).'),
          Field('Collection', _into, hint: s.coll ?? 'collection', mono: true),
          Pick<bool>(label: 'Documents whose _id exists', value: _upsert, items: const [(false, 'Fail (insert only)'), (true, 'Replace them (upsert by _id)')], onChanged: (v) => setState(() => _upsert = v)),
          Check('Drop the collection first', _drop, (v) => setState(() => _drop = v)),
        ],
        Buttons([
          OutlinedButton.icon(
            onPressed: () async {
              final f = await pickFile(context, maxBytes: 190 << 20);
              if (f != null) setState(() => _file = f);
            },
            icon: const Icon(Icons.attach_file, size: 18),
            label: const Text('Choose a file...'),
          ),
          if (_file != null) Text('${_file!.name} (${humanBytes(_file!.bytes.length)})'),
        ]),
        Buttons([
          FilledButton(onPressed: _file == null || _job != null ? null : _import, child: const Text('Import')),
          if (_job != null) OutlinedButton(onPressed: () => _job?.stop(), child: const Text('Stop')),
        ]),
        if (_progress.isNotEmpty) Note(_progress, error: _bad, good: !_bad && _job == null),
      ]),
    ]);
  }
}
