// A node of a flow (web/js/publish.js inspector): its settings (every field kind of the node types: text, code,
// number, checkbox, select, server with Test connection, folders on the Neximus machine, folders / files on the
// server over SFTP, the file tree of an Upload node, cron with presets and the next runs), the variables, its
// output in the shown run, and its wires (the canvas's drag-to-connect on a phone).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../proxy/common.dart';
import 'publish_flow.dart';
import 'publish_model.dart';

class NodeEditor extends StatefulWidget {
  const NodeEditor({super.key, required this.editor, required this.nodeId, this.initialTab = 'settings'});
  final FlowEditorState editor;
  final String nodeId;
  final String initialTab;
  @override
  State<NodeEditor> createState() => _NodeEditorState();
}

class _NodeEditorState extends State<NodeEditor> {
  final Map<String, TextEditingController> _c = {};
  late final _name = TextEditingController(text: str(node?['name']));
  TextEditingController? _lastField;
  String? _lastKey;
  String _testResult = '';
  bool _testOk = false;
  String _cronNext = '';
  bool _cronBad = false;
  Timer? _cronTimer;

  FlowEditorState get editor => widget.editor;
  PublishHub get hub => editor.hub;
  Map<String, dynamic>? get node => editor.nodeById(widget.nodeId);
  Map<String, dynamic> get cfg {
    final n = node!;
    if (n['config'] is! Map) n['config'] = <String, dynamic>{};
    return asMap(n['config']);
  }

  @override
  void initState() {
    super.initState();
    editor.runView.addListener(_redraw);
    final t = hub.typeOf(node);
    if (asMaps(t['fields']).any((f) => f['type'] == 'cron')) _cron(str(_value('cron')));
  }

  @override
  void dispose() {
    editor.runView.removeListener(_redraw);
    _cronTimer?.cancel();
    for (final c in _c.values) {
      c.dispose();
    }
    _name.dispose();
    super.dispose();
  }

  void _redraw() {
    if (mounted) setState(() {});
  }

  Map<String, dynamic> _field(String key) => asMaps(hub.typeOf(node)['fields']).where((f) => f['key'] == key).firstOrNull ?? {};

  /// The value of a field (its default when unset).
  Object? _value(String key) {
    final v = cfg[key];
    return v == null || v == '' ? _field(key)['default'] : v;
  }

  void _set(String key, Object? v) {
    cfg[key] = v;
    editor.markDirty();
    setState(() {});
  }

  bool _visible(Map<String, dynamic> f) {
    final si = asMap(f['showIf']);
    if (si.isEmpty) return true;
    return si.entries.every((e) {
      final v = _value(e.key);
      bool same(Object? w) => w == v || '$w' == '$v';
      final want = e.value;
      return want is List ? want.any(same) : same(want);
    });
  }

  TextEditingController _ctl(String key) => _c.putIfAbsent(key, () => TextEditingController(text: str(cfg[key] ?? _field(key)['default'] ?? '')));

  void _cron(String expr) {
    _cronTimer?.cancel();
    _cronTimer = Timer(const Duration(milliseconds: 250), () async {
      try {
        final r = asMap(await hub.api.get('/api/publish/cron', query: {'expr': expr}));
        final next = strs(r['next']);
        if (!mounted) return;
        setState(() {
          _cronNext = next.isEmpty ? 'Never runs.' : 'Next: ${next.map(when).join(' · ')}';
          _cronBad = false;
        });
      } catch (e) {
        if (mounted) {
          setState(() {
            _cronNext = '$e';
            _cronBad = true;
          });
        }
      }
    });
  }

  /// "Test connection": logs in and lists the tools (a new host key is confirmed first).
  Future<void> _testServer(String serverId, {String? trust}) async {
    final server = hub.servers.where((s) => s['id'] == serverId).firstOrNull;
    if (server == null) return;
    setState(() {
      _testResult = 'Connecting to ${str(server['name'])}…';
      _testOk = false;
    });
    try {
      final r = await rawRequest(hub.api, 'POST', '/api/publish/test-server/${Uri.encodeComponent(serverId)}', body: {'trustHostKey': ?trust});
      if (r.status == 409 && r.map['hostKey'] != null) {
        setState(() => _testResult = '');
        if (!mounted) return;
        if (await confirmHostKey(context, str(server['name']), asMap(r.map['hostKey']))) await _testServer(serverId, trust: str(asMap(r.map['hostKey'])['fingerprint']));
        return;
      }
      if (!r.ok) throw Exception(r.error);
      final tools = strs(r.map['tools']);
      // one container engine is enough
      final missing = ['tar', 'git', 'docker'].where((t) => !tools.contains(t) && !(t == 'docker' && tools.contains('podman'))).toList();
      setState(() {
        _testOk = true;
        _testResult =
            '✓ Connected as ${str(r.map['user'])} · ${str(r.map['system'])}\nhas ${tools.isEmpty ? 'none of tar, git, docker, podman' : tools.join(', ')}${missing.isEmpty ? '' : ' · missing ${missing.join(', ')}'}';
      });
    } catch (e) {
      if (mounted) {
        setState(() {
          _testOk = false;
          _testResult = '$e'.replaceFirst('Exception: ', '');
        });
      }
    }
  }

  /// The variables a field can use, `{{...}}`.
  List<(String, String)> _variables() => [
    ('release.path', 'folder of the release this run created'),
    ('release.name', 'its name (time stamp)'),
    ('release.base', 'the target folder'),
    ('release.previous', 'the release that was live before'),
    ('git.commit', 'commit deployed by Git deploy'),
    ('git.message', 'its message'),
    ('trigger.type', 'manual, schedule or watch'),
    ('trigger.files', 'changed files (File change)'),
    ('flow.name', 'this flow'),
    ('run.id', 'this run'),
    ('date.date', 'YYYY-MM-DD'),
    for (final n in editor.nodes)
      if (n['id'] != widget.nodeId && hub.typeOf(n)['group'] != 'trigger') ('nodes["${str(n['name'])}"].output', 'output of ${str(n['name'])}'),
  ];

  void _insert(String v) {
    final c = _lastField;
    final key = _lastKey;
    if (c == null || key == null) {
      toast(context, 'Tap a text field first, then the variable.');
      return;
    }
    final text = '{{$v}}';
    final sel = c.selection;
    final start = sel.isValid ? sel.start : c.text.length;
    final end = sel.isValid ? sel.end : c.text.length;
    c.value = TextEditingValue(
      text: c.text.replaceRange(start, end, text),
      selection: TextSelection.collapsed(offset: start + text.length),
    );
    _set(key, c.text);
  }

  Widget _templateField(Map<String, dynamic> f, {int lines = 1, bool mono = false, bool number = false, Widget? suffix}) {
    final key = str(f['key']);
    final c = _ctl(key);
    return Focus(
      onFocusChange: (has) {
        if (has && !number) {
          _lastField = c;
          _lastKey = key;
        }
      },
      child: Field(
        '${str(f['label'])}${truthy(f['required']) ? ' *' : ''}',
        c,
        lines: lines,
        mono: mono,
        number: number,
        hint: str(f['placeholder']).isEmpty ? null : str(f['placeholder']),
        help: str(f['help']).isEmpty ? null : str(f['help']),
        suffix: suffix,
        onChanged: (v) {
          _set(key, v);
          if (key == 'cron') _cron(v);
        },
      ),
    );
  }

  Widget _fieldWidget(Map<String, dynamic> f) {
    final nx = Nx.of(context);
    final key = str(f['key']);
    final label = '${str(f['label'])}${truthy(f['required']) ? ' *' : ''}';
    final help = str(f['help']).isEmpty ? null : str(f['help']);
    switch (str(f['type'])) {
      case 'checkbox':
        return Check(str(f['label']), truthy(_value(key)), (v) => _set(key, v), help: help);
      case 'select':
        final opts = [for (final o in asList(f['options'])) (str(asList(o).first), str(asList(o).length > 1 ? asList(o)[1] : asList(o).first))];
        return Pick<String>(label, str(_value(key)), opts, (v) => _set(key, v), help: help);
      case 'number':
        return _templateField(f, number: true);
      case 'textarea':
        return _templateField(f, lines: 3);
      case 'code':
        return _templateField(f, lines: 7, mono: true);
      case 'server':
        final list = hub.sshServers;
        final value = str(cfg[key]);
        return Padding(
          padding: const EdgeInsets.only(bottom: 4),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Pick<String>(
                label,
                value,
                [
                  if (value.isEmpty) ('', list.isEmpty ? 'No SSH servers yet' : 'Pick a server...'),
                  if (value.isNotEmpty && !list.any((s) => s['id'] == value)) (value, '(deleted server)'),
                  for (final s in list) (str(s['id']), '${str(s['name'])} (${str(s['username']).isEmpty ? '' : '${str(s['username'])}@'}${str(s['host'])})'),
                ],
                (v) {
                  _testResult = '';
                  _set(key, v);
                },
                help: list.isEmpty ? 'Add one in the SSH menu first.' : help,
              ),
              Wrap(
                spacing: 8,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  OutlinedButton(onPressed: value.isEmpty ? null : () => _testServer(value), child: const Text('Test connection')),
                  if (_testResult.isNotEmpty) Text(_testResult, style: TextStyle(color: _testOk ? nx.good : nx.bad, fontSize: 12.5)),
                ],
              ),
              const Gap(10),
            ],
          ),
        );
      case 'folder':
        return _templateField(
          f,
          mono: true,
          suffix: IconButton(
            tooltip: 'Browse',
            icon: const Icon(Icons.folder_open),
            onPressed: () async {
              final p = await pickServerFolder(context, initial: _ctl(key).text, title: 'Folder on the Neximus machine');
              if (p != null && p.isNotEmpty) {
                _ctl(key).text = p;
                _set(key, p);
              }
            },
          ),
        );
      case 'remote-folder':
      case 'remote-file':
        final file = f['type'] == 'remote-file';
        return _templateField(
          f,
          mono: true,
          suffix: IconButton(
            tooltip: 'Browse',
            icon: Icon(file ? Icons.description_outlined : Icons.folder_open),
            onPressed: () async {
              final current = _ctl(key).text.trim();
              // a relative file starts at the node's folder, when it has one
              final start = file
                  ? (current.startsWith('/') ? (current.replaceFirst(RegExp(r'/[^/]*$'), '').isEmpty ? '/' : current.replaceFirst(RegExp(r'/[^/]*$'), '')) : str(cfg['dir']).trim())
                  : current;
              final picked = await browseRemote(context, hub, str(cfg['server']), start, file: file);
              if (picked != null) {
                _ctl(key).text = picked;
                _set(key, picked);
              }
            },
          ),
        );
      case 'tree':
        return TreeField(
          key: ValueKey('tree-$key-${str(_value(str(f['folder'])))}'),
          label: label,
          help: help,
          root: str(_value(str(f['folder']))).trim(),
          patterns: str(f['patterns']).isEmpty ? '' : str(_value(str(f['patterns']))),
          unticked: str(cfg[key]),
          onChanged: (v) => _set(key, v),
        );
      case 'cron':
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _templateField(
              f,
              mono: true,
              suffix: PopupMenuButton<String>(
                tooltip: 'Presets',
                icon: const Icon(Icons.schedule),
                onSelected: (v) {
                  _ctl(key).text = v;
                  _set(key, v);
                  _cron(v);
                },
                itemBuilder: (_) => [for (final p in cronPresets) PopupMenuItem(value: p.$1, child: Text(p.$2))],
              ),
            ),
            if (_cronNext.isNotEmpty)
              Padding(
                padding: const EdgeInsets.only(bottom: 12),
                child: Text(_cronNext, style: TextStyle(color: _cronBad ? nx.bad : nx.text2, fontSize: 12.5)),
              ),
          ],
        );
      default:
        return _templateField(f);
    }
  }

  // ---------------------------------------------------------------- tabs

  Widget _settings(BuildContext context) {
    final n = node!;
    final t = hub.typeOf(n);
    final fields = asMaps(t['fields']);
    final trigger = t['group'] == 'trigger';
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    return ListView(
      padding: EdgeInsets.fromLTRB(pad, 12, pad, 40 + MediaQuery.viewInsetsOf(context).bottom),
      children: [
        MaxWidth(
          max: 760,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (str(t['description']).isNotEmpty) Hint(str(t['description'])),
              Field(
                'Name',
                _name,
                onChanged: (v) {
                  n['name'] = v.length > 60 ? v.substring(0, 60) : v;
                  editor.markDirty();
                },
              ),
              if (fields.isEmpty) const Hint('No settings.'),
              for (final f in fields)
                if (_visible(f)) _fieldWidget(f),
              Check('Disabled (skip it, go on along its first output)', truthy(n['disabled']), (v) {
                editor.setDisabled(widget.nodeId, v);
                setState(() {});
              }),
              if (trigger && n['type'] != 'trigger.manual')
                Hint(truthy(editor.flow?['active']) ? 'The flow is active: this trigger is on.' : 'Turn the flow Active (top bar) to switch this trigger on.'),
              if (!trigger)
                ExpansionTile(
                  tilePadding: EdgeInsets.zero,
                  title: const Text('Variables'),
                  subtitle: Text('Tap a text field, then a variable to insert it.', style: TextStyle(color: nx.muted, fontSize: 12)),
                  children: [
                    Wrap(
                      spacing: 6,
                      runSpacing: 6,
                      children: [
                        for (final v in _variables())
                          Tooltip(
                            message: v.$2,
                            child: ActionChip(
                              label: Text('{{${v.$1}}}', style: const TextStyle(fontFamily: mono, fontSize: 12)),
                              onPressed: () => _insert(v.$1),
                            ),
                          ),
                      ],
                    ),
                    const Gap(8),
                  ],
                ),
              const Gap(12),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  OutlinedButton.icon(
                    onPressed: () {
                      final c = editor.duplicateNode(widget.nodeId);
                      if (c != null) {
                        Navigator.pop(context);
                        editor.openNode(str(c['id']));
                      }
                    },
                    icon: const Icon(Icons.copy_all_outlined),
                    label: const Text('Duplicate'),
                  ),
                  OutlinedButton.icon(
                    style: OutlinedButton.styleFrom(foregroundColor: nx.bad),
                    onPressed: () {
                      editor.deleteNode(widget.nodeId);
                      Navigator.pop(context);
                    },
                    icon: const Icon(Icons.delete_outline),
                    label: const Text('Delete node'),
                  ),
                ],
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _output(BuildContext context) {
    final nx = Nx.of(context);
    final rv = editor.runView.value;
    final st = asMap(asMap(asMap(rv?['run'])['nodes'])[widget.nodeId]);
    final state = str(st['state']);
    final has = st.isNotEmpty && state != 'idle';
    final pad = pagePadding(context);
    if (!has) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                rv != null ? 'This node did not run in this run.' : 'Run the flow to see what this node prints.',
                style: TextStyle(color: nx.muted),
                textAlign: TextAlign.center,
              ),
              const Gap(12),
              Wrap(
                spacing: 8,
                children: [
                  FilledButton.icon(onPressed: editor.runOrStop, icon: const Icon(Icons.play_arrow), label: const Text('Run')),
                  OutlinedButton(onPressed: editor.test, child: const Text('Test')),
                ],
              ),
            ],
          ),
        ),
      );
    }
    return Padding(
      padding: EdgeInsets.fromLTRB(pad, 12, pad, 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Wrap(
            spacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              RunChip(state),
              Text(duration(st['startedAt'], st['endedAt']), style: TextStyle(color: nx.muted, fontSize: 13)),
              if (truthy(rv?['dry'])) Text('dry run', style: TextStyle(color: nx.muted, fontSize: 13)),
            ],
          ),
          if (str(st['error']).isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: SelectableText(str(st['error']), style: TextStyle(color: nx.bad, fontSize: 13)),
            ),
          const Gap(8),
          Expanded(child: LogView(text: str(st['log']).isEmpty ? '(no output)' : str(st['log']))),
        ],
      ),
    );
  }

  Widget _wires(BuildContext context) {
    final nx = Nx.of(context);
    final n = node!;
    final t = hub.typeOf(n);
    final outs = strs(t['outputs']);
    final trigger = t['group'] == 'trigger';
    final nid = widget.nodeId;
    final targets = editor.nodes.where((x) => x['id'] != nid && hub.typeOf(x)['group'] != 'trigger').toList();
    final incoming = editor.edges.where((e) => e['to'] == nid).toList();
    final pad = pagePadding(context);
    String portTitle(String p) => switch (p) {
      'success' => trigger ? 'Starts' : 'On success ✓',
      'error' => 'On failure ✗',
      _ => 'If $p',
    };
    return ListView(
      padding: EdgeInsets.fromLTRB(pad, 12, pad, 40),
      children: [
        MaxWidth(
          max: 760,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              for (final p in outs)
                Section(
                  title: portTitle(p),
                  children: [
                    for (final e in editor.edges.where((e) => e['from'] == nid && (str(e['port']).isEmpty ? 'success' : str(e['port'])) == p))
                      ListTile(
                        contentPadding: EdgeInsets.zero,
                        leading: Icon(Icons.arrow_forward, color: portColor(context, p)),
                        title: Text(str(editor.nodeById(str(e['to']))?['name'] ?? '(missing node)')),
                        trailing: IconButton(
                          icon: Icon(Icons.link_off, color: nx.bad),
                          tooltip: 'Remove the wire',
                          onPressed: () {
                            editor.removeEdge(str(e['id']));
                            setState(() {});
                          },
                        ),
                      ),
                    Wrap(
                      spacing: 8,
                      runSpacing: 6,
                      children: [
                        if (targets.isNotEmpty)
                          PopupMenuButton<String>(
                            tooltip: 'Connect to a node',
                            onSelected: (to) {
                              editor.connect(nid, p, to);
                              setState(() {});
                            },
                            itemBuilder: (_) => [for (final x in targets) PopupMenuItem(value: str(x['id']), child: Text(str(x['name'])))],
                            child: const Padding(
                              padding: EdgeInsets.symmetric(vertical: 8, horizontal: 4),
                              child: Row(mainAxisSize: MainAxisSize.min, children: [Icon(Icons.cable, size: 18), SizedBox(width: 6), Text('Connect to…')]),
                            ),
                          ),
                        TextButton.icon(
                          onPressed: () async {
                            Navigator.pop(context);
                            await editor.addNodeFlow(after: nid, port: p);
                          },
                          icon: const Icon(Icons.add, size: 18),
                          label: const Text('A new node here'),
                        ),
                      ],
                    ),
                  ],
                ),
              if (!trigger)
                Section(
                  title: 'Comes from',
                  children: [
                    if (incoming.isEmpty) const Hint('No wire leads here: the node never runs. Connect it from a trigger or another node.'),
                    for (final e in incoming)
                      ListTile(
                        contentPadding: EdgeInsets.zero,
                        leading: Icon(Icons.arrow_back, color: portColor(context, str(e['port']).isEmpty ? 'success' : str(e['port']))),
                        title: Text(str(editor.nodeById(str(e['from']))?['name'] ?? '(missing node)')),
                        subtitle: Text(portLabels[str(e['port'])] ?? str(e['port'])),
                        trailing: IconButton(
                          icon: Icon(Icons.link_off, color: nx.bad),
                          tooltip: 'Remove the wire',
                          onPressed: () {
                            editor.removeEdge(str(e['id']));
                            setState(() {});
                          },
                        ),
                      ),
                  ],
                ),
              const Hint('A failed node follows its red ✗ wire, e.g. to a Rollback; without one the run stops. A wire never ends in a trigger.'),
            ],
          ),
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final n = node;
    if (n == null) {
      return Scaffold(
        appBar: AppBar(),
        body: const EmptyState(icon: Icons.delete_outline, title: 'This node is gone'),
      );
    }
    final t = hub.typeOf(n);
    final nx = Nx.of(context);
    final color = hexColor(str(t['color']), nx.accent);
    final st = str(asMap(asMap(asMap(editor.runView.value?['run'])['nodes'])[widget.nodeId])['state']);
    const tabs = ['settings', 'output', 'wires'];
    return DefaultTabController(
      length: 3,
      initialIndex: tabs.indexOf(widget.initialTab).clamp(0, 2),
      child: Scaffold(
        appBar: AppBar(
          titleSpacing: 0,
          title: Row(
            children: [
              Container(
                width: 34,
                height: 34,
                alignment: Alignment.center,
                decoration: BoxDecoration(color: color.withValues(alpha: 0.15), borderRadius: BorderRadius.circular(8)),
                child: Text(str(t['icon'])),
              ),
              const Gap.h(10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(str(n['name']), overflow: TextOverflow.ellipsis),
                    Text(
                      str(t['label']),
                      style: TextStyle(fontSize: 12, color: nx.muted, fontFamily: 'Inter'),
                      overflow: TextOverflow.ellipsis,
                    ),
                  ],
                ),
              ),
            ],
          ),
          bottom: TabBar(
            tabs: [
              const Tab(text: 'Settings'),
              Tab(
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    const Text('Output'),
                    if (st.isNotEmpty && st != 'idle') ...[
                      const Gap.h(6),
                      Dot(
                        st == 'success'
                            ? true
                            : st == 'failed'
                            ? 'bad'
                            : 'warn',
                        size: 8,
                      ),
                    ],
                  ],
                ),
              ),
              const Tab(text: 'Wires'),
            ],
          ),
        ),
        body: SafeArea(
          top: false,
          child: TabBarView(
            children: [
              Builder(builder: _settings),
              Builder(builder: _output),
              Builder(builder: _wires),
            ],
          ),
        ),
      ),
    );
  }
}

// ---------------------------------------------------------------- a folder / file on the server (SFTP)

/// Resolves with the picked folder (or file, with `file`) on the SSH server, or null.
Future<String?> browseRemote(BuildContext context, PublishHub hub, String serverId, String start, {bool file = false}) async {
  final server = hub.sshServers.where((s) => s['id'] == serverId).firstOrNull;
  if (server == null) {
    toast(context, 'Pick a server first.', error: true);
    return null;
  }
  return showDialog<String>(
    context: context,
    builder: (_) => _RemoteBrowser(hub: hub, server: server, start: start, file: file),
  );
}

class _RemoteBrowser extends StatefulWidget {
  const _RemoteBrowser({required this.hub, required this.server, required this.start, required this.file});
  final PublishHub hub;
  final Map<String, dynamic> server;
  final String start;
  final bool file;
  @override
  State<_RemoteBrowser> createState() => _RemoteBrowserState();
}

class _RemoteBrowserState extends State<_RemoteBrowser> {
  final _path = TextEditingController();
  String _at = '';
  String? _parent;
  List<Map<String, dynamic>> _entries = [];
  String _note = '';
  bool _bad = false;
  bool _ready = false;
  late final bool _connectedBefore = truthy(asMap(widget.server['files'])['connected']);

  String get _id => Uri.encodeComponent(str(widget.server['id']));

  @override
  void initState() {
    super.initState();
    _path.text = widget.start;
    _connect();
  }

  @override
  void dispose() {
    // leave a session the Files menu opened; close the one opened just for this
    if (!_connectedBefore) widget.hub.api.post('/api/files/$_id/disconnect').catchError((_) => null);
    _path.dispose();
    super.dispose();
  }

  Future<void> _connect({String? trust}) async {
    try {
      final r = await rawRequest(widget.hub.api, 'POST', '/api/files/$_id/connect', body: {'trustHostKey': ?trust});
      if (r.status == 409 && r.map['hostKey'] != null) {
        if (!mounted) return;
        if (await confirmHostKey(context, str(widget.server['name']), asMap(r.map['hostKey']))) {
          await _connect(trust: str(asMap(r.map['hostKey'])['fingerprint']));
        } else if (mounted) {
          Navigator.pop(context);
        }
        return;
      }
      if (!r.ok) throw Exception(r.error);
      final home = str(r.map['home']);
      // a target that does not exist yet opens at its nearest existing parent
      await _open(widget.start.startsWith('/') && !widget.start.contains('{{') ? widget.start : home, fallback: true);
    } catch (e) {
      _error('$e'.replaceFirst('Exception: ', ''));
    }
  }

  void _error(String m) {
    if (mounted) {
      setState(() {
        _note = m;
        _bad = true;
      });
    }
  }

  Future<void> _open(String want, {bool fallback = false}) async {
    var at = want;
    for (;;) {
      try {
        final d = asMap(await widget.hub.api.post('/api/files/$_id/list', {'path': at}));
        if (!mounted) return;
        final list = asMaps(d['entries'])
          ..sort((a, b) {
            final dir = (truthy(b['dir']) ? 1 : 0) - (truthy(a['dir']) ? 1 : 0);
            return dir != 0 ? dir : str(a['name']).toLowerCase().compareTo(str(b['name']).toLowerCase());
          });
        setState(() {
          _at = str(d['path']);
          _path.text = _at;
          _parent = d['parent'] == null ? null : str(d['parent']);
          _entries = list;
          _ready = true;
          _bad = false;
          _note = at == want ? (widget.file ? 'Tap a file to use it.' : '') : '$want does not exist yet${widget.file ? '' : ' (deploy nodes create it)'}; Cancel keeps it. Showing $_at.';
        });
        return;
      } catch (e) {
        final up = at.replaceFirst(RegExp(r'/+[^/]*/*$'), '');
        final next = up.isEmpty ? '/' : up;
        if (!fallback || next == at) return _error('$e');
        at = next;
      }
    }
  }

  String _join(String dir, String name) => '${dir.replaceFirst(RegExp(r'/+$'), '')}/$name';

  Future<void> _mkdir() async {
    final name = (await prompt(context, 'New folder', initial: 'new-folder', hint: 'In $_at', ok: 'Create'))?.trim();
    if (name == null || name.isEmpty) return;
    if (name.contains('/') || name.contains('\\') || name == '.' || name == '..') return _error('A folder name cannot contain / or \\.');
    final p = _join(_at, name);
    try {
      await widget.hub.api.post('/api/files/$_id/mkdir', {'path': p});
      await _open(p);
    } catch (e) {
      _error('$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return AlertDialog(
      title: Text('${widget.file ? 'File' : 'Folder'} on ${str(widget.server['name'])}'),
      contentPadding: const EdgeInsets.fromLTRB(16, 12, 16, 0),
      content: SizedBox(
        width: 520,
        height: MediaQuery.sizeOf(context).height * 0.6,
        child: Column(
          children: [
            Row(
              children: [
                IconButton(icon: const Icon(Icons.arrow_upward), tooltip: 'Up', onPressed: _parent == null ? null : () => _open(_parent!)),
                Expanded(
                  child: TextField(
                    controller: _path,
                    style: const TextStyle(fontFamily: mono, fontSize: 13),
                    onSubmitted: (v) => _open(v.trim().isEmpty ? '/' : v.trim()),
                  ),
                ),
                if (!widget.file) IconButton(icon: const Icon(Icons.create_new_folder_outlined), tooltip: 'New folder', onPressed: _ready ? _mkdir : null),
              ],
            ),
            if (_note.isNotEmpty)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 6),
                child: Text(_note, style: TextStyle(color: _bad ? nx.bad : nx.muted, fontSize: 12.5)),
              ),
            Expanded(
              child: !_ready
                  ? Center(child: _bad ? const SizedBox.shrink() : const CircularProgressIndicator())
                  : _entries.isEmpty
                  ? Center(
                      child: Text('Empty folder.', style: TextStyle(color: nx.muted)),
                    )
                  : ListView.builder(
                      itemCount: _entries.length,
                      itemBuilder: (_, i) {
                        final e = _entries[i];
                        final dir = truthy(e['dir']);
                        return ListTile(
                          dense: true,
                          leading: Icon(dir ? (truthy(e['link']) ? Icons.folder_special : Icons.folder) : Icons.insert_drive_file_outlined, color: dir ? nx.warn : nx.muted),
                          title: Text(str(e['name']), overflow: TextOverflow.ellipsis),
                          enabled: dir || widget.file,
                          onTap: dir
                              ? () => _open(_join(_at, str(e['name'])))
                              : widget.file
                              ? () => Navigator.pop(context, _join(_at, str(e['name'])))
                              : null,
                        );
                      },
                    ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        if (!widget.file)
          FilledButton(
            onPressed: !_ready
                ? null
                : () {
                    // the path box may hold a folder that does not exist yet; deploy nodes create it
                    final typed = _path.text.trim();
                    Navigator.pop(context, typed.startsWith('/') ? typed.replaceFirst(RegExp(r'(.)/+$'), r'$1') : _at);
                  },
            child: const Text('Use this folder'),
          ),
      ],
    );
  }
}

// ---------------------------------------------------------------- the tree field (what an Upload folder node sends)

/// The matcher the server uses for "Leave out" patterns.
RegExp? globMatcher(String patterns) {
  final list = splitLines(patterns).expand((l) => l.split(',').map((p) => p.trim()).where((p) => p.isNotEmpty)).toList();
  if (list.isEmpty) return null;
  final parts = list.map((pattern) {
    final anchored = pattern.startsWith('/');
    final p = pattern.replaceFirst(RegExp(r'^/+'), '').replaceFirst(RegExp(r'/+$'), '');
    final body = StringBuffer();
    var last = 0;
    for (final m in RegExp(r'\*\*/?|\*|\?').allMatches(p)) {
      body.write(RegExp.escape(p.substring(last, m.start)));
      final t = m[0]!;
      body.write(
        t == '**' || t == '**/'
            ? '.*'
            : t == '*'
            ? '[^/]*'
            : '[^/]',
      );
      last = m.end;
    }
    body.write(RegExp.escape(p.substring(last)));
    return anchored || p.contains('/') ? '^$body(?:/.*)?\$' : '(?:^|/)$body(?:/.*)?\$';
  });
  return RegExp(parts.join('|'), caseSensitive: false);
}

/// The files and folders under a folder of the Neximus machine, ticked (sent) or not; the unticked ones are kept as
/// lines of relative paths.
class TreeField extends StatefulWidget {
  const TreeField({super.key, required this.label, required this.root, required this.patterns, required this.unticked, required this.onChanged, this.help});
  final String label, root, patterns, unticked;
  final String? help;
  final ValueChanged<String> onChanged;
  @override
  State<TreeField> createState() => _TreeFieldState();
}

class _TreeFieldState extends State<TreeField> {
  /// rel -> entries ({name, dir}) or an error (String); absent while loading
  static final Map<String, Object> _cache = {};
  static final Set<String> _open = {};
  late Set<String> _untick = splitLines(widget.unticked).toSet();
  String? _patterns;
  RegExp? _matcher;
  RegExp? get _match {
    if (_patterns != widget.patterns) {
      _patterns = widget.patterns;
      _matcher = globMatcher(widget.patterns);
    }
    return _matcher;
  }

  String _key(String rel) => '${widget.root}|$rel';
  String get _sep => widget.root.contains('\\') && !widget.root.contains('/') ? '\\' : '/';

  @override
  void initState() {
    super.initState();
    if (_usable) {
      _load('');
      for (final k in _open.where((k) => k.startsWith('${widget.root}|'))) {
        _load(k.substring(widget.root.length + 1));
      }
    }
  }

  @override
  void didUpdateWidget(TreeField old) {
    super.didUpdateWidget(old);
    if (old.unticked != widget.unticked) _untick = splitLines(widget.unticked).toSet();
  }

  bool get _usable => widget.root.isNotEmpty && !widget.root.contains('{{');

  Future<void> _load(String rel, {bool force = false}) async {
    final k = _key(rel);
    if (_cache.containsKey(k) && !force) return;
    final api = AppState.instance.api!;
    try {
      final root = widget.root;
      final path = rel.isEmpty ? root : '${root.endsWith(_sep) ? root : '$root$_sep'}${rel.replaceAll('/', _sep)}';
      final r = asMap(await api.get('/api/local/list', query: {'path': path}));
      // links are not uploaded either
      final list = asMaps(r['entries']).where((e) => !truthy(e['link'])).map((e) => {'name': str(e['name']), 'dir': truthy(e['dir'])}).toList()
        ..sort((a, b) {
          final d = (b['dir'] == true ? 1 : 0) - (a['dir'] == true ? 1 : 0);
          return d != 0 ? d : str(a['name']).toLowerCase().compareTo(str(b['name']).toLowerCase());
        });
      _cache[k] = list;
    } catch (e) {
      _cache[k] = '$e';
    }
    if (mounted) setState(() {});
  }

  /// Unticked itself or inside an unticked folder.
  bool _off(String rel) {
    for (var p = rel; p.isNotEmpty; p = p.contains('/') ? p.substring(0, p.lastIndexOf('/')) : '') {
      if (_untick.contains(p)) return true;
    }
    return false;
  }

  void _setTicked(String rel, bool on) {
    final set = _untick;
    // ticking or unticking a folder sets everything in it
    set.removeWhere((s) => s == rel || s.startsWith('$rel/'));
    if (!on) {
      set.add(rel);
    } else {
      // ticked inside an unticked folder: tick the folder again and untick the rest of it instead
      final parts = rel.split('/');
      var at = -1;
      for (var i = 0; i < parts.length; i++) {
        if (set.contains(parts.sublist(0, i + 1).join('/'))) {
          at = i;
          break;
        }
      }
      if (at >= 0) {
        set.remove(parts.sublist(0, at + 1).join('/'));
        for (var i = at; i < parts.length - 1; i++) {
          final dir = parts.sublist(0, i + 1).join('/');
          final next = parts.sublist(0, i + 2).join('/');
          final list = _cache[_key(dir)];
          for (final e in list is List ? list.cast<Map<String, dynamic>>() : const <Map<String, dynamic>>[]) {
            final r = '$dir/${e['name']}';
            if (r != next && !(_match?.hasMatch(r) ?? false)) set.add(r);
          }
        }
      }
    }
    widget.onChanged((set.toList()..sort()).join('\n'));
    setState(() {});
  }

  List<Widget> _rows(String rel, int depth) {
    final nx = Nx.of(context);
    final list = _cache[_key(rel)];
    final indent = EdgeInsets.only(left: 18.0 * depth);
    if (list == null) {
      return [
        Padding(
          padding: indent,
          child: Text('Loading…', style: TextStyle(color: nx.muted, fontSize: 12.5)),
        ),
      ];
    }
    if (list is String) {
      return [
        Padding(
          padding: indent,
          child: Text(list, style: TextStyle(color: nx.bad, fontSize: 12.5)),
        ),
      ];
    }
    final entries = (list as List).cast<Map<String, dynamic>>();
    if (entries.isEmpty) {
      return [
        Padding(
          padding: indent,
          child: Text('(empty)', style: TextStyle(color: nx.muted, fontSize: 12.5)),
        ),
      ];
    }
    final out = <Widget>[];
    for (final e in entries) {
      final r = rel.isEmpty ? str(e['name']) : '$rel/${str(e['name'])}';
      final dir = e['dir'] == true;
      final byPattern = _match?.hasMatch(r) ?? false;
      final off = byPattern || _off(r);
      final partial = !off && dir && _untick.any((s) => s.startsWith('$r/'));
      final canOpen = dir && !byPattern;
      final open = canOpen && _open.contains(_key(r));
      out.add(
        Padding(
          padding: indent,
          child: Row(
            children: [
              SizedBox(
                width: 32,
                child: canOpen
                    ? IconButton(
                        padding: EdgeInsets.zero,
                        visualDensity: VisualDensity.compact,
                        icon: Icon(open ? Icons.expand_more : Icons.chevron_right, size: 20),
                        onPressed: () {
                          setState(() => open ? _open.remove(_key(r)) : _open.add(_key(r)));
                          if (!open) _load(r);
                        },
                      )
                    : null,
              ),
              Checkbox(tristate: true, value: off ? false : (partial ? null : true), onChanged: byPattern ? null : (_) => _setTicked(r, off)),
              Icon(dir ? Icons.folder : Icons.insert_drive_file_outlined, size: 18, color: dir ? nx.warn : nx.muted),
              const Gap.h(6),
              Expanded(
                child: Text(
                  str(e['name']),
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(color: off ? nx.muted : nx.text, decoration: off ? TextDecoration.lineThrough : null),
                ),
              ),
              if (byPattern)
                Padding(
                  padding: const EdgeInsets.only(right: 6),
                  child: Text('pattern', style: TextStyle(color: nx.muted, fontSize: 11)),
                ),
            ],
          ),
        ),
      );
      if (open) out.addAll(_rows(r, depth + 1));
    }
    return out;
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(widget.label, style: TextStyle(color: nx.muted, fontSize: 13)),
          const Gap(4),
          Container(
            constraints: const BoxConstraints(maxHeight: 320),
            decoration: BoxDecoration(
              color: nx.field,
              borderRadius: BorderRadius.circular(8),
              border: Border.all(color: nx.line),
            ),
            child: !_usable
                ? Padding(
                    padding: const EdgeInsets.all(10),
                    child: Text(
                      widget.root.isEmpty ? 'Pick the folder first.' : 'The folder uses a variable; its files show once it is a plain path.',
                      style: TextStyle(color: nx.muted, fontSize: 13),
                    ),
                  )
                : ListView(shrinkWrap: true, padding: const EdgeInsets.symmetric(vertical: 4), children: _rows('', 0)),
          ),
          Row(
            children: [
              Expanded(
                child: Text(_untick.isEmpty ? 'Everything ticked' : '${_untick.length} unticked', style: TextStyle(color: nx.muted, fontSize: 12.5)),
              ),
              TextButton(onPressed: () => widget.onChanged(''), child: const Text('Tick all')),
              IconButton(
                tooltip: 'Read the folder again',
                icon: const Icon(Icons.refresh, size: 20),
                onPressed: () {
                  _cache.removeWhere((k, _) => k.startsWith('${widget.root}|'));
                  _load('');
                  for (final k in _open.where((k) => k.startsWith('${widget.root}|')).toList()) {
                    _load(k.substring(widget.root.length + 1));
                  }
                  setState(() {});
                },
              ),
            ],
          ),
          if (widget.help != null) Text(widget.help!, style: TextStyle(color: nx.muted, fontSize: 12)),
        ],
      ),
    );
  }
}
