// One flow (web/js/publish.js: the canvas, toolbar, run banner and runs panel): its name, Active, Run / Stop, Test
// (dry run), the nodes in reading order with their wires and run states, undo / redo, duplicate, export, delete,
// the agent it is linked to, and its run history. Changes are saved shortly after each one.
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/download.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import '../proxy/common.dart';
import 'publish_agent.dart';
import 'publish_model.dart';
import 'publish_node.dart';

class FlowEditor extends StatefulWidget {
  const FlowEditor({super.key, required this.hub, required this.flowId, required this.onClosed, required this.onOpenFlow});
  final PublishHub hub;
  final String flowId;
  final VoidCallback onClosed;
  final void Function(String id) onOpenFlow;

  @override
  State<FlowEditor> createState() => FlowEditorState();
}

class FlowEditorState extends State<FlowEditor> {
  Map<String, dynamic>? flow;
  Object? loadError;
  bool dirty = false;
  Future<void>? _saving;
  Timer? _saveTimer;
  final List<String> _undo = [], _redo = [];

  /// the run shown on the nodes: {id, run (with logs), live, dry}
  final runView = ValueNotifier<Map<String, dynamic>?>(null);
  List<Map<String, dynamic>> runs = [];
  String tab = 'nodes';
  Timer? _poll;
  final Set<String> _finishedSeen = {};
  final _name = TextEditingController();
  bool _testing = false;

  PublishHub get hub => widget.hub;
  String get id => widget.flowId;
  String get _enc => Uri.encodeComponent(id);
  List<Map<String, dynamic>> get nodes => asMaps(flow?['nodes']);
  List<Map<String, dynamic>> get edges => asMaps(flow?['edges']);
  Map<String, dynamic>? nodeById(String nid) => nodes.where((n) => n['id'] == nid).firstOrNull;

  @override
  void initState() {
    super.initState();
    hub.addListener(_onHub);
    runView.addListener(_redraw);
    _load();
  }

  @override
  void dispose() {
    hub.removeListener(_onHub);
    _saveTimer?.cancel();
    _poll?.cancel();
    if (dirty) flush();
    runView.removeListener(_redraw);
    runView.dispose();
    _name.dispose();
    super.dispose();
  }

  void _redraw() {
    if (mounted) setState(() {});
  }

  Future<void> _load() async {
    try {
      final f = asMap(await hub.api.get('/api/publish/flows/$_enc'));
      // the lists are edited in place
      f['nodes'] = [
        for (final n in asMaps(f['nodes']))
          {
            ...n,
            'config': {...asMap(n['config'])},
          },
      ];
      f['edges'] = [
        for (final e in asMaps(f['edges'])) {...e},
      ];
      if (!mounted) return;
      setState(() {
        flow = f;
        loadError = null;
        _name.text = str(f['name']);
      });
      final last = hub.summaryOf(id)?['lastRun'];
      if (last != null) _finishedSeen.add(str(asMap(last)['id']));
      final live = hub.liveRunOf(id);
      if (live != null || last != null) showRun(str((live ?? asMap(last))['id']), quiet: true);
      loadRuns();
      final after = hub.paletteAfter.remove(id);
      if (after != null) WidgetsBinding.instance.addPostFrameCallback((_) => addNodeFlow(after: after));
    } catch (e) {
      if (mounted) setState(() => loadError = e);
    }
  }

  /// The publish state changed: follow a run of this flow as soon as it starts (Run, schedule or file change).
  void _onHub() {
    final f = flow;
    if (f == null || !mounted) return;
    final live = hub.liveRunOf(id);
    final rv = runView.value;
    if (live != null && rv?['id'] != live['id']) {
      runView.value = {
        'id': live['id'],
        'run': {
          ...live,
          'nodes': {
            for (final e in asMap(live['nodes']).entries) e.key: {...asMap(e.value), 'log': ''},
          },
        },
        'live': true,
      };
      pollRun();
    } else if (live != null && rv?['id'] == live['id']) {
      final run = asMap(rv!['run']);
      final ns = asMap(run['nodes']);
      for (final e in asMap(live['nodes']).entries) {
        ns[e.key] = {...asMap(ns[e.key]), ...asMap(e.value)};
      }
      run['nodes'] = ns;
      run['state'] = live['state'];
      runView.value = {...rv, 'run': run};
    } else if (rv != null && truthy(rv['live']) && live == null && !truthy(rv['dry'])) {
      runView.value = {...rv, 'live': false};
      pollRun(); // the final state and logs
      loadRuns();
    }
    final finished = hub.summaryOf(id)?['lastRun'] == null ? null : asMap(hub.summaryOf(id)!['lastRun']);
    if (finished != null && finished['endedAt'] != null && _finishedSeen.add(str(finished['id']))) {
      if (runView.value?['id'] == finished['id'] && DateTime.now().millisecondsSinceEpoch - (asInt(finished['endedAt']) ?? 0) < 15000) {
        final ok = finished['state'] == 'success';
        toast(context, '${str(f['name'])}: ${ok ? 'published' : str(finished['state'])}${str(finished['error']).isNotEmpty ? ' - ${str(finished['error'])}' : ''}', error: !ok);
      }
    }
    setState(() {});
  }

  // ---------------------------------------------------------------- saving

  void markDirty() {
    dirty = true;
    _saveTimer?.cancel();
    _saveTimer = Timer(const Duration(milliseconds: 700), flush);
    if (mounted) setState(() {});
  }

  Future<void> flush() async {
    _saveTimer?.cancel();
    _saveTimer = null;
    if (_saving != null) await _saving;
    final f = flow;
    if (!dirty || f == null) return;
    dirty = false;
    final body = {'name': f['name'], 'active': truthy(f['active']), 'nodes': f['nodes'], 'edges': f['edges']};
    if (mounted) setState(() {});
    _saving = () async {
      try {
        final saved = asMap(await hub.api.put('/api/publish/flows/$_enc', body));
        if (flow == null) return;
        // the server keeps node names unique and drops wires it cannot use
        for (final n in asMaps(saved['nodes'])) {
          final local = nodeById(str(n['id']));
          if (local != null && local['name'] != n['name']) local['name'] = n['name'];
        }
        if (asList(saved['edges']).length != edges.length) {
          flow!['edges'] = [
            for (final e in asMaps(saved['edges'])) {...e},
          ];
        }
      } catch (e) {
        dirty = true;
        if (mounted) toast(context, 'Could not save the flow: $e', error: true);
      }
    }();
    await _saving;
    _saving = null;
    if (mounted) setState(() {});
  }

  // ---------------------------------------------------------------- undo

  void snapshot() {
    _undo.add(jsonEncode({'nodes': flow?['nodes'], 'edges': flow?['edges']}));
    if (_undo.length > 60) _undo.removeAt(0);
    _redo.clear();
  }

  void _restore(List<String> from, List<String> to) {
    if (flow == null || from.isEmpty) return;
    to.add(jsonEncode({'nodes': flow!['nodes'], 'edges': flow!['edges']}));
    final s = asMap(jsonDecode(from.removeLast()));
    flow!['nodes'] = [
      for (final n in asMaps(s['nodes']))
        {
          ...n,
          'config': {...asMap(n['config'])},
        },
    ];
    flow!['edges'] = [
      for (final e in asMaps(s['edges'])) {...e},
    ];
    markDirty();
  }

  // ---------------------------------------------------------------- nodes and wires

  String uniqueName(String base) {
    final names = nodes.map((n) => str(n['name']).toLowerCase()).toSet();
    var name = base;
    for (var i = 2; names.contains(name.toLowerCase()); i++) {
      name = '$base $i';
    }
    return name;
  }

  /// Adds a node of `typeKey` (after a node, on one of its outputs, already wired); returns it.
  Map<String, dynamic>? addNode(String typeKey, {String? after, String? port}) {
    final t = hub.types[typeKey];
    if (t == null || flow == null) return null;
    snapshot();
    final source = after == null ? null : nodeById(after);
    double x, y;
    if (source != null) {
      final used = edges.where((e) => e['from'] == source['id']).length;
      x = (asInt(source['x']) ?? 0) + nodeW + 80;
      y = (asInt(source['y']) ?? 0) + used * (nodeH + 40);
    } else {
      final ys = nodes.map((n) => asInt(n['y']) ?? 0);
      x = 40;
      y = ys.isEmpty ? 40 : ys.reduce((a, b) => a > b ? a : b) + nodeH + 60;
    }
    final config = <String, dynamic>{};
    // a new node on a server reuses the server picked in the flow so far
    if (asMaps(t['fields']).any((f) => f['type'] == 'server')) {
      final used = nodes.map((n) => str(asMap(n['config'])['server'])).where((s) => s.isNotEmpty).firstOrNull ?? str(hub.sshServers.firstOrNull?['id']);
      if (used.isNotEmpty) config['server'] = used;
    }
    final node = <String, dynamic>{
      'id': uuid(),
      'type': typeKey,
      'name': uniqueName(str(t['label'])),
      'x': (x / grid).round() * grid,
      'y': (y / grid).round() * grid,
      'disabled': false,
      'config': config,
    };
    (flow!['nodes'] as List).add(node);
    if (source != null && t['group'] != 'trigger') {
      (flow!['edges'] as List).add({'id': uuid(), 'from': source['id'], 'port': port ?? strs(hub.typeOf(source)['outputs']).firstOrNull ?? 'success', 'to': node['id']});
    }
    markDirty();
    return node;
  }

  /// The palette, then the new node's settings.
  Future<void> addNodeFlow({String? after, String? port}) async {
    final key = await pickNodeType(context, hub, noTriggers: after != null);
    if (key == null || !mounted) return;
    final node = addNode(key, after: after, port: port);
    if (node != null) await openNode(str(node['id']));
  }

  void connect(String from, String port, String to) {
    if (edges.any((e) => e['from'] == from && e['port'] == port && e['to'] == to)) return;
    snapshot();
    (flow!['edges'] as List).add({'id': uuid(), 'from': from, 'port': port, 'to': to});
    markDirty();
  }

  void removeEdge(String edgeId) {
    snapshot();
    flow!['edges'] = [
      for (final e in edges)
        if (e['id'] != edgeId) e,
    ];
    markDirty();
  }

  void deleteNode(String nid) {
    snapshot();
    flow!['nodes'] = [
      for (final n in nodes)
        if (n['id'] != nid) n,
    ];
    flow!['edges'] = [
      for (final e in edges)
        if (e['from'] != nid && e['to'] != nid) e,
    ];
    markDirty();
  }

  Map<String, dynamic>? duplicateNode(String nid) {
    final n = nodeById(nid);
    if (n == null) return null;
    snapshot();
    final copy = <String, dynamic>{
      ...jsonDecode(jsonEncode(n)) as Map<String, dynamic>,
      'id': uuid(),
      'name': uniqueName(str(n['name'])),
      'x': (asInt(n['x']) ?? 0) + 30,
      'y': (asInt(n['y']) ?? 0) + 90,
    };
    (flow!['nodes'] as List).add(copy);
    markDirty();
    return copy;
  }

  void setDisabled(String nid, bool off) {
    final n = nodeById(nid);
    if (n == null) return;
    snapshot();
    n['disabled'] = off;
    markDirty();
  }

  Future<void> openNode(String nid, {String tab = 'settings'}) async {
    if (nodeById(nid) == null) return;
    await Navigator.of(context).push(
      MaterialPageRoute(
        builder: (_) => NodeEditor(editor: this, nodeId: nid, initialTab: tab),
      ),
    );
    if (mounted) setState(() {});
  }

  /// A node's quick actions (long press / ⋮).
  void nodeActions(Map<String, dynamic> n) {
    final t = hub.typeOf(n);
    final nid = str(n['id']);
    final outs = strs(t['outputs']);
    final targets = nodes.where((x) => x['id'] != nid && hub.typeOf(x)['group'] != 'trigger').toList();
    showActions(
      context,
      title: str(n['name']),
      actions: [
        PageAction(Icons.tune, 'Settings', () => openNode(nid)),
        PageAction(Icons.terminal, 'Output', () => openNode(nid, tab: 'output')),
        for (final p in outs) PageAction(Icons.add_circle_outline, outs.length > 1 ? 'Add a node on ${portLabels[p] ?? p}' : 'Add a node after it', () => addNodeFlow(after: nid, port: p)),
        if (targets.isNotEmpty) PageAction(Icons.cable, 'Wires', () => openNode(nid, tab: 'wires')),
        PageAction(Icons.copy_all_outlined, 'Duplicate', () {
          final c = duplicateNode(nid);
          if (c != null) openNode(str(c['id']));
        }),
        PageAction(truthy(n['disabled']) ? Icons.play_arrow_outlined : Icons.block, truthy(n['disabled']) ? 'Enable' : 'Disable (skip it)', () => setDisabled(nid, !truthy(n['disabled']))),
        PageAction(Icons.delete_outline, 'Delete node', () => deleteNode(nid), primary: true),
      ],
    );
  }

  // ---------------------------------------------------------------- runs

  Future<void> loadRuns() async {
    try {
      final list = asMaps(await hub.api.get('/api/publish/flows/$_enc/runs'));
      if (mounted) setState(() => runs = list);
    } catch (_) {}
  }

  Future<void> showRun(String runId, {bool quiet = false}) async {
    try {
      final run = asMap(await hub.api.get('/api/publish/flows/$_enc/runs/${Uri.encodeComponent(runId)}'));
      if (!mounted) return;
      runView.value = {'id': run['id'], 'run': run, 'live': run['state'] == 'running', 'dry': truthy(run['dryRun'])};
      if (run['state'] == 'running') _schedule();
    } catch (e) {
      if (!quiet && mounted) toast(context, '$e', error: true);
    }
  }

  /// While a run is shown and running, its logs are fetched again every moment.
  Future<void> pollRun() async {
    _poll?.cancel();
    final rv = runView.value;
    if (rv == null) return;
    final runId = str(rv['id']);
    try {
      final run = asMap(await hub.api.get('/api/publish/flows/$_enc/runs/${Uri.encodeComponent(runId)}'));
      if (!mounted || runView.value?['id'] != runId) return;
      var next = {...runView.value!, 'run': run};
      // a dry run is not in the publish state's runs: it ends here
      if (truthy(next['dry']) && run['state'] != 'running') {
        next = {...next, 'live': false};
        _testing = false;
        loadRuns();
      }
      runView.value = next;
    } catch (_) {
      // the run may not be stored yet
    }
    _schedule();
  }

  void _schedule() {
    _poll?.cancel();
    if (truthy(runView.value?['live']) && mounted) {
      _poll = Timer(const Duration(milliseconds: 900), () {
        if (!mounted) return;
        if (hub.app.foreground && TickerMode.valuesOf(context).enabled) {
          pollRun();
        } else {
          _schedule();
        }
      });
    }
  }

  Future<void> runOrStop() async {
    final live = hub.liveRunOf(id);
    try {
      if (live != null) {
        await hub.api.post('/api/publish/runs/${Uri.encodeComponent(str(live['id']))}/cancel');
        return;
      }
      await flush();
      final run = asMap(await hub.api.post('/api/publish/flows/$_enc/run', const {}));
      if (run['queued'] == true) {
        if (mounted) toast(context, 'Queued: the flow runs after the current run.');
        return;
      }
      runView.value = {
        'id': run['id'],
        'run': {
          ...run,
          'nodes': {
            for (final n in nodes) str(n['id']): {'state': 'idle', 'log': ''},
          },
        },
        'live': true,
      };
      pollRun();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  /// Test (dry run): every node checks what it needs (server, folders, programs, rsync --dry-run); nothing changes.
  Future<void> test() async {
    try {
      await flush();
      final run = asMap(await hub.api.post('/api/publish/flows/$_enc/test'));
      _testing = true;
      runView.value = {
        'id': run['id'],
        'run': {
          ...run,
          'nodes': {
            for (final n in nodes) str(n['id']): {'state': 'idle', 'log': ''},
          },
        },
        'live': true,
        'dry': true,
      };
      pollRun();
      loadRuns();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> setActive(bool on) async {
    flow!['active'] = on;
    markDirty();
    await flush();
    final autos = nodes.where((n) => n['type'] == 'trigger.schedule' || n['type'] == 'trigger.watch').length;
    final name = str(flow?['name']);
    if (mounted) {
      toast(context, on ? (autos > 0 ? '$name is active: its schedule / file change triggers are on' : '$name is active, but it has no Schedule or File change trigger') : '$name is inactive');
    }
  }

  Future<void> setAutoFix(bool on) async {
    try {
      await flush();
      final saved = asMap(await hub.api.put('/api/publish/flows/$_enc', {'autoFix': on}));
      flow?['autoFix'] = saved['autoFix'];
      if (mounted) toast(context, on ? 'The agent fixes failed runs of this flow (at most 3 times in a row)' : 'Failed runs are no longer sent to the agent');
      setState(() {});
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> duplicate() async {
    await flush();
    try {
      final copy = asMap(await hub.api.post('/api/publish/flows/$_enc/duplicate'));
      await hub.refreshState();
      if (!mounted) return;
      toast(context, 'Created ${str(copy['name'])}');
      _replaceWith(str(copy['id']));
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  /// Opens another flow in place of this one.
  void _replaceWith(String other) {
    final nav = Navigator.of(context);
    if (MediaQuery.sizeOf(context).width < 720 && nav.canPop()) nav.pop();
    widget.onOpenFlow(other);
  }

  Future<void> export() async {
    await flush();
    if (!mounted) return;
    final name = '${str(flow?['name']).replaceAll(RegExp(r'[^A-Za-z0-9._-]+'), '-').toLowerCase()}.neximus-flow.json';
    final f = await downloadFile(context, '/api/publish/flows/$_enc/export', name: name, title: 'Exporting the flow');
    if (f != null && mounted) await saveOrShare(context, f, mime: 'application/json');
  }

  Future<void> delete() async {
    final ok = await confirm(context, 'Delete flow', message: 'Delete ${str(flow?['name'])} and its run history? This cannot be undone.', ok: 'Delete', danger: true);
    if (!ok) return;
    try {
      _saveTimer?.cancel();
      dirty = false;
      await hub.api.delete('/api/publish/flows/$_enc');
      await hub.refreshState();
      if (!mounted) return;
      toast(context, 'Flow deleted');
      final nav = Navigator.of(context);
      if (MediaQuery.sizeOf(context).width < 720 && nav.canPop()) nav.pop();
      widget.onClosed();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> clearRuns() async {
    final ok = await confirm(context, 'Clear run history', message: 'Delete the stored runs of ${str(flow?['name'])}?', ok: 'Clear', danger: true);
    if (!ok) return;
    try {
      await hub.api.delete('/api/publish/flows/$_enc/runs');
      runView.value = null;
      await loadRuns();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  // ---------------------------------------------------------------- view

  @override
  Widget build(BuildContext context) {
    if (loadError != null) return ErrorView(error: loadError!, onRetry: _load);
    final f = flow;
    if (f == null) return const LoadingView();
    final order = nodeOrder(hub, f);
    final headers = <Widget>[_toolbar(context), ?_banner(context), _tabs(context)];
    final rows = tab == 'nodes'
        ? (order.isEmpty
              ? [
                  (BuildContext c) => Padding(
                    padding: const EdgeInsets.only(top: 30),
                    child: EmptyState(
                      icon: Icons.account_tree_outlined,
                      title: 'No nodes yet',
                      action: FilledButton.icon(onPressed: () => addNodeFlow(), icon: const Icon(Icons.add), label: const Text('Node')),
                    ),
                  ),
                ]
              : [for (final n in order) (BuildContext c) => _nodeCard(c, n), (BuildContext c) => _tips(c)])
        : (runs.isEmpty
              ? [
                  (BuildContext c) => const Padding(
                    padding: EdgeInsets.only(top: 30),
                    child: EmptyState(icon: Icons.history, title: 'No runs yet', message: 'Press Run.'),
                  ),
                ]
              : [for (final r in runs) (BuildContext c) => _runRow(c, r)]);
    return RefreshIndicator(
      onRefresh: () async {
        await loadRuns();
        final rv = runView.value;
        if (rv != null) await showRun(str(rv['id']), quiet: true);
      },
      child: ListView.builder(
        padding: const EdgeInsets.only(bottom: 40),
        itemCount: headers.length + rows.length,
        itemBuilder: (c, i) => Align(
          alignment: Alignment.topCenter,
          child: ConstrainedBox(constraints: const BoxConstraints(maxWidth: 900), child: i < headers.length ? headers[i] : rows[i - headers.length](c)),
        ),
      ),
    );
  }

  Widget _toolbar(BuildContext context) {
    final nx = Nx.of(context);
    final f = flow!;
    final live = hub.liveRunOf(id);
    final pad = pagePadding(context);
    final agentId = str(f['agentId']);
    final saveState = _saving != null
        ? 'saving…'
        : dirty
        ? 'unsaved'
        : 'saved';
    return Padding(
      padding: EdgeInsets.fromLTRB(pad, 10, pad, 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Expanded(
                child: TextField(
                  controller: _name,
                  maxLength: 60,
                  decoration: const InputDecoration(labelText: 'Flow name', counterText: ''),
                  onChanged: (v) {
                    f['name'] = v;
                    markDirty();
                  },
                  onSubmitted: (_) {
                    if (str(f['name']).trim().isEmpty) {
                      f['name'] = 'Untitled flow';
                      _name.text = 'Untitled flow';
                    }
                    flush().then((_) => hub.refreshState());
                  },
                ),
              ),
              const Gap.h(8),
              Text(saveState, style: TextStyle(color: dirty ? nx.warn : nx.muted, fontSize: 12)),
            ],
          ),
          const Gap(6),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              FilterChip(
                avatar: Icon(truthy(f['active']) ? Icons.bolt : Icons.bolt_outlined, size: 18),
                label: Text(truthy(f['active']) ? 'Active' : 'Inactive'),
                selected: truthy(f['active']),
                tooltip: 'Active lets Schedule and File change triggers start the flow on their own. Run always works.',
                onSelected: setActive,
              ),
              live != null
                  ? FilledButton.icon(
                      style: FilledButton.styleFrom(backgroundColor: nx.bad),
                      onPressed: runOrStop,
                      icon: const Icon(Icons.stop),
                      label: const Text('Stop'),
                    )
                  : FilledButton.icon(onPressed: runOrStop, icon: const Icon(Icons.play_arrow), label: const Text('Run')),
              OutlinedButton.icon(onPressed: live != null || _testing ? null : test, icon: const Icon(Icons.fact_check_outlined, size: 18), label: Text(_testing ? 'Testing…' : 'Test')),
              OutlinedButton.icon(onPressed: () => addNodeFlow(), icon: const Icon(Icons.add, size: 18), label: const Text('Node')),
              if (agentId.isNotEmpty)
                ActionChip(avatar: const Text('🤖'), label: Text(hub.agentNames[agentId] ?? 'Agent'), tooltip: 'The agent that wrote this flow', onPressed: () => _agentMenu(agentId)),
              PopupMenuButton<String>(
                tooltip: 'More',
                icon: const Icon(Icons.more_vert),
                onSelected: (v) {
                  switch (v) {
                    case 'undo':
                      _restore(_undo, _redo);
                    case 'redo':
                      _restore(_redo, _undo);
                    case 'duplicate':
                      duplicate();
                    case 'export':
                      export();
                    case 'delete':
                      delete();
                  }
                },
                itemBuilder: (_) => [
                  PopupMenuItem(
                    value: 'undo',
                    enabled: _undo.isNotEmpty,
                    child: const ListTile(dense: true, leading: Icon(Icons.undo), title: Text('Undo')),
                  ),
                  PopupMenuItem(
                    value: 'redo',
                    enabled: _redo.isNotEmpty,
                    child: const ListTile(dense: true, leading: Icon(Icons.redo), title: Text('Redo')),
                  ),
                  const PopupMenuItem(
                    value: 'duplicate',
                    child: ListTile(dense: true, leading: Icon(Icons.copy_all_outlined), title: Text('Duplicate flow')),
                  ),
                  const PopupMenuItem(
                    value: 'export',
                    child: ListTile(dense: true, leading: Icon(Icons.ios_share), title: Text('Export (share the file)')),
                  ),
                  const PopupMenuItem(
                    value: 'delete',
                    child: ListTile(dense: true, leading: Icon(Icons.delete_outline), title: Text('Delete flow')),
                  ),
                ],
              ),
            ],
          ),
        ],
      ),
    );
  }

  void _agentMenu(String agentId) {
    final name = hub.agentNames[agentId] ?? 'the agent';
    final autoFixOff = flow?['autoFix'] == false;
    showActions(
      context,
      title: '🤖 $name',
      actions: [
        PageAction(Icons.edit_note, 'Change it with $name', () => openPublishAgent(context, hub, agentId: agentId, edit: true, onOpenFlow: widget.onOpenFlow)),
        PageAction(Icons.fact_check_outlined, 'Test it with the agent (dry run)', () => openPreview(context, hub, agentId, 'linked', onSaved: widget.onOpenFlow)),
        PageAction(Icons.build_circle_outlined, '${autoFixOff ? 'Turn on' : 'Turn off'}: $name fixes failed runs', () => setAutoFix(autoFixOff)),
        PageAction(Icons.add_box_outlined, 'Write a new flow with the agent', () => openPublishAgent(context, hub, agentId: agentId, edit: false, onOpenFlow: widget.onOpenFlow)),
        PageAction(Icons.open_in_new, 'Open $name', () => Shell.open(context, 'agents', target: agentId)),
      ],
    );
  }

  Widget? _banner(BuildContext context) {
    final rv = runView.value;
    if (rv == null) return null;
    final nx = Nx.of(context);
    final run = asMap(rv['run']);
    final state = str(run['state']);
    final trig = str(asMap(run['trigger'])['type']);
    final what = trig == 'manual'
        ? 'Manual run'
        : trig == 'schedule'
        ? 'Scheduled run'
        : trig == 'dry-run'
        ? 'Dry run (Test): nothing was changed'
        : 'File change run';
    final release = str(run['release']).isNotEmpty ? str(run['release']) : str(asMap(asMap(run['vars'])['release'])['name']);
    return Card(
      color: runColor(context, state).withValues(alpha: 0.08),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 4, 8),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Wrap(
                    spacing: 8,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      RunChip(state, label: state == 'running' ? 'running' : state),
                      Text(
                        '$what · ${when(run['startedAt'])} · ${duration(run['startedAt'], run['endedAt'])}${release.isNotEmpty ? ' · release $release' : ''}',
                        style: TextStyle(color: nx.text2, fontSize: 13),
                      ),
                    ],
                  ),
                  if (str(run['error']).isNotEmpty)
                    Padding(
                      padding: const EdgeInsets.only(top: 4),
                      child: Text(
                        str(run['error']),
                        style: TextStyle(color: nx.bad, fontSize: 13),
                        maxLines: 4,
                        overflow: TextOverflow.ellipsis,
                      ),
                    )
                  else if (truthy(run['handled']))
                    Padding(
                      padding: const EdgeInsets.only(top: 4),
                      child: Text('a failure was handled by a ✗ wire', style: TextStyle(color: nx.muted, fontSize: 13)),
                    ),
                ],
              ),
            ),
            IconButton(
              icon: const Icon(Icons.close, size: 18),
              tooltip: 'Hide the run results',
              onPressed: () {
                _poll?.cancel();
                runView.value = null;
              },
            ),
          ],
        ),
      ),
    );
  }

  Widget _tabs(BuildContext context) {
    final pad = pagePadding(context);
    return Padding(
      padding: EdgeInsets.fromLTRB(pad, 6, pad, 6),
      child: Row(
        children: [
          Expanded(
            child: SegmentedButton<String>(
              segments: [
                ButtonSegment(value: 'nodes', label: Text('Nodes (${nodes.length})'), icon: const Icon(Icons.account_tree_outlined)),
                ButtonSegment(value: 'runs', label: Text('Runs (${runs.length})'), icon: const Icon(Icons.history)),
              ],
              selected: {tab},
              onSelectionChanged: (s) {
                setState(() => tab = s.first);
                if (tab == 'runs') loadRuns();
              },
            ),
          ),
          if (tab == 'runs' && runs.isNotEmpty) IconButton(onPressed: clearRuns, icon: const Icon(Icons.delete_sweep_outlined), tooltip: 'Clear run history'),
        ],
      ),
    );
  }

  Widget _nodeCard(BuildContext context, Map<String, dynamic> n) {
    final nx = Nx.of(context);
    final t = hub.typeOf(n);
    final color = hexColor(str(t['color']), nx.accent);
    final nid = str(n['id']);
    final st = asMap(asMap(asMap(runView.value?['run'])['nodes'])[nid]);
    final state = str(st['state']);
    final trigger = t['group'] == 'trigger';
    final outs = strs(t['outputs']);
    final wires = <Widget>[];
    for (final p in outs) {
      final targets = edges.where((e) => e['from'] == nid && (str(e['port']).isEmpty ? 'success' : str(e['port'])) == p).map((e) => nodeById(str(e['to']))).nonNulls.toList();
      for (final target in targets) {
        wires.add(Badge0('${outs.length > 1 || p != 'success' ? '${portLabels[p] ?? p} ' : ''}→ ${str(target['name'])}', color: portColor(context, p)));
      }
    }
    final disabled = truthy(n['disabled']);
    return Card(
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: () => openNode(nid, tab: state.isNotEmpty && state != 'idle' && truthy(runView.value?['live']) ? 'output' : 'settings'),
        onLongPress: () => nodeActions(n),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 10, 4, 10),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Container(
                width: 42,
                height: 42,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  color: color.withValues(alpha: disabled ? 0.06 : 0.15),
                  borderRadius: BorderRadius.circular(trigger ? 21 : 10),
                  border: Border.all(color: color.withValues(alpha: 0.55)),
                ),
                child: Text(str(t['icon']), style: const TextStyle(fontSize: 19)),
              ),
              const Gap.h(10),
              Expanded(
                child: Opacity(
                  opacity: disabled ? 0.55 : 1,
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        str(n['name']),
                        style: const TextStyle(fontWeight: FontWeight.w600),
                        overflow: TextOverflow.ellipsis,
                      ),
                      Text(
                        '${str(t['label'])}${disabled ? ' · disabled' : ''}',
                        style: TextStyle(color: nx.text2, fontSize: 12.5),
                        overflow: TextOverflow.ellipsis,
                      ),
                      if (state.isNotEmpty && state != 'idle')
                        Padding(
                          padding: const EdgeInsets.only(top: 4),
                          child: Wrap(
                            spacing: 6,
                            crossAxisAlignment: WrapCrossAlignment.center,
                            children: [
                              RunChip(state),
                              if (st['startedAt'] != null) Text(duration(st['startedAt'], st['endedAt']), style: TextStyle(color: nx.muted, fontSize: 12)),
                              if (str(st['error']).isNotEmpty)
                                Text(
                                  str(st['error']),
                                  style: TextStyle(color: nx.bad, fontSize: 12),
                                  maxLines: 2,
                                  overflow: TextOverflow.ellipsis,
                                ),
                            ],
                          ),
                        ),
                      if (wires.isNotEmpty)
                        Padding(
                          padding: const EdgeInsets.only(top: 6),
                          child: Wrap(spacing: 4, runSpacing: 4, children: wires),
                        ),
                    ],
                  ),
                ),
              ),
              IconButton(icon: const Icon(Icons.more_vert), tooltip: 'Node actions', onPressed: () => nodeActions(n)),
            ],
          ),
        ),
      ),
    );
  }

  Widget _tips(BuildContext context) {
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    return Padding(
      padding: EdgeInsets.fromLTRB(pad, 8, pad, 8),
      child: Text(
        'Tap a node to edit it; long press for its actions. A failed node follows its red ✗ wire, e.g. to a Rollback; without one the run stops. Settings can use variables like {{release.path}}.',
        style: TextStyle(color: nx.muted, fontSize: 12.5),
      ),
    );
  }

  Widget _runRow(BuildContext context, Map<String, dynamic> r) {
    final nx = Nx.of(context);
    final state = str(r['state']);
    final trig = asMap(r['trigger']);
    final files = asList(trig['files']).length;
    final err = str(r['error']).isNotEmpty
        ? str(r['error'])
        : truthy(r['handled'])
        ? 'handled by a ✗ wire'
        : '';
    final selected = runView.value?['id'] == r['id'];
    return Card(
      color: selected ? nx.accentSoft : null,
      child: ListTile(
        onTap: () {
          showRun(str(r['id']));
          setState(() => tab = 'nodes');
        },
        title: Wrap(
          spacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            RunChip(state, label: state),
            Text(when(r['startedAt']), style: const TextStyle(fontFamily: mono, fontSize: 13)),
          ],
        ),
        subtitle: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              [
                str(trig['type']) + (files > 0 ? ' ($files files)' : ''),
                duration(r['startedAt'], r['endedAt']),
                if (str(r['release']).isNotEmpty) 'release ${str(r['release'])}',
              ].where((x) => x.isNotEmpty).join(' · '),
              style: TextStyle(color: nx.text2, fontSize: 12.5),
            ),
            if (err.isNotEmpty)
              Text(
                err,
                style: TextStyle(color: str(r['error']).isNotEmpty ? nx.bad : nx.muted, fontSize: 12.5),
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
          ],
        ),
      ),
    );
  }
}
