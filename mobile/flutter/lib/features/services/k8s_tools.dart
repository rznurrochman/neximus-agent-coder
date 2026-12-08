// The Kubernetes sub-tabs besides Cluster and Helm (web/js/k8s.js): YAML (edit, diff, dry run, apply; or a file /
// folder / kustomization of the server), Logs (streamed by /ws/k8s/logs), Terminal (shells in pods, /ws/k8s/term),
// Port-forwards (on 127.0.0.1 of the server) and Metrics (kubectl top).
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'k8s_model.dart';
import 'linux_api.dart';
import 'ui_bits.dart';

// ---------------------------------------------------------------- YAML

class K8sYamlView extends StatelessWidget {
  const K8sYamlView({super.key, required this.m});
  final K8sModel m;

  Future<void> _run(BuildContext context, String mode, {bool disk = false}) async {
    if (mode == 'apply') {
      final what = disk ? (m.yPath.text.isEmpty ? 'the path' : m.yPath.text) : 'the editor';
      if (!await confirm(context, 'Apply', message: 'Apply $what to the cluster of context ${m.ctx}?', ok: 'Apply')) return;
    }
    final ok = await m.yamlRun(mode, fromDisk: disk);
    if (ok && mode == 'apply' && context.mounted) toast(context, 'Applied');
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListView(
      padding: EdgeInsets.fromLTRB(pagePadding(context), 10, pagePadding(context), 24 + MediaQuery.viewInsetsOf(context).bottom),
      children: [
        Text(m.yTitle, style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15)),
        const Gap(8),
        Wrap(spacing: 8, runSpacing: 8, children: [
          OutlinedButton.icon(
            onPressed: () => m.yOrigin != null ? m.loadYaml(m.yOrigin!) : toast(context, 'This manifest did not come from the cluster.', error: true),
            icon: const Icon(Icons.refresh, size: 18),
            label: const Text('Reload'),
          ),
          OutlinedButton.icon(onPressed: () => _run(context, 'diff'), icon: const Icon(Icons.difference_outlined, size: 18), label: const Text('Diff')),
          OutlinedButton.icon(onPressed: () => _run(context, 'dry'), icon: const Icon(Icons.fact_check_outlined, size: 18), label: const Text('Dry run')),
          FilledButton.icon(onPressed: () => _run(context, 'apply'), icon: const Icon(Icons.cloud_upload_outlined, size: 18), label: const Text('Apply')),
          OutlinedButton.icon(onPressed: m.newYaml, icon: const Icon(Icons.note_add_outlined, size: 18), label: const Text('New')),
        ]),
        const Gap(10),
        TextField(
          controller: m.yaml,
          minLines: 12,
          maxLines: 30,
          autocorrect: false,
          enableSuggestions: false,
          keyboardType: TextInputType.multiline,
          style: const TextStyle(fontFamily: mono, fontSize: 12.5),
          decoration: const InputDecoration(alignLabelWithHint: true, labelText: 'YAML'),
        ),
        const Gap(8),
        Card(
          margin: EdgeInsets.zero,
          child: ExpansionTile(
            shape: const Border(),
            title: const Text('From the server\'s disk', style: TextStyle(fontSize: 14)),
            subtitle: Text('A file, a folder, or a kustomization', style: TextStyle(color: nx.muted, fontSize: 12)),
            childrenPadding: const EdgeInsets.fromLTRB(12, 0, 12, 12),
            children: [
              TextField(controller: m.yPath, autocorrect: false, decoration: const InputDecoration(labelText: 'A manifest file, a folder, or a kustomization folder (on the server)')),
              const Gap(6),
              Wrap(spacing: 8, children: [
                FilterChip(label: const Text('Kustomize (-k)'), selected: m.yKustomize, onSelected: (v) {
                  m.yKustomize = v;
                  m.changed();
                }),
                FilterChip(label: const Text('Subfolders (-R)'), selected: m.yRecursive, onSelected: (v) {
                  m.yRecursive = v;
                  m.changed();
                }),
              ]),
              const Gap(6),
              Wrap(spacing: 8, runSpacing: 8, children: [
                OutlinedButton(onPressed: () => _run(context, 'diff', disk: true), child: const Text('Diff')),
                OutlinedButton(onPressed: () => _run(context, 'dry', disk: true), child: const Text('Dry run')),
                FilledButton(onPressed: () => _run(context, 'apply', disk: true), child: const Text('Apply')),
              ]),
            ],
          ),
        ),
        const Gap(12),
        Text(m.yOutTitle, style: const TextStyle(fontWeight: FontWeight.w600)),
        const Gap(6),
        MonoBlock(m.yOut.isEmpty ? '–' : m.yOut, maxHeight: 420),
      ],
    );
  }
}

// ---------------------------------------------------------------- logs

class K8sLogsView extends StatefulWidget {
  const K8sLogsView({super.key, required this.m});
  final K8sModel m;
  @override
  State<K8sLogsView> createState() => _K8sLogsViewState();
}

class _K8sLogsViewState extends State<K8sLogsView> {
  final scroll = ScrollController();
  int _seen = -1;
  bool _atEnd = true;

  K8sModel get m => widget.m;

  @override
  void initState() {
    super.initState();
    scroll.addListener(() {
      if (scroll.hasClients) _atEnd = scroll.position.pixels >= scroll.position.maxScrollExtent - 40;
    });
  }

  @override
  void dispose() {
    scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final pod = m.logPod;
    final containers = strList(pod?['containers']);
    final q = m.logQuery.toLowerCase();
    final lines = q.isEmpty ? m.logLines : m.logLines.where((l) => l.toLowerCase().contains(q)).toList();
    var status = q.isNotEmpty ? '${lines.length} of ${m.logLines.length} lines match' : '${m.logLines.length} lines';
    if (m.logEnded.isNotEmpty) {
      status += m.logEnded == 'ended' ? ' · ended' : ' · ${m.logEnded}';
    } else if (m.logLive && m.logFollow) {
      status += ' · following';
    }
    if (m.logVersion != _seen) {
      _seen = m.logVersion;
      if (_atEnd) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (scroll.hasClients) scroll.jumpTo(scroll.position.maxScrollExtent);
        });
      }
    }
    if (pod == null) {
      return const EmptyState(icon: Icons.subject, title: 'No pod chosen', message: 'Open a pod in the Cluster tab and tap Logs.');
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
        child: Text('${'${pod['namespace']}'.isNotEmpty ? '${pod['namespace']}/' : ''}${pod['name']}', style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
      ),
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 6, 12, 0),
        child: Wrap(spacing: 6, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
          if (containers.length > 1)
            SizedBox(width: 200, child: Pick<String>(label: 'Container', value: m.logContainer, items: [for (final c in containers) (c, c)], onChanged: (v) {
              m.logContainer = v;
              m.startLogs();
            })),
          FilterChip(label: const Text('Follow'), selected: m.logFollow, onSelected: (v) {
            m.logFollow = v;
            m.changed();
          }),
          FilterChip(label: const Text('Previous'), selected: m.logPrevious, onSelected: (v) {
            m.logPrevious = v;
            m.changed();
          }),
          FilterChip(label: const Text('Timestamps'), selected: m.logTimestamps, onSelected: (v) {
            m.logTimestamps = v;
            m.changed();
          }),
          SizedBox(width: 90, child: TextField(controller: m.logTail, keyboardType: TextInputType.number, decoration: const InputDecoration(labelText: 'tail'))),
          FilledButton.icon(onPressed: m.startLogs, icon: const Icon(Icons.play_arrow, size: 18), label: const Text('Load')),
          OutlinedButton.icon(
            onPressed: m.logLive
                ? () {
                    m.stopLogs();
                    if (m.logEnded.isEmpty) m.logEnded = 'stopped';
                    m.changed();
                  }
                : null,
            icon: const Icon(Icons.stop, size: 18),
            label: const Text('Stop'),
          ),
        ]),
      ),
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
        child: Row(children: [
          Expanded(child: SearchField(hint: 'Only the lines that contain…', onChanged: (v) {
            m.logQuery = v;
            m.changed();
          })),
          IconButton(tooltip: 'Copy', icon: const Icon(Icons.copy), onPressed: () => copyText(context, lines.join('\n'))),
          IconButton(tooltip: 'Clear', icon: const Icon(Icons.clear_all), onPressed: () {
            m.logLines.clear();
            m.changed();
          }),
        ]),
      ),
      Padding(padding: const EdgeInsets.fromLTRB(14, 0, 14, 4), child: Text(status, style: TextStyle(color: nx.muted, fontSize: 12))),
      Expanded(
        child: Container(
          margin: const EdgeInsets.fromLTRB(8, 0, 8, 8),
          decoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
          child: SelectionArea(
            child: ListView.builder(
              controller: scroll,
              padding: const EdgeInsets.all(8),
              itemCount: lines.length,
              itemBuilder: (_, i) => Text(lines[i], style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.text, height: 1.3)),
            ),
          ),
        ),
      ),
    ]);
  }
}

// ---------------------------------------------------------------- shells

class K8sTermView extends StatefulWidget {
  const K8sTermView({super.key, required this.m});
  final K8sModel m;
  @override
  State<K8sTermView> createState() => _K8sTermViewState();
}

class _K8sTermViewState extends State<K8sTermView> {
  K8sModel get m => widget.m;

  @override
  void initState() {
    super.initState();
    m.loadShells();
  }

  @override
  Widget build(BuildContext context) {
    final active = m.activeShell;
    return Column(children: [
      if (m.shells.isNotEmpty)
        SizedBox(
          height: 50,
          child: ChipsRow(padding: const EdgeInsets.fromLTRB(12, 6, 12, 6), children: [
            for (final s in m.shells)
              InputChip(
                label: Text('${s['title']}${s['live'] == true ? '' : ' (ended)'}'),
                selected: s['id'] == active,
                tooltip: '${s['command']}',
                onPressed: () {
                  m.activeShell = '${s['id']}';
                  m.changed();
                },
                onDeleted: () async {
                  if (s['live'] == true && !await confirm(context, 'Close this shell?', message: 'Closing ends the shell in the pod.', ok: 'Close', danger: true)) return;
                  m.closeShell('${s['id']}');
                },
                deleteButtonTooltipMessage: 'Close: ends the shell',
              ),
          ]),
        ),
      Expanded(
        child: active == null
            ? const EmptyState(
                icon: Icons.terminal,
                title: 'No shell open',
                message: 'Open a pod in the Cluster tab and tap Shell: a shell (bash, else sh) opens in its container here. Shells keep running when you switch pages; closing a tab ends its shell.',
              )
            : ServerTerminal(key: ValueKey(active), path: '/ws/k8s/term', query: {'id': active}, onExit: (_) => m.loadShells()),
      ),
    ]);
  }
}

// ---------------------------------------------------------------- port-forwards

class K8sForwardsView extends StatefulWidget {
  const K8sForwardsView({super.key, required this.m});
  final K8sModel m;
  @override
  State<K8sForwardsView> createState() => _K8sForwardsViewState();
}

class _K8sForwardsViewState extends State<K8sForwardsView> {
  K8sModel get m => widget.m;
  List<Map<String, dynamic>> forwards = [];
  List<Map<String, dynamic>> targets = [];
  int target = 0;
  final remote = TextEditingController(), local = TextEditingController();
  late final VisibleTicker _t = VisibleTicker(const Duration(seconds: 2), _loadForwards);

  @override
  void initState() {
    super.initState();
    _loadTargets();
    _loadForwards();
    _t.start(() => context, () => mounted);
  }

  @override
  void dispose() {
    _t.stop();
    remote.dispose();
    local.dispose();
    super.dispose();
  }

  Future<void> _loadForwards() async {
    try {
      final f = mapList(asMap(await m.api.get('/api/k8s/forwards'))['forwards']);
      if (mounted) setState(() => forwards = f);
    } catch (_) {}
  }

  Future<void> _loadTargets() async {
    if (!m.ready) return;
    try {
      targets = mapList(asMap(await m.api.get('/api/k8s/forward-targets', query: m.q()))['targets']);
    } catch (e) {
      targets = [];
      if (mounted) toast(context, '$e', error: true);
    }
    target = 0;
    remote.text = targets.isNotEmpty ? '${(targets.first['ports'] as List? ?? const []).firstOrNull ?? ''}' : '';
    if (mounted) setState(() {});
  }

  Future<void> _start() async {
    final tg = targets.elementAtOrNull(target);
    if (tg == null) return toast(context, 'Pick a service or a pod first (↻ loads the list again).', error: true);
    final msg = await run(context, () => m.startForward('${tg['kind']}/${tg['name']}', '${tg['namespace'] ?? ''}', remote.text.trim(), local.text.trim().isEmpty ? null : local.text.trim()));
    if (msg != null && mounted) {
      toast(context, msg);
      _loadForwards();
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return RefreshIndicator(
      onRefresh: () async {
        await _loadTargets();
        await _loadForwards();
      },
      child: ListView(
        padding: EdgeInsets.all(pagePadding(context)),
        children: [
          Section(
            title: 'New port-forward',
            trailing: IconButton(tooltip: 'Load the services and pods again', icon: const Icon(Icons.refresh), onPressed: _loadTargets),
            children: [
              Pick<int>(
                label: 'A service or a running pod',
                value: targets.isEmpty ? -1 : target,
                items: targets.isEmpty ? [(-1, '(no service or running pod)')] : [for (var i = 0; i < targets.length; i++) (i, '${targets[i]['label']}')],
                onChanged: targets.isEmpty
                    ? null
                    : (v) => setState(() {
                          target = v;
                          remote.text = '${(targets[v]['ports'] as List? ?? const []).firstOrNull ?? ''}';
                        }),
              ),
              const Gap(8),
              Row(children: [
                Expanded(child: TextField(controller: remote, keyboardType: TextInputType.number, decoration: const InputDecoration(labelText: 'Port in the cluster'))),
                const SizedBox(width: 8),
                Expanded(child: TextField(controller: local, keyboardType: TextInputType.number, decoration: const InputDecoration(labelText: 'Local port (empty: same)'))),
              ]),
              const Gap(10),
              Align(alignment: Alignment.centerRight, child: FilledButton.icon(onPressed: _start, icon: const Icon(Icons.play_arrow), label: const Text('Start'))),
            ],
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 6),
            child: Text('Forwards listen on 127.0.0.1 of the Neximus server (for its agents and tools), not on this phone, and stop when Neximus quits.', style: TextStyle(color: nx.muted, fontSize: 12.5)),
          ),
          if (forwards.isEmpty) const Padding(padding: EdgeInsets.all(20), child: Center(child: Text('No port-forward running.'))),
          for (final f in forwards)
            Card(
              child: ListTile(
                title: Text('127.0.0.1:${f['local']} → ${f['target']}:${f['remote']}', style: const TextStyle(fontFamily: mono, fontSize: 13)),
                subtitle: Text(
                  '${f['namespace'] ?? ''}  ·  ${f['ended'] ?? (f['ready'] == true ? 'forwarding' : 'starting…')}${f['log'] is List && (f['log'] as List).isNotEmpty ? '\n${(f['log'] as List).last}' : ''}',
                  style: TextStyle(color: f['ended'] != null ? nx.bad : (f['ready'] == true ? nx.good : nx.muted)),
                ),
                trailing: TextButton(
                  style: f['ended'] == null ? TextButton.styleFrom(foregroundColor: nx.bad) : null,
                  onPressed: () async {
                    await run(context, () => m.api.delete('/api/k8s/forwards/${f['id']}'));
                    _loadForwards();
                  },
                  child: Text(f['ended'] != null ? 'Remove' : 'Stop'),
                ),
              ),
            ),
        ],
      ),
    );
  }
}

// ---------------------------------------------------------------- metrics

class K8sMetricsView extends StatefulWidget {
  const K8sMetricsView({super.key, required this.m});
  final K8sModel m;
  @override
  State<K8sMetricsView> createState() => _K8sMetricsViewState();
}

class _K8sMetricsViewState extends State<K8sMetricsView> {
  final _key = GlobalKey<AsyncViewState<Map<String, dynamic>>>();
  @override
  Widget build(BuildContext context) {
    final m = widget.m;
    final nx = Nx.of(context);
    if (!m.ready) return EmptyState(icon: Icons.speed, title: 'No cluster', message: m.configError ?? m.listError);
    return AsyncView<Map<String, dynamic>>(
      key: _key,
      load: () async => asMap(await m.api.get('/api/k8s/metrics', query: m.q())),
      builder: (context, d, reload) {
        final nodes = mapList(d['nodes']);
        final pods = mapList(d['pods']);
        final maxCpu = pods.fold<double>(1, (a, p) => numOf(p['cpuM']) > a ? numOf(p['cpuM']) : a);
        final maxMem = pods.fold<double>(1, (a, p) => numOf(p['memBytes']) > a ? numOf(p['memBytes']) : a);
        String podName(Map<String, dynamic> p) => m.ns.isNotEmpty ? '${p['name']}' : '${p['namespace']}/${p['name']}';
        final byMem = [...pods]..sort((a, b) => numOf(b['memBytes']).compareTo(numOf(a['memBytes'])));
        return ListView(
          padding: EdgeInsets.all(pagePadding(context)),
          children: [
            Row(children: [
              Expanded(child: Text('CPU and memory (kubectl top) · ${nodes.length} nodes · ${pods.length} pods', style: TextStyle(color: nx.text2))),
              IconButton(icon: const Icon(Icons.refresh), tooltip: 'Load again', onPressed: reload),
            ]),
            if (d['error'] != null) NoteBox('${d['error']}', icon: Icons.warning_amber, color: nx.warn),
            Section(title: 'Nodes', children: [
              if (nodes.isEmpty) Text('No node metrics.', style: TextStyle(color: nx.muted)),
              for (final n in nodes) ...[
                Text('${n['name']}', style: const TextStyle(fontWeight: FontWeight.w500)),
                MeterRow(label: 'CPU', pct: numOf(n['cpuPct']), value: '${n['cpu']} · ${n['cpuPct']}%'),
                MeterRow(label: 'Memory', pct: numOf(n['memPct']), value: '${n['mem']} · ${n['memPct']}%'),
                const Gap(6),
              ],
            ]),
            Section(title: 'Pods ${m.ns.isNotEmpty ? 'in ${m.ns}' : '(all namespaces)'}: CPU', children: [
              if (pods.isEmpty) Text('No pod metrics.', style: TextStyle(color: nx.muted)),
              for (final p in pods.take(30)) MeterRow(label: podName(p), labelWidth: 130, pct: numOf(p['cpuM']) / maxCpu * 100, value: '${p['cpu']}', color: nx.accent2),
            ]),
            Section(title: 'Pods: memory', children: [
              if (pods.isEmpty) Text('No pod metrics.', style: TextStyle(color: nx.muted)),
              for (final p in byMem.take(30)) MeterRow(label: podName(p), labelWidth: 130, pct: numOf(p['memBytes']) / maxMem * 100, value: '${p['mem']}', color: nx.accent2),
            ]),
          ],
        );
      },
    );
  }
}
