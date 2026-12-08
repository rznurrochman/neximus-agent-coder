// What the Publish screens share (web/js/publish.js, publish-agent.js): the node types (/api/publish/meta), the live
// publish state (/ws/events "publish": flows, runs in progress, what the agents do, Notify notices), the SSH
// servers, the agents' names, and small helpers (colours, the node order of a flow, the palette).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/theme.dart';
import '../proxy/common.dart';

const groups = {'trigger': 'Triggers', 'deploy': 'Deploy', 'action': 'Actions', 'logic': 'Logic'};
const portLabels = {'success': '✓', 'error': '✗', 'true': 'true', 'false': 'false'};
const stateLabels = {'running': 'running', 'success': 'succeeded', 'failed': 'failed', 'cancelled': 'cancelled', 'skipped': 'skipped', 'idle': 'not run'};
const cronPresets = [
  ('*/5 * * * *', 'Every 5 minutes'),
  ('*/15 * * * *', 'Every 15 minutes'),
  ('0 * * * *', 'Every hour'),
  ('0 2 * * *', 'Every day at 02:00'),
  ('0 2 * * 1-5', 'Weekdays at 02:00'),
  ('0 3 * * 0', 'Sundays at 03:00'),
];
const triggerIcons = {'trigger.manual': '▶', 'trigger.schedule': '⏱', 'trigger.watch': '👁'};

/// Canvas sizes of the desktop / web editor (new nodes are placed for it).
const nodeW = 210.0, nodeH = 66.0, grid = 10.0;

Color hexColor(String hex, Color fallback) {
  final h = hex.replaceFirst('#', '');
  final v = int.tryParse(h.length == 6 ? 'FF$h' : h, radix: 16);
  return v == null ? fallback : Color(v);
}

Color runColor(BuildContext context, String state) {
  final nx = Nx.of(context);
  return switch (state) {
    'running' => nx.accent2,
    'success' => nx.good,
    'failed' => nx.bad,
    'skipped' => nx.muted,
    _ => nx.muted,
  };
}

Color portColor(BuildContext context, String port) {
  final nx = Nx.of(context);
  return switch (port) {
    'success' || 'true' => nx.good,
    'error' => nx.bad,
    'false' => nx.warn,
    _ => nx.muted,
  };
}

String ago0(Object? ms) {
  final t = asInt(ms);
  if (t == null || t == 0) return '';
  final s = (DateTime.now().millisecondsSinceEpoch - t) / 1000;
  if (s < 60) return 'just now';
  if (s < 3600) return '${(s / 60).floor()} min ago';
  if (s < 86400) return '${(s / 3600).floor()} h ago';
  return '${(s / 86400).floor()} days ago';
}

/// The live publish state, the node types, the servers and the agents, for every Publish screen.
class PublishHub extends ChangeNotifier {
  PublishHub(this.app) {
    _pub = app.events.watch('publish')..addListener(_onEvent);
    _servers = app.events.watch('servers')..addListener(notifyListeners);
    if (_pub.value != null) _set(_pub.value);
    _load();
    // a server whose /ws/events does not answer: the state is asked for while the menu is shown
    _poll = Timer.periodic(const Duration(seconds: 3), (_) {
      if (app.foreground && !app.events.connected.value && visible) refreshState();
    });
  }

  final AppState app;
  late final ValueNotifier<dynamic> _pub, _servers;
  Timer? _poll;
  bool visible = true;
  Map<String, Map<String, dynamic>> types = {};
  String? typesError;
  Map<String, dynamic> state = {'flows': [], 'running': [], 'agents': {}, 'notices': []};
  Map<String, String> agentNames = {};
  Map<String, dynamic> _work = {};
  final Set<String> _noticesSeen = {};
  final int _since = DateTime.now().millisecondsSinceEpoch;
  bool previewOpen = false;

  /// the agents whose result opens the preview by itself once it is written (asked from this app)
  final Set<String> watching = {};

  /// a new flow opens the palette after its first node
  final Map<String, String> paletteAfter = {};

  /// a toast for the page (text, bad)
  void Function(String text, bool bad)? onToast;

  /// an agent's flow is ready (open the preview when watched)
  void Function(String agentId)? onReady;

  Api get api => app.api!;

  Future<void> _load() async {
    try {
      types = {for (final e in asMap(asMap(await api.get('/api/publish/meta'))['nodeTypes']).entries) e.key: asMap(e.value)};
      typesError = null;
    } catch (e) {
      typesError = '$e';
    }
    if (_pub.value == null) await refreshState();
    await loadAgentNames();
    notifyListeners();
  }

  Future<List<Map<String, dynamic>>> loadAgentNames() async {
    final list = await loadAgents(api);
    agentNames = {for (final a in list) str(a['id']): str(a['name'])};
    return list;
  }

  Future<void> refreshState() async {
    try {
      _set(await api.get('/api/publish/state'));
    } catch (_) {}
  }

  void _onEvent() => _set(_pub.value);

  void _set(dynamic next) {
    final m = asMap(next);
    state = {'flows': asList(m['flows']), 'running': asList(m['running']), 'agents': asMap(m['agents']), 'notices': asList(m['notices'])};
    _agentWork(asMap(m['agents']));
    for (final n in asMaps(m['notices'])) {
      if (!_noticesSeen.add(str(n['id']))) continue;
      if ((asInt(n['at']) ?? 0) < _since) continue;
      onToast?.call('${str(n['title'])}${str(n['message']).isNotEmpty ? ': ${str(n['message'])}' : ''}', false);
    }
    notifyListeners();
  }

  void _agentWork(Map<String, dynamic> work) {
    final before = _work;
    _work = work;
    if (work.keys.any((id) => !agentNames.containsKey(id))) loadAgentNames().then((_) => notifyListeners());
    for (final e in work.entries) {
      final w = asMap(e.value);
      final was = asMap(before[e.key]);
      if (w['state'] == 'ready' && was['state'] != 'ready') onReady?.call(e.key);
      if (str(w['note']).isNotEmpty && w['note'] != was['note']) onToast?.call('${agentNames[e.key] ?? 'Agent'}: ${str(w['note'])}', truthy(w['bad']));
    }
  }

  List<Map<String, dynamic>> get flows => asMaps(state['flows']);
  List<Map<String, dynamic>> get running => asMaps(state['running']);
  Map<String, dynamic> get agentWork => asMap(state['agents']);
  Map<String, dynamic>? summaryOf(String id) => flows.where((f) => f['id'] == id).firstOrNull;
  Map<String, dynamic>? liveRunOf(String id) => running.where((r) => r['flowId'] == id).firstOrNull;

  List<Map<String, dynamic>> get servers => asMaps(_servers.value);
  List<Map<String, dynamic>> get sshServers => servers.where((s) => (s['protocol'] ?? 'ssh') == 'ssh').toList();

  Map<String, dynamic> typeOf(Map<String, dynamic>? node) =>
      types[str(node?['type'])] ??
      {
        'label': str(node?['type']),
        'outputs': ['success'],
        'fields': [],
        'color': '#94a3b8',
        'icon': '?',
        'group': '',
      };

  /// The node types of a group, in the desktop's order.
  List<MapEntry<String, Map<String, dynamic>>> typesOf(String group) =>
      types.entries.where((e) => e.value['group'] == group).toList()..sort((a, b) => (asInt(a.value['order']) ?? 0).compareTo(asInt(b.value['order']) ?? 0));

  @override
  void dispose() {
    _poll?.cancel();
    _pub.removeListener(_onEvent);
    _servers.removeListener(notifyListeners);
    super.dispose();
  }
}

/// The nodes of a flow in reading order: from the triggers along the wires (outputs in order), then the rest by
/// place on the canvas.
List<Map<String, dynamic>> nodeOrder(PublishHub hub, Map<String, dynamic> flow) {
  final nodes = asMaps(flow['nodes']);
  final edges = asMaps(flow['edges']);
  final byId = {for (final n in nodes) str(n['id']): n};
  int pos(Map<String, dynamic> a, Map<String, dynamic> b) {
    final y = (asInt(a['y']) ?? 0).compareTo(asInt(b['y']) ?? 0);
    return y != 0 ? y : (asInt(a['x']) ?? 0).compareTo(asInt(b['x']) ?? 0);
  }

  final out = <Map<String, dynamic>>[];
  final seen = <String>{};
  void walk(List<Map<String, dynamic>> start) {
    final queue = [...start];
    while (queue.isNotEmpty) {
      final n = queue.removeAt(0);
      if (!seen.add(str(n['id']))) continue;
      out.add(n);
      for (final port in strs(hub.typeOf(n)['outputs'])) {
        final next = [for (final e in edges.where((e) => e['from'] == n['id'] && (str(e['port']).isEmpty ? 'success' : str(e['port'])) == port)) ?byId[str(e['to'])]]..sort(pos);
        queue.addAll(next);
      }
    }
  }

  walk(nodes.where((n) => hub.typeOf(n)['group'] == 'trigger').toList()..sort(pos));
  final rest = nodes.where((n) => !seen.contains(str(n['id']))).toList()
    ..sort((a, b) {
      final x = (asInt(a['x']) ?? 0).compareTo(asInt(b['x']) ?? 0);
      return x != 0 ? x : (asInt(a['y']) ?? 0).compareTo(asInt(b['y']) ?? 0);
    });
  for (final n in rest) {
    walk([n]);
  }
  return out;
}

/// The node-type palette (a sheet with search, grouped); resolves with the chosen type key.
Future<String?> pickNodeType(BuildContext context, PublishHub hub, {bool noTriggers = false}) {
  return showModalBottomSheet<String>(
    context: context,
    isScrollControlled: true,
    useSafeArea: true,
    showDragHandle: true,
    builder: (ctx) => _Palette(hub: hub, noTriggers: noTriggers),
  );
}

class _Palette extends StatefulWidget {
  const _Palette({required this.hub, required this.noTriggers});
  final PublishHub hub;
  final bool noTriggers;
  @override
  State<_Palette> createState() => _PaletteState();
}

class _PaletteState extends State<_Palette> {
  String _q = '';

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final q = _q.trim().toLowerCase();
    final items = <Widget>[];
    for (final g in groups.entries) {
      // a wire can't end in a trigger
      if (widget.noTriggers && g.key == 'trigger') continue;
      final list = widget.hub.typesOf(g.key).where((e) => q.isEmpty || '${str(e.value['label'])} ${str(e.value['description'])} ${e.key}'.toLowerCase().contains(q)).toList();
      if (list.isEmpty) continue;
      items.add(
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
          child: Text(
            g.value,
            style: TextStyle(color: nx.muted, fontWeight: FontWeight.w600),
          ),
        ),
      );
      for (final e in list) {
        final c = hexColor(str(e.value['color']), nx.accent);
        items.add(
          ListTile(
            leading: Container(
              width: 40,
              height: 40,
              alignment: Alignment.center,
              decoration: BoxDecoration(
                color: c.withValues(alpha: 0.15),
                borderRadius: BorderRadius.circular(10),
                border: Border.all(color: c.withValues(alpha: 0.5)),
              ),
              child: Text(str(e.value['icon']), style: const TextStyle(fontSize: 18)),
            ),
            title: Text(str(e.value['label'])),
            subtitle: Text(str(e.value['description']), maxLines: 2, overflow: TextOverflow.ellipsis),
            onTap: () => Navigator.pop(context, e.key),
          ),
        );
      }
    }
    return SizedBox(
      height: MediaQuery.sizeOf(context).height * 0.8,
      child: Column(
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
            child: TextField(
              autofocus: false,
              decoration: const InputDecoration(prefixIcon: Icon(Icons.search, size: 20), hintText: 'Search nodes'),
              onChanged: (v) => setState(() => _q = v),
            ),
          ),
          Expanded(
            child: items.isEmpty
                ? Center(
                    child: Text('No node matches.', style: TextStyle(color: nx.muted)),
                  )
                : ListView(children: items),
          ),
        ],
      ),
    );
  }
}

/// A run's state as a small coloured label.
class RunChip extends StatelessWidget {
  const RunChip(this.state, {super.key, this.label});
  final String state;
  final String? label;
  @override
  Widget build(BuildContext context) {
    final c = runColor(context, state);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
      decoration: BoxDecoration(
        color: c.withValues(alpha: 0.14),
        borderRadius: BorderRadius.circular(20),
        border: Border.all(color: c.withValues(alpha: 0.4)),
      ),
      child: Text(
        label ?? (stateLabels[state] ?? state),
        style: TextStyle(fontSize: 11.5, color: c, fontWeight: FontWeight.w500),
      ),
    );
  }
}
