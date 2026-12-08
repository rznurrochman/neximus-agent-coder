// The side of the API menu (web/js/apiclient.js renderSide): the workspace, the collections tree (with its actions:
// new request / folder, rename, duplicate, settings, run, move, mock, export, copy as curl, delete with Undo),
// import (a file or pasted text: curl, Postman, Insomnia, OpenAPI, HAR), the history, the environments with their
// variables and the cookie jar.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../sql/dev_shared.dart';
import 'api_model.dart';
import 'api_request.dart';

class ApiSide extends StatefulWidget {
  const ApiSide({super.key, required this.model, this.onOpened});
  final ApiModel model;
  /// called when a request was opened (a phone goes back to the editor)
  final VoidCallback? onOpened;
  @override
  State<ApiSide> createState() => _ApiSideState();
}

class _ApiSideState extends State<ApiSide> {
  ApiModel get m => widget.model;

  Future<void> _workspaceMenu() async {
    Future<void> act(String action, String title, [String value = '']) async {
      String? name = '';
      if (action != 'delete') name = await prompt(context, title, initial: value);
      if (name == null || !mounted) return;
      try {
        m.s = asMap(await m.api.post('/api/apiclient/workspace', {'action': action, 'name': name}));
        m.changed();
      } catch (e) {
        if (mounted) toast(context, '$e', error: true);
      }
    }

    await showActions(context, title: 'Workspace ${m.s?['workspace'] ?? ''}', actions: [
      PageAction(Icons.add, 'New workspace...', () => act('new', 'New workspace')),
      PageAction(Icons.drive_file_rename_outline, 'Rename workspace...', () => act('rename', 'Rename workspace', '${m.s?['workspace'] ?? ''}')),
      PageAction(Icons.delete_outline, 'Delete workspace...', () async {
        if (await confirm(context, 'Delete workspace', message: 'Delete the workspace "${m.s?['workspace']}" and its ${plural(m.collections.length, 'collection')}?', ok: 'Delete', danger: true)) act('delete', '');
      }, primary: true),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: m,
      builder: (context, _) {
        final workspaces = asList(m.s?['workspaces']).map((x) => '$x').toList();
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 10, 4, 0),
            child: Row(children: [
              Expanded(
                child: Pick<String>(label: 'Workspace', dense: true, value: '${m.s?['workspace'] ?? ''}', items: [for (final w in workspaces) (w, w)], onChanged: (v) async {
                  try {
                    m.s = asMap(await m.api.post('/api/apiclient/workspace', {'action': 'set', 'name': v}));
                    m.changed();
                  } catch (e) {
                    if (context.mounted) toast(context, '$e', error: true);
                  }
                }),
              ),
              IconButton(tooltip: 'Workspaces', onPressed: _workspaceMenu, icon: const Icon(Icons.more_horiz)),
            ]),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
            child: Segments<String>(value: m.side, items: const [('cols', 'Collections'), ('hist', 'History'), ('envs', 'Environments')], onChanged: (v) {
              m.side = v;
              m.changed();
            }),
          ),
          Expanded(
            child: switch (m.side) {
              'hist' => _History(model: m, onOpened: widget.onOpened),
              'envs' => _Envs(model: m),
              _ => _Tree(model: m, onOpened: widget.onOpened),
            },
          ),
        ]);
      },
    );
  }
}

// ---------------------------------------------------------------- the collections

class _Tree extends StatelessWidget {
  const _Tree({required this.model, this.onOpened});
  final ApiModel model;
  final VoidCallback? onOpened;
  ApiModel get m => model;

  bool _matches(Map<String, dynamic> n) {
    if (m.treeFilter.isEmpty) return true;
    if ('${n['name']} ${n['method'] ?? ''}'.toLowerCase().contains(m.treeFilter)) return true;
    return asList(n['item']).map(asMap).any(_matches);
  }

  Future<void> _newCollection(BuildContext context) async {
    final name = await prompt(context, 'New collection', initial: 'New collection');
    if (name == null || name.isEmpty || !context.mounted) return;
    try {
      final r = asMap(await m.api.post('/api/apiclient/collections', {'name': name}));
      m.expanded.add('${r['id']}');
      await m.refresh();
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _import(BuildContext context) async {
    final f = await pickFile(context, maxBytes: 50 << 20);
    if (f != null && context.mounted) m.importText(context, f.text, f.name);
  }

  Future<void> _paste(BuildContext context) async {
    final c = TextEditingController();
    final text = await formSheet<String>(
      context,
      title: 'Import',
      ok: 'Import',
      fields: (ctx, set) => [
        const Note('A curl command, or a Postman collection / environment, an Insomnia export, an OpenAPI (JSON or YAML) or a HAR file.'),
        MonoField(controller: c, hint: "curl https://api.example.com/users -H 'Accept: application/json'", minLines: 8, maxLines: 20),
      ],
      submit: (ctx) async => c.text,
    );
    if (text != null && text.trim().isNotEmpty && context.mounted) m.importText(context, text, 'the text pasted');
  }

  Future<void> _open(BuildContext context, String col, String id) async {
    try {
      await m.openSaved(col, id);
      onOpened?.call();
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _menu(BuildContext context, String col, String? item, String kind) async {
    final node = m.findNode(col, item);
    if (node == null) return;
    final isReq = kind == 'req';
    final container = isReq ? null : item;
    await showActions(context, title: '${node['name']}', actions: [
      if (isReq) PageAction(Icons.open_in_new, 'Open', () => _open(context, col, item!)),
      if (isReq)
        PageAction(Icons.copy_all, 'Open as a new request', () async {
          final r = asMap(await m.api.get('/api/apiclient/request', query: {'col': col, 'id': item}));
          final req = asMap(r['req']);
          m.openTab({...req, 'id': newId(), 'name': '${req['name']} (copy)'}, null);
          onOpened?.call();
        }),
      if (!isReq)
        PageAction(Icons.add, 'New request', () async {
          final r = await m.nodeAct(context, col, container, 'newreq');
          if (r != null && context.mounted) {
            m.expanded.add(container ?? col);
            _open(context, col, '${r['id']}');
          }
        }),
      if (!isReq)
        PageAction(Icons.create_new_folder_outlined, 'New folder...', () async {
          final name = await prompt(context, 'New folder', initial: 'New folder');
          if (name != null && name.isNotEmpty && context.mounted) {
            m.expanded.add(container ?? col);
            m.nodeAct(context, col, container, 'newfolder', {'name': name});
          }
        }),
      PageAction(Icons.drive_file_rename_outline, 'Rename...', () async {
        final name = await prompt(context, 'Rename', initial: '${node['name']}');
        if (name == null || name.isEmpty || !context.mounted) return;
        await m.nodeAct(context, col, item, 'rename', {'name': name});
        for (final t in m.tabs.where((t) => t.id == item)) {
          t.req['name'] = name;
        }
        m.changed();
      }),
      PageAction(Icons.copy, 'Duplicate', () => m.nodeAct(context, col, item, 'dup')),
      if (!isReq) PageAction(Icons.tune, 'Settings (auth, scripts, variables)...', () => settingsDialog(context, m, col, item)),
      if (!isReq)
        PageAction(Icons.playlist_play, 'Run', () {
          m.runPick = (col: col, folder: item);
          m.page = 'runner';
          m.changed();
          onOpened?.call();
        }),
      if (item != null) PageAction(Icons.drive_file_move_outline, 'Move to...', () => _move(context, col, item, node)),
      if (item == null)
        PageAction(Icons.workspaces_outline, 'Move to workspace...', () async {
          final name = await prompt(context, 'Move to workspace', hint: 'The name of a workspace (a new one is made).');
          if (name != null && name.isNotEmpty && context.mounted) {
            final r = await m.nodeAct(context, col, null, 'move-ws', {'name': name});
            if (r != null && context.mounted) toast(context, 'Moved to $name.');
          }
        }),
      if (item == null)
        PageAction(Icons.dns_outlined, 'Mock its examples', () async {
          final r = await m.nodeAct(context, col, null, 'mock');
          if (r != null && context.mounted) {
            toast(context, '${plural((r['added'] as num?)?.toInt() ?? 0, 'route')} added to the mock server.');
            m.page = 'mock';
            m.changed();
            onOpened?.call();
          }
        }),
      if (item == null) PageAction(Icons.download, 'Export (Postman v2.1)', () => downloadAndSave(context, '/api/apiclient/collections/${Uri.encodeComponent(col)}/export', fallback: 'collection.json')),
      if (isReq)
        PageAction(Icons.terminal, 'Copy as curl', () async {
          try {
            final r = asMap(await m.api.get('/api/apiclient/request', query: {'col': col, 'id': item}));
            final c = asMap(await m.api.post('/api/apiclient/code', {'req': r['req'], 'col': col, 'lang': 'curl'}));
            copyQuiet('${c['code']}');
            if (context.mounted) toast(context, 'Copied as curl.');
          } catch (e) {
            if (context.mounted) toast(context, '$e', error: true);
          }
        }),
      PageAction(Icons.delete_outline, 'Delete', () async {
        final what = item != null ? '${node['name']}' : 'the collection ${node['name']}';
        if (!await confirm(context, 'Delete', message: 'Delete $what${node['folder'] == true || item == null ? ' and everything in it' : ''}?', ok: 'Delete', danger: true)) return;
        if (!context.mounted) return;
        final r = await m.nodeAct(context, col, item, 'delete');
        if (r == null) return;
        final gone = asList(r['gone']).map((x) => '$x').toSet();
        for (final t in m.tabs.where((t) => gone.contains(t.id))) {
          t.saved = null;
          t.col = null;
        }
        m.changed();
        if (!context.mounted) return;
        final messenger = ScaffoldMessenger.of(context);
        messenger.hideCurrentSnackBar();
        messenger.showSnackBar(SnackBar(
          content: Text('${node['name']} deleted'),
          duration: const Duration(seconds: 8),
          action: SnackBarAction(
            label: 'Undo',
            onPressed: () async {
              await m.api.post('/api/apiclient/collections/${Uri.encodeComponent(col)}/node', {'act': 'restore', 'before': r['before']});
              await m.refresh();
            },
          ),
        ));
      }, primary: true),
    ]);
  }

  Future<void> _move(BuildContext context, String col, String item, Map<String, dynamic> node) async {
    final options = <(String, String, String)>[];
    for (final c in m.collections) {
      for (final f in m.folderOptions('${c['id']}')) {
        if (f.$1 != item) options.add(('${c['id']}', f.$1, '${c['name']}${f.$1.isEmpty ? '' : ' / ${f.$2}'}'));
      }
    }
    var pick = 0;
    final r = await formSheet<(String, String, String)>(
      context,
      title: 'Move ${node['name']}',
      ok: 'Move',
      fields: (ctx, set) => [Pick<int>(label: 'To', value: pick, items: [for (var i = 0; i < options.length; i++) (i, options[i].$3)], onChanged: (v) => set(() => pick = v))],
      submit: (ctx) async => options.isEmpty ? null : options[pick],
    );
    if (r == null || !context.mounted) return;
    await m.nodeAct(context, col, item, 'move', {'toCol': r.$1, 'toFolder': r.$2});
    for (final t in m.tabs.where((t) => t.id == item)) {
      t.col = r.$1;
    }
    m.changed();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final openId = m.tab?.id;
    final rows = <Widget>[];
    void walk(List<dynamic> items, String col, int depth) {
      for (final n in items.map(asMap)) {
        if (!_matches(n)) continue;
        final pad = EdgeInsets.only(left: 8.0 + depth * 16, right: 0);
        if (n['folder'] == true) {
          final open = m.expanded.contains(n['id']) || m.treeFilter.isNotEmpty;
          rows.add(ListTile(
            dense: true,
            contentPadding: pad,
            leading: Icon(open ? Icons.folder_open : Icons.folder_outlined, size: 20),
            title: Text('${n['name']}', overflow: TextOverflow.ellipsis),
            trailing: IconButton(icon: const Icon(Icons.more_vert, size: 20), onPressed: () => _menu(context, col, '${n['id']}', 'folder')),
            onTap: () {
              open ? m.expanded.remove(n['id']) : m.expanded.add('${n['id']}');
              m.changed();
            },
            onLongPress: () => _menu(context, col, '${n['id']}', 'folder'),
          ));
          if (open) walk(asList(n['item']), col, depth + 1);
        } else {
          final method = '${n['method'] ?? 'GET'}';
          rows.add(ListTile(
            dense: true,
            contentPadding: pad,
            selected: n['id'] == openId,
            selectedTileColor: nx.accentSoft,
            leading: SizedBox(width: 40, child: Text(methodTag(method), style: TextStyle(fontSize: 11, fontWeight: FontWeight.w700, color: methodColor(context, method)))),
            title: Text('${n['name']}', overflow: TextOverflow.ellipsis),
            subtitle: ((n['examples'] as num?) ?? 0) > 0 ? Text(plural((n['examples'] as num).toInt(), 'example'), style: TextStyle(fontSize: 11, color: nx.muted)) : null,
            trailing: IconButton(icon: const Icon(Icons.more_vert, size: 20), onPressed: () => _menu(context, col, '${n['id']}', 'req')),
            onTap: () => _open(context, col, '${n['id']}'),
            onLongPress: () => _menu(context, col, '${n['id']}', 'req'),
          ));
        }
      }
    }

    for (final c in m.collections) {
      if (m.treeFilter.isNotEmpty && !_matches(c)) continue;
      final id = '${c['id']}';
      final open = m.expanded.contains(id) || m.treeFilter.isNotEmpty;
      rows.add(ListTile(
        dense: true,
        leading: Icon(open ? Icons.expand_more : Icons.chevron_right),
        title: Text('${c['name']}', style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
        trailing: IconButton(icon: const Icon(Icons.more_vert, size: 20), onPressed: () => _menu(context, id, null, 'col')),
        onTap: () {
          open ? m.expanded.remove(id) : m.expanded.add(id);
          m.changed();
        },
        onLongPress: () => _menu(context, id, null, 'col'),
      ));
      if (open) {
        walk(asList(c['item']), id, 1);
        if (asList(c['item']).isEmpty) rows.add(Padding(padding: const EdgeInsets.fromLTRB(40, 0, 12, 8), child: Text('Empty: ⋮ › New request', style: TextStyle(color: nx.muted, fontSize: 12.5))));
      }
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12),
        child: Buttons([
          FilledButton.tonalIcon(onPressed: () => _newCollection(context), icon: const Icon(Icons.add, size: 18), label: const Text('Collection')),
          OutlinedButton(onPressed: () => _import(context), child: const Text('Import')),
          OutlinedButton(onPressed: () => _paste(context), child: const Text('Paste')),
        ]),
      ),
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 0, 12, 4),
        child: SearchField(hint: 'Filter requests', onChanged: (v) {
          m.treeFilter = v.trim().toLowerCase();
          m.changed();
        }),
      ),
      Expanded(
        child: RefreshIndicator(
          onRefresh: m.refresh,
          child: rows.isEmpty
              ? ListView(children: [
                  const Gap(30),
                  EmptyState(icon: Icons.http, title: m.collections.isEmpty ? 'No collection yet' : 'No request matches', message: m.collections.isEmpty ? 'Make one, or import a Postman / Insomnia / OpenAPI file or a curl command.' : null),
                ])
              : ListView(padding: const EdgeInsets.only(bottom: 30), children: rows),
        ),
      ),
    ]);
  }
}

/// The settings of a collection or a folder: auth, scripts, variables (collection), description.
Future<void> settingsDialog(BuildContext context, ApiModel m, String col, String? item) async {
  Map<String, dynamic> s;
  try {
    s = asMap(await m.api.get('/api/apiclient/collections/${Uri.encodeComponent(col)}/settings', query: {'item': item ?? ''}));
  } catch (e) {
    if (context.mounted) toast(context, '$e', error: true);
    return;
  }
  if (!context.mounted) return;
  final isCol = s['isCollection'] == true;
  var auth = asMap(s['auth']);
  if (isCol && auth['kind'] == 'inherit') auth = {...auth, 'kind': 'noauth'};
  final pre = TextEditingController(text: '${s['pre'] ?? ''}');
  final test = TextEditingController(text: '${s['test'] ?? ''}');
  final vars = TextEditingController(text: '${s['vars'] ?? ''}');
  final desc = TextEditingController(text: '${s['desc'] ?? ''}');
  var tab = 'auth';
  await formSheet<bool>(
    context,
    title: '${isCol ? 'Collection' : 'Folder'}: ${s['name']}',
    ok: 'Save',
    fields: (ctx, set) => [
      const Note('Its auth is used by the requests inside set to "Inherit". Its scripts run around every request inside, before the requests\' own.'),
      Segments<String>(value: tab, items: [('auth', 'Auth'), ('pre', 'Pre-request'), ('test', 'Tests'), if (isCol) ('vars', 'Variables'), ('desc', 'Description')], onChanged: (v) => set(() => tab = v)),
      const Gap(10),
      if (tab == 'auth') AuthEditor(model: m, auth: auth, collectionLevel: isCol, onChanged: (a) => auth = a),
      if (tab == 'pre') MonoField(controller: pre, hint: 'set header X-Trace = {{\$guid}}', minLines: 8, maxLines: 20),
      if (tab == 'test') MonoField(controller: test, hint: 'assert status < 500', minLines: 8, maxLines: 20),
      if (tab == 'vars') ...[const Note('One per line: name = value'), MonoField(controller: vars, hint: 'baseUrl = https://api.example.com', minLines: 8, maxLines: 20)],
      if (tab == 'desc') MonoField(controller: desc, minLines: 8, maxLines: 20),
    ],
    submit: (ctx) async {
      await req(m.api, 'PUT', '/api/apiclient/collections/${Uri.encodeComponent(col)}/settings', query: {'item': item ?? ''}, body: {'auth': auth, 'pre': pre.text, 'test': test.text, 'vars': vars.text, 'desc': desc.text});
      if (ctx.mounted) toast(ctx, 'Saved.');
      return true;
    },
  );
}

// ---------------------------------------------------------------- history

class _History extends StatefulWidget {
  const _History({required this.model, this.onOpened});
  final ApiModel model;
  final VoidCallback? onOpened;
  @override
  State<_History> createState() => _HistoryState();
}

class _HistoryState extends State<_History> {
  final _q = Debounce();
  String _filter = '';
  List<Map<String, dynamic>>? _rows;
  String? _error;
  ApiModel get m => widget.model;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _q.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final r = asMap(await m.api.get('/api/apiclient/history', query: {'q': _filter}));
      if (mounted) {
        setState(() {
          _rows = asList(r['history']).map(asMap).toList();
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  String _when(num ms) {
    final d = DateTime.fromMillisecondsSinceEpoch(ms.toInt());
    String p(int n) => n.toString().padLeft(2, '0');
    return '${p(d.month)}-${p(d.day)} ${p(d.hour)}:${p(d.minute)}';
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final rows = _rows;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 4, 4, 4),
        child: Row(children: [
          Expanded(child: SearchField(hint: 'Filter the history', onChanged: (v) => _q(() {
                _filter = v;
                _load();
              }))),
          TextButton(
            onPressed: () async {
              if (!await confirm(context, 'Clear the history', message: 'Every request of the history is forgotten.', ok: 'Clear', danger: true)) return;
              if (!context.mounted) return;
              await run(context, () => m.api.delete('/api/apiclient/history'));
              _load();
            },
            child: Text('Clear', style: TextStyle(color: nx.bad)),
          ),
        ]),
      ),
      if (_error != null) Padding(padding: const EdgeInsets.symmetric(horizontal: 12), child: Note(_error!, error: true)),
      Expanded(
        child: rows == null
            ? const LoadingView()
            : RefreshIndicator(
                onRefresh: _load,
                child: rows.isEmpty
                    ? ListView(children: const [Gap(30), EmptyState(icon: Icons.history, title: 'Nothing sent yet')])
                    : ListView.builder(
                        itemCount: rows.length,
                        itemBuilder: (context, i) {
                          final h = rows[i];
                          final st = h['status'];
                          final bad = (st is num && st >= 400) || h['error'] != null;
                          final method = '${h['method'] ?? 'GET'}';
                          return ListTile(
                            dense: true,
                            leading: SizedBox(width: 40, child: Text(methodTag(method), style: TextStyle(fontSize: 11, fontWeight: FontWeight.w700, color: methodColor(context, method)))),
                            title: Text('${h['url']}', maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12)),
                            subtitle: Text('${st ?? (h['error'] != null ? 'error' : '–')} · ${_when((h['time'] as num?) ?? 0)}${h['ms'] != null ? ' · ${(h['ms'] as num).round()} ms' : ''}', style: TextStyle(fontSize: 11.5, color: bad ? nx.bad : nx.muted)),
                            trailing: IconButton(
                              tooltip: 'Forget',
                              icon: const Icon(Icons.close, size: 18),
                              onPressed: () async {
                                await run(context, () => m.api.delete('/api/apiclient/history/${Uri.encodeComponent('${h['id']}')}'));
                                _load();
                              },
                            ),
                            onTap: () {
                              m.openTab({...asMap(h['req']), 'id': newId()}, null);
                              widget.onOpened?.call();
                            },
                          );
                        },
                      ),
              ),
      ),
    ]);
  }
}

// ---------------------------------------------------------------- environments and cookies

class _Var {
  _Var(Map<String, dynamic> v)
      : key = TextEditingController(text: '${v['key'] ?? ''}'),
        initial = TextEditingController(text: '${v['initial'] ?? ''}'),
        current = TextEditingController(text: '${v['current'] ?? ''}'),
        enabled = v['enabled'] != false,
        secret = v['secret'] == true;
  final TextEditingController key, initial, current;
  bool enabled, secret;
  Map<String, dynamic> toMap() => {'key': key.text, 'initial': initial.text, 'current': current.text, 'enabled': enabled, 'secret': secret};
}

class _Envs extends StatefulWidget {
  const _Envs({required this.model});
  final ApiModel model;
  @override
  State<_Envs> createState() => _EnvsState();
}

class _EnvsState extends State<_Envs> {
  Map<String, dynamic>? _doc;
  List<_Var> _vars = [];
  List<Map<String, dynamic>> _cookies = [];
  String _cookiesOf = '';
  String? _error;
  ApiModel get m => widget.model;
  String get envEdit => m.envEdit;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    if (envEdit != 'globals' && !m.environments.any((e) => e['id'] == envEdit)) m.envEdit = 'globals';
    try {
      final d = asMap(await m.api.get('/api/apiclient/env/${Uri.encodeComponent(envEdit)}'));
      final c = asMap(await m.api.get('/api/apiclient/cookies'));
      if (!mounted) return;
      setState(() {
        _doc = d;
        _vars = asList(d['values']).map(asMap).map(_Var.new).toList();
        _cookies = asList(c['cookies']).map(asMap).toList();
        _cookiesOf = '${c['of'] ?? 'Globals'}';
        _error = null;
      });
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _save() async {
    await run(context, () => m.api.put('/api/apiclient/env/${Uri.encodeComponent(envEdit)}', {'name': _doc?['name'], 'values': [for (final v in _vars) v.toMap()]}), done: 'Saved.');
    _load();
  }

  Future<void> _menu() async {
    final globals = envEdit == 'globals';
    final enc = Uri.encodeComponent(envEdit);
    await showActions(context, title: '${_doc?['name'] ?? 'Globals'}', actions: [
      if (!globals)
        PageAction(Icons.drive_file_rename_outline, 'Rename...', () async {
          final name = await prompt(context, 'Rename environment', initial: '${_doc?['name'] ?? ''}');
          if (name == null || name.isEmpty || !mounted) return;
          await run(context, () => m.api.put('/api/apiclient/env/$enc', {'name': name, 'values': [for (final v in _vars) v.toMap()]}));
          await m.refresh();
          _load();
        }),
      if (!globals)
        PageAction(Icons.copy, 'Duplicate', () async {
          final r = await run(context, () => m.api.post('/api/apiclient/env/$enc/action', {'act': 'dup'}));
          if (r != null) m.envEdit = '${asMap(r)['id']}';
          await m.refresh();
          _load();
        }),
      PageAction(Icons.restart_alt, 'Reset current values', () async {
        await run(context, () => m.api.post('/api/apiclient/env/$enc/action', {'act': 'reset'}));
        _load();
      }),
      PageAction(Icons.download, 'Export (Postman)', () => downloadAndSave(context, '/api/apiclient/env/$enc/export', fallback: 'environment.json')),
      if (!globals)
        PageAction(Icons.delete_outline, 'Delete', () async {
          if (!await confirm(context, 'Delete environment', message: 'Delete "${_doc?['name']}" and its variables and cookies?', ok: 'Delete', danger: true)) return;
          if (!mounted) return;
          await run(context, () => m.api.delete('/api/apiclient/env/$enc'));
          m.envEdit = 'globals';
          await m.refresh();
          _load();
        }, primary: true),
    ]);
  }

  Future<void> _addCookie() async {
    final cs = {for (final k in ['name', 'value', 'domain', 'path']) k: TextEditingController(text: k == 'path' ? '/' : '')};
    final r = await formSheet<Map<String, dynamic>>(
      context,
      title: 'Add a cookie',
      ok: 'Add',
      fields: (ctx, set) => [Field('Name', cs['name']!), Field('Value', cs['value']!), Field('Domain', cs['domain']!, hint: 'api.example.com'), Field('Path', cs['path']!)],
      submit: (ctx) async => asMap(await m.api.post('/api/apiclient/cookies', {for (final e in cs.entries) e.key: e.value.text})),
    );
    if (r != null) setState(() => _cookies = asList(r['cookies']).map(asMap).toList());
  }

  void _dynamic() {
    final list = asList(m.s?['dynamic']).map(asList).toList();
    pushPage(context, 'Dynamic variables', (ctx) => ListView(children: [
          for (final d in list) ListTile(title: Text('{{${d[0]}}}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13)), subtitle: Text('${d.length > 1 ? d[1] : ''}')),
        ]));
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final wide = Breakpoint.of(context).isWide;
    return ListView(padding: const EdgeInsets.fromLTRB(12, 4, 12, 30), children: [
      Row(children: [
        Expanded(
          child: Pick<String>(label: 'Edit', dense: true, value: envEdit, items: [('globals', 'Globals'), for (final e in m.environments) ('${e['id']}', '${e['name']}')], onChanged: (v) {
            m.envEdit = v;
            _load();
          }),
        ),
        IconButton(
          tooltip: 'New environment',
          icon: const Icon(Icons.add),
          onPressed: () async {
            final name = await prompt(context, 'New environment', initial: 'New environment');
            if (name == null || name.isEmpty || !context.mounted) return;
            final r = await run(context, () => m.api.post('/api/apiclient/env', {'name': name}));
            if (r != null) m.envEdit = '${asMap(r)['id']}';
            await m.refresh();
            _load();
          },
        ),
        IconButton(tooltip: 'More', icon: const Icon(Icons.more_horiz), onPressed: _menu),
      ]),
      const Note('Initial values are shared when exported; current values are what requests use. Secret values are kept encrypted.'),
      if (_error != null) Note(_error!, error: true),
      if (_doc == null && _error == null) const Padding(padding: EdgeInsets.all(20), child: LoadingView()),
      if (_doc != null && _vars.isEmpty) const Note('No variable yet.'),
      for (final v in _vars)
        Card(
          margin: const EdgeInsets.symmetric(vertical: 4),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(4, 6, 4, 6),
            child: Column(children: [
              Row(children: [
                Checkbox(value: v.enabled, onChanged: (x) => setState(() => v.enabled = x ?? true)),
                Expanded(child: TextField(controller: v.key, autocorrect: false, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13), decoration: const InputDecoration(hintText: 'name', isDense: true))),
                IconButton(tooltip: v.secret ? 'Secret (kept encrypted)' : 'Not secret', icon: Icon(v.secret ? Icons.lock : Icons.lock_open, size: 18, color: v.secret ? nx.warn : nx.muted), onPressed: () => setState(() => v.secret = !v.secret)),
                IconButton(tooltip: 'Delete', icon: Icon(Icons.close, size: 18, color: nx.muted), onPressed: () => setState(() => _vars.remove(v))),
              ]),
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 0, 8, 0),
                child: Flex(direction: wide ? Axis.horizontal : Axis.vertical, children: [
                  Flexible(fit: wide ? FlexFit.tight : FlexFit.loose, child: TextField(controller: v.initial, obscureText: v.secret, autocorrect: false, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5), decoration: const InputDecoration(labelText: 'Initial', isDense: true))),
                  const SizedBox(width: 8, height: 6),
                  Flexible(fit: wide ? FlexFit.tight : FlexFit.loose, child: TextField(controller: v.current, obscureText: v.secret, autocorrect: false, style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5), decoration: const InputDecoration(labelText: 'Current', isDense: true))),
                ]),
              ),
            ]),
          ),
        ),
      Buttons([
        OutlinedButton.icon(onPressed: () => setState(() => _vars.add(_Var(const {}))), icon: const Icon(Icons.add, size: 18), label: const Text('Variable')),
        FilledButton(onPressed: _doc == null ? null : _save, child: const Text('Save')),
        TextButton(onPressed: _dynamic, child: const Text('Dynamic variables')),
      ]),
      Heading('Cookies of $_cookiesOf', trailing: Row(mainAxisSize: MainAxisSize.min, children: [
        IconButton(tooltip: 'Add a cookie', icon: const Icon(Icons.add), onPressed: _addCookie),
        TextButton(
          onPressed: () async {
            final r = await run(context, () => m.api.delete('/api/apiclient/cookies'));
            if (r != null) setState(() => _cookies = asList(asMap(r)['cookies']).map(asMap).toList());
          },
          child: Text('Clear', style: TextStyle(color: nx.bad)),
        ),
      ])),
      const Note('Kept per environment (the globals when none is picked) and sent with the requests that match.'),
      if (_cookies.isEmpty) const Note('No cookie.'),
      for (var i = 0; i < _cookies.length; i++)
        ListTile(
          dense: true,
          contentPadding: EdgeInsets.zero,
          title: Text('${_cookies[i]['name']} = ${_cookies[i]['value']}', style: const TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12.5), maxLines: 2, overflow: TextOverflow.ellipsis),
          subtitle: Text('${_cookies[i]['domain']}${_cookies[i]['path']}${_cookies[i]['expires'] != null ? ' · expires ${_cookies[i]['expires']}' : ' · session'}', style: const TextStyle(fontSize: 11.5)),
          trailing: IconButton(
            icon: const Icon(Icons.close, size: 18),
            onPressed: () async {
              final r = await run(context, () => m.api.delete('/api/apiclient/cookies/$i'));
              if (r != null) setState(() => _cookies = asList(asMap(r)['cookies']).map(asMap).toList());
            },
          ),
        ),
    ]);
  }
}
