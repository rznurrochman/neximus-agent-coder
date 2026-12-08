// The Publish menu (web/js/publish.js, publish-agent.js): flows of nodes. Triggers start a flow, deploy and action
// nodes run one after another along the wires, ✓ / ✗ outputs pick the next node. On the phone the desktop's canvas
// is a list of the nodes in reading order with their wires; a node opens its settings, output and wires.
// Live state from /ws/events "publish"; API: src/server/api_publish.rs (/api/publish/...).
import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../proxy/common.dart';
import 'publish_agent.dart';
import 'publish_flow.dart';
import 'publish_import.dart';
import 'publish_model.dart';

class PublishPage extends StatefulWidget {
  const PublishPage({super.key});

  @override
  State<PublishPage> createState() => _PublishPageState();
}

class _PublishPageState extends State<PublishPage> {
  final hub = PublishHub(AppState.instance);
  String _query = '';
  void Function(String id)? _open;
  String? _selected;
  int _generation = 0;

  @override
  void initState() {
    super.initState();
    hub.onToast = (text, bad) {
      if (mounted) toast(context, text, error: bad);
    };
    hub.onReady = _ready;
  }

  @override
  void dispose() {
    hub.dispose();
    super.dispose();
  }

  void _ready(String agentId) {
    if (!mounted) return;
    if (hub.watching.contains(agentId) && !hub.previewOpen && TickerMode.valuesOf(context).enabled) {
      hub.watching.remove(agentId);
      openPreview(context, hub, agentId, 'ready', onSaved: openFlow);
    } else {
      toast(context, '${hub.agentNames[agentId] ?? 'The agent'} wrote its flow: Review it in Publish');
    }
  }

  /// Shows a flow (beside the list on a tablet, as a page on a phone).
  void openFlow(String id) {
    setState(() => _selected = id);
    _open?.call(id);
  }

  void _closed(String id) {
    if (!mounted) return;
    setState(() {
      if (_selected == id) _selected = null;
      _generation++;
    });
  }

  Future<void> createFlow() async {
    final name = await prompt(context, 'New flow', initial: 'Publish my app', hint: 'Name', ok: 'Create');
    if (name == null || name.trim().isEmpty || !mounted) return;
    try {
      final created = asMap(await hub.api.post('/api/publish/flows', {'name': name.trim()}));
      await hub.refreshState();
      final first = asMaps(created['nodes']).firstOrNull;
      if (first != null) hub.paletteAfter[str(created['id'])] = str(first['id']);
      openFlow(str(created['id']));
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: 'Publish',
      actions: [
        PageAction(Icons.add, 'New flow', createFlow, primary: true),
        PageAction(Icons.smart_toy_outlined, 'With an agent', () => openPublishAgent(context, hub, onOpenFlow: openFlow)),
        PageAction(Icons.file_download_outlined, 'Import', () => openImport(context, hub, onOpenFlow: openFlow)),
        PageAction(Icons.refresh, 'Refresh', hub.refreshState),
      ],
      body: ListenableBuilder(
        listenable: hub,
        builder: (context, _) => ListDetail<String>(
          key: ValueKey(_generation),
          selected: _selected,
          listWidth: 380,
          detailTitle: (id) => str(hub.summaryOf(id)?['name']).isEmpty ? 'Flow' : str(hub.summaryOf(id)?['name']),
          empty: const EmptyState(icon: Icons.rocket_launch_outlined, title: 'Pick a flow', message: 'Or make a new one: + New flow, Import, or With an agent.'),
          list: (context, open) {
            _open = (id) {
              open(id);
            };
            return _list(context, (id) {
              setState(() => _selected = id);
              open(id);
            });
          },
          detail: (context, id) => FlowEditor(key: ValueKey(id), hub: hub, flowId: id, onClosed: () => _closed(id), onOpenFlow: openFlow),
        ),
      ),
    );
  }

  Widget _list(BuildContext context, void Function(String id) open) {
    final nx = Nx.of(context);
    final terms = _query.toLowerCase().split(RegExp(r'\s+')).where((t) => t.isNotEmpty);
    final flows = hub.flows.where((f) => terms.every((t) => str(f['name']).toLowerCase().contains(t))).toList()..sort((a, b) => str(a['name']).toLowerCase().compareTo(str(b['name']).toLowerCase()));
    final strip = AgentStrip(hub: hub, onOpenFlow: openFlow);
    final pad = pagePadding(context);
    final headers = <Widget>[
      strip,
      if (hub.typesError != null)
        Padding(
          padding: EdgeInsets.all(pad),
          child: Text('Publish: ${hub.typesError}', style: TextStyle(color: nx.bad)),
        ),
      Padding(
        padding: EdgeInsets.fromLTRB(pad, 10, pad, 6),
        child: SearchField(onChanged: (v) => setState(() => _query = v), hint: 'Search flows'),
      ),
      if (hub.running.isNotEmpty)
        Padding(
          padding: EdgeInsets.fromLTRB(pad, 0, pad, 4),
          child: Text('${hub.running.length} flow${hub.running.length > 1 ? 's' : ''} running', style: TextStyle(color: nx.accent2, fontSize: 13)),
        ),
    ];
    if (hub.flows.isEmpty) {
      return RefreshIndicator(
        onRefresh: hub.refreshState,
        child: ListView(
          children: [
            ...headers,
            const Gap(40),
            EmptyState(
              icon: Icons.rocket_launch_outlined,
              title: 'No flows yet',
              message: 'Build your first publish pipeline, import a flow file, or let an agent write one for its project.',
              action: Wrap(
                spacing: 8,
                runSpacing: 8,
                alignment: WrapAlignment.center,
                children: [
                  FilledButton.icon(onPressed: createFlow, icon: const Icon(Icons.add), label: const Text('New flow')),
                  OutlinedButton(
                    onPressed: () => openImport(context, hub, onOpenFlow: openFlow),
                    child: const Text('Import'),
                  ),
                  OutlinedButton(
                    onPressed: () => openPublishAgent(context, hub, onOpenFlow: openFlow),
                    child: const Text('With an agent'),
                  ),
                ],
              ),
            ),
          ],
        ),
      );
    }
    return RefreshIndicator(
      onRefresh: hub.refreshState,
      child: ListView.builder(
        padding: const EdgeInsets.only(bottom: 24),
        itemCount: headers.length + flows.length,
        itemBuilder: (context, i) => i < headers.length ? headers[i] : _card(context, flows[i - headers.length], open),
      ),
    );
  }

  Widget _card(BuildContext context, Map<String, dynamic> f, void Function(String) open) {
    final nx = Nx.of(context);
    final running = f['running'] == null ? null : asMap(f['running']);
    final run = running ?? (f['lastRun'] == null ? null : asMap(f['lastRun']));
    final state = str(run?['state']);
    final label = running != null
        ? 'running · ${duration(running['startedAt'])}'
        : run != null
        ? '$state · ${ago0(run['endedAt'] ?? run['startedAt'])}'
        : 'never run';
    final active = truthy(f['active']);
    final triggers = strs(f['triggers']);
    final selected = f['id'] == _selected;
    return Card(
      color: selected ? nx.accentSoft : null,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: () => open(str(f['id'])),
        child: Padding(
          padding: const EdgeInsets.all(12),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Container(
                    width: 10,
                    height: 10,
                    decoration: BoxDecoration(color: active ? const Color(0xFFF97316) : nx.muted, shape: BoxShape.circle),
                  ),
                  const Gap.h(8),
                  Expanded(
                    child: Text(
                      str(f['name']),
                      style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15),
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  StatusChip(active ? 'active' : 'inactive', color: active ? nx.good : nx.muted),
                ],
              ),
              const Gap(6),
              Wrap(
                spacing: 10,
                runSpacing: 4,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text(triggers.isEmpty ? 'no trigger' : triggers.map((t) => triggerIcons[t] ?? '•').join(' '), style: TextStyle(color: triggers.isEmpty ? nx.muted : nx.text2)),
                  Text('${str(f['nodeCount'])} node${f['nodeCount'] == 1 ? '' : 's'}', style: TextStyle(color: nx.muted, fontSize: 13)),
                  if (f['agentId'] != null) Text('🤖 ${hub.agentNames[str(f['agentId'])] ?? 'Agent'}', style: TextStyle(color: nx.text2, fontSize: 13)),
                  Text(label, style: TextStyle(color: run == null ? nx.muted : runColor(context, state), fontSize: 13)),
                ],
              ),
              if (str(f['watchError']).isNotEmpty)
                Padding(
                  padding: const EdgeInsets.only(top: 4),
                  child: Text(str(f['watchError']), style: TextStyle(color: nx.bad, fontSize: 12.5)),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
