// The Kubernetes tab of the Services menu (web/js/k8s.js): the bar (kubeconfig, context, namespace, auto-refresh),
// then Cluster (kinds, objects, details, actions, bulk), YAML, Logs, Terminal, Port-forwards, Metrics and Helm.
import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'bulk.dart';
import 'k8s_helm.dart';
import 'k8s_model.dart';
import 'k8s_tools.dart';
import 'linux_api.dart';
import 'ui_bits.dart';

const _tabs = [
  ('cluster', 'Cluster', Icons.view_list_outlined),
  ('yaml', 'YAML', Icons.description_outlined),
  ('logs', 'Logs', Icons.subject),
  ('term', 'Terminal', Icons.terminal),
  ('pf', 'Port-forwards', Icons.swap_horiz),
  ('metrics', 'Metrics', Icons.speed),
  ('helm', 'Helm', Icons.sailing_outlined),
];

class K8sView extends StatefulWidget {
  const K8sView({super.key});
  @override
  State<K8sView> createState() => _K8sViewState();
}

class _K8sViewState extends State<K8sView> {
  late final K8sModel m = K8sModel(AppState.instance.api!);
  late final VisibleTicker _auto = VisibleTicker(const Duration(seconds: 10), () {
    if (m.auto && K8sModel.tab == 'cluster' && !m.loading) m.refreshList();
  });

  @override
  void initState() {
    super.initState();
    m.reloadAll();
    _auto.start(() => context, () => mounted);
  }

  @override
  void dispose() {
    _auto.stop();
    m.dispose();
    super.dispose();
  }

  void setTab(String t) {
    K8sModel.tab = t;
    if (t != 'logs') m.stopLogs();
    m.changed();
    if (t == 'cluster' && m.list == null && !m.loading) m.refreshList();
  }

  Future<void> addKubeconfig() async {
    final path = TextEditingController(), name = TextEditingController();
    final ok = await showForm<bool>(context, title: 'Add a kubeconfig', builder: (ctx) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          TextField(controller: path, autocorrect: false, decoration: const InputDecoration(labelText: 'The path of a kubeconfig file on the Neximus server', hintText: '/home/you/.kube/other-cluster')),
          const Gap(10),
          TextField(controller: name, decoration: const InputDecoration(labelText: 'A name for it (optional)')),
          const Gap(14),
          FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Add')),
        ]));
    if (ok != true || path.text.trim().isEmpty || !mounted) return;
    final doc = await run(context, () => m.api.post('/api/k8s/kubeconfigs', {'path': path.text.trim(), 'name': name.text.trim()}));
    if (doc != null) m.setKubeconfig('${asMap(doc)['id']}');
  }

  Future<void> removeKubeconfig() async {
    final id = m.kc;
    final r = await run(context, () => m.api.delete('/api/k8s/kubeconfigs/${Uri.encodeComponent(id)}'));
    if (r == null || !mounted) return;
    final removed = asMap(asMap(r)['removed']);
    m.setKubeconfig('');
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(
      content: Text('${removed['name'] ?? 'The kubeconfig'} removed from the list (the file stays)'),
      action: SnackBarAction(
        label: 'Undo',
        onPressed: () async {
          await m.api.post('/api/k8s/kubeconfigs/restore', {'doc': removed}).catchError((_) => null);
          m.setKubeconfig(id);
        },
      ),
    ));
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: m,
      builder: (context, _) {
        final tab = K8sModel.tab;
        return Column(children: [
          _bar(context),
          ..._missing(context),
          SizedBox(
            height: 48,
            child: ChipsRow(padding: const EdgeInsets.fromLTRB(12, 6, 12, 6), children: [
              for (final t in _tabs)
                ChoiceChip(
                  avatar: Icon(t.$3, size: 16),
                  label: Text(t.$2 + _count(t.$1)),
                  selected: tab == t.$1,
                  onSelected: (_) => setTab(t.$1),
                ),
            ]),
          ),
          const Divider(height: 1),
          Expanded(
            child: switch (tab) {
              'yaml' => K8sYamlView(m: m),
              'logs' => K8sLogsView(m: m),
              'term' => K8sTermView(m: m),
              'pf' => K8sForwardsView(m: m),
              'metrics' => K8sMetricsView(m: m),
              'helm' => K8sHelmView(m: m),
              _ => _K8sCluster(m: m),
            },
          ),
        ]);
      },
    );
  }

  String _count(String t) {
    if (t == 'cluster' && m.list != null) return ' ${m.rows.length}';
    if (t == 'term' && m.shells.isNotEmpty) return ' ${m.shells.length}';
    return '';
  }

  List<Widget> _missing(BuildContext context) {
    final st = m.status;
    if (st == null) return const [];
    final out = <Widget>[];
    if (st['kubectl'] == null || st['kubectl'] == false) {
      out.add(NoteBox('kubectl is not installed on the Neximus server: the Kubernetes page runs it for everything (lists, logs, shells, YAML, port-forwards). ${st['kubectlHint'] ?? ''}', icon: Icons.warning_amber, color: Nx.of(context).warn));
    } else if (m.kc.isEmpty && st['defaultExists'] != true) {
      out.add(NoteBox('No kubeconfig at ${st['defaultKubeconfig']} on the server. Add a kubeconfig file (+ next to the picker), or set \$KUBECONFIG before starting Neximus.', icon: Icons.warning_amber, color: Nx.of(context).warn));
    }
    return out;
  }

  Widget _bar(BuildContext context) {
    final nx = Nx.of(context);
    final st = m.status;
    final configs = mapList(st?['configs']);
    final cluster = '${m.contexts.where((c) => c['name'] == m.ctx).firstOrNull?['cluster'] ?? ''}';
    final (text, color) = m.configError != null
        ? ('no kubeconfig context', nx.bad)
        : m.listError != null
            ? ('cluster error', nx.bad)
            : m.list != null
                ? (cluster, nx.good)
                : (m.loading ? 'loading…' : '', nx.muted);
    final nsList = [...m.namespaces];
    if (m.ns.isNotEmpty && !nsList.contains(m.ns)) nsList.add(m.ns);
    nsList.sort();
    return Material(
      color: nx.surface,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 6),
        child: Responsive(builder: (context, bp, c) {
          final kcPick = Row(children: [
            Expanded(
              child: Pick<String>(
                label: 'kubeconfig',
                value: m.kc,
                items: [('', 'Default (${st?['defaultKubeconfig'] ?? ''})'), for (final c in configs) ('${c['id']}', '${c['name']}')],
                onChanged: m.setKubeconfig,
              ),
            ),
            IconButton(tooltip: 'Add a kubeconfig file of the server', icon: const Icon(Icons.add), onPressed: addKubeconfig),
            if (m.kc.isNotEmpty) IconButton(tooltip: 'Take it out of the list (the file stays)', icon: Icon(Icons.close, color: nx.bad), onPressed: removeKubeconfig),
          ]);
          final ctxPick = Pick<String>(
            label: 'context',
            value: m.ctx,
            items: m.contexts.isEmpty ? [('', '(no context)')] : [for (final c in m.contexts) ('${c['name']}', '${c['name']}')],
            onChanged: m.contexts.isEmpty ? null : m.setContext,
          );
          final nsPick = Pick<String>(
            label: 'namespace',
            value: m.ns,
            items: [('', 'All namespaces'), for (final n in nsList) (n, n)],
            onChanged: m.setNamespace,
          );
          final tools = Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 4, children: [
            Icon(Icons.circle, size: 10, color: color),
            if (text.isNotEmpty) Text(text, style: TextStyle(color: color, fontSize: 12.5)),
            FilterChip(
              label: const Text('Auto-refresh'),
              selected: m.auto,
              onSelected: (v) {
                m.auto = v;
                m.savePrefs({'auto': v});
                m.changed();
              },
            ),
            IconButton(tooltip: 'Read the kubeconfig and the cluster again', icon: const Icon(Icons.refresh), onPressed: m.reloadAll),
          ]);
          if (bp.isWide) {
            return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Row(children: [Expanded(flex: 4, child: kcPick), const SizedBox(width: 8), Expanded(flex: 3, child: ctxPick), const SizedBox(width: 8), Expanded(flex: 3, child: nsPick)]),
              const Gap(4),
              tools,
            ]);
          }
          return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            kcPick,
            const Gap(6),
            Row(children: [Expanded(child: ctxPick), const SizedBox(width: 8), Expanded(child: nsPick)]),
            const Gap(2),
            tools,
          ]);
        }),
      ),
    );
  }
}

// ---------------------------------------------------------------- the cluster browser

const _restartable = ['deployments', 'statefulsets', 'daemonsets'];
const _scalable = ['deployments', 'statefulsets', 'replicasets'];
const _protectedNs = ['default', 'kube-system', 'kube-public', 'kube-node-lease'];

class _K8sCluster extends StatefulWidget {
  const _K8sCluster({required this.m});
  final K8sModel m;
  @override
  State<_K8sCluster> createState() => _K8sClusterState();
}

class _K8sClusterState extends State<_K8sCluster> {
  K8sModel get m => widget.m;
  String query = '';
  int? sortCol;
  bool sortDesc = false;
  bool selecting = false;
  final selected = <String>{};
  int? replicas;

  List<Map<String, dynamic>> get columns => mapList(m.list?['columns']);

  List<Map<String, dynamic>> get shown {
    final terms = query.toLowerCase().split(RegExp(r'\s+')).where((t) => t.isNotEmpty);
    var rows = m.rows.where((r) => terms.every((t) => strList(r['cells']).join(' ').toLowerCase().contains(t))).toList();
    if (sortCol != null) {
      final c = sortCol!;
      rows.sort((a, b) {
        final x = _sortKey(strList(a['cells']).elementAtOrNull(c)), y = _sortKey(strList(b['cells']).elementAtOrNull(c));
        var r = x.$1.compareTo(y.$1);
        if (r == 0) r = x.$2.compareTo(y.$2);
        if (r == 0) r = x.$3.compareTo(y.$3);
        return sortDesc ? -r : r;
      });
    }
    return rows;
  }

  // numbers with units sort by value (2m before 10m, 512Mi before 2Gi), the rest as text
  static (int, double, String) _sortKey(String? cell) {
    final t = (cell ?? '').trim();
    final n = double.tryParse(RegExp(r'^[\d.]+').stringMatch(t) ?? '');
    if (n != null) {
      final unit = (RegExp(r'^[\d.]+\s*([a-zA-Z]*)').firstMatch(t)?.group(1) ?? '').toLowerCase();
      const mult = {'s': 1, 'm': 60, 'h': 3600, 'd': 86400, 'y': 31536000, 'ki': 1024, 'mi': 1048576, 'gi': 1073741824, 'ti': 1099511627776};
      return (0, n * (mult[unit] ?? 1), t);
    }
    return (1, 0, t.toLowerCase());
  }

  bool get hasBulk => m.res['resource'] != 'events';

  List<BulkAction> bulkActions() {
    final r = '${m.res['resource']}';
    Future<List<BulkResult>> via(String action, List<String> ids, [Map<String, dynamic> extra = const {}]) async {
      final res = m.res;
      final x = asMap(await m.api.post('/api/k8s/bulk', {...m.scope, 'resource': res['resource'], 'kind': res['kind'], 'namespaced': res['namespaced'], 'action': action, 'ids': ids, ...extra}));
      return BulkResult.fromJson(x['results']);
    }

    final a = <BulkAction>[];
    if (!hasBulk) return a;
    if (_restartable.contains(r)) {
      a.add(BulkAction(
        name: 'restart',
        label: 'Restart',
        icon: Icons.restart_alt,
        verb: 'Restarting',
        subtitle: 'kubectl rollout restart: the pods of each are replaced one after the other.',
        applies: (id) => m.rowOf(id) == null ? 'gone' : (asMap(m.rowOf(id)!['extra'])['paused'] == true ? 'its rollout is paused' : null),
        chunk: 2,
        runMany: (ids) => via('restart', ids),
      ));
    }
    if (_scalable.contains(r)) {
      a.add(BulkAction(
        name: 'scale',
        label: 'Scale',
        icon: Icons.unfold_more,
        verb: 'Scaling',
        before: (context, ids) async {
          final now = ids.map((i) => (asMap(m.rowOf(i)?['extra'])['replicas'] as num?)?.toInt() ?? 1).toList();
          final cur = now.isNotEmpty && now.every((n) => n == now.first) ? now.first : 1;
          final v = await prompt(context, 'Scale ${ids.length} ${'${m.res['label']}'.toLowerCase()}', initial: '$cur', hint: 'Number of replicas for each (0 stops every pod)');
          if (v == null) return false;
          if (!RegExp(r'^\d+$').hasMatch(v.trim())) throw 'The number of replicas must be a whole number, 0 or more.';
          replicas = int.parse(v.trim());
          return true;
        },
        applies: (id) {
          final row = m.rowOf(id);
          if (row == null) return 'gone';
          final ex = asMap(row['extra']);
          if (replicas != null && ((ex['replicas'] as num?)?.toInt() ?? 1) == replicas) return 'already at $replicas replicas';
          if (r == 'replicasets' && ex['owner'] != null) return 'owned by ${ex['owner']}: scale that instead';
          return null;
        },
        detail: (id) => '${asMap(m.rowOf(id)?['extra'])['replicas'] ?? 1} → $replicas replicas',
        notes: (ids) => ids.isNotEmpty && replicas == 0 ? ['Scaled to 0: every pod of them stops.'] : [],
        chunk: 2,
        runMany: (ids) => via('scale', ids, {'replicas': replicas}),
      ));
    }
    const notes = {
      'namespaces': 'Everything in these namespaces is deleted with them.',
      'persistentvolumeclaims': 'Their data may be deleted too (reclaim policy Delete).',
      'persistentvolumes': 'Their data may be deleted too (reclaim policy Delete).',
      'nodes': 'Deleting a node only removes it from the cluster; its pods are scheduled elsewhere.',
      'customresourcedefinitions': 'Every object of these kinds is deleted with them.',
    };
    a.add(BulkAction(
      name: 'delete',
      label: 'Delete',
      icon: Icons.delete_outline,
      verb: 'Deleting',
      danger: true,
      subtitle: 'kubectl delete: deleted objects cannot be brought back.',
      applies: (id) {
        final row = m.rowOf(id);
        if (row == null) return 'gone';
        if (r == 'namespaces' && _protectedNs.contains(row['name'])) return 'a system namespace: Kubernetes refuses to delete it';
        if (asMap(row['extra'])['deleting'] == true) return 'already being deleted';
        return null;
      },
      warn: (id) => ['pods', 'replicasets', 'jobs'].contains(r) && asMap(m.rowOf(id)?['extra'])['owner'] != null ? 'owned by ${asMap(m.rowOf(id)?['extra'])['owner']}: a new one takes its place' : null,
      notes: (_) => notes[r] != null ? [notes[r]!] : [],
      chunk: 2,
      runMany: (ids) => via('delete', ids),
    ));
    return a;
  }

  Future<void> pickKind() async {
    final all = [...m.kinds, ...m.customs.map((c) => {...c, 'group': 'Custom'})];
    final picked = await showModalBottomSheet<String>(
      context: context,
      isScrollControlled: true,
      useSafeArea: true,
      showDragHandle: true,
      builder: (ctx) {
        var group = '';
        final items = <Widget>[];
        for (final k in all) {
          if (k['group'] != group) {
            group = '${k['group']}';
            items.add(Padding(padding: const EdgeInsets.fromLTRB(20, 12, 20, 4), child: Text(group, style: TextStyle(color: Nx.of(ctx).muted, fontWeight: FontWeight.w600, fontSize: 12.5))));
          }
          items.add(ListTile(
            dense: true,
            selected: k['resource'] == m.kind,
            title: Text('${k['group'] == 'Custom' ? '◆ ' : ''}${k['label']}'),
            onTap: () => Navigator.pop(ctx, '${k['resource']}'),
          ));
        }
        return DraggableScrollableSheet(expand: false, initialChildSize: 0.7, maxChildSize: 0.95, builder: (ctx, sc) => ListView(controller: sc, children: items));
      },
    );
    if (picked != null) {
      selected.clear();
      sortCol = null;
      m.chooseKind(picked);
    }
  }

  Future<void> sortMenu() async {
    final cols = columns;
    final r = await showModalBottomSheet<int>(
      context: context,
      showDragHandle: true,
      useSafeArea: true,
      builder: (ctx) => ListView(shrinkWrap: true, children: [
        ListTile(title: const Text('As listed'), selected: sortCol == null, onTap: () => Navigator.pop(ctx, -1)),
        for (var i = 0; i < cols.length; i++)
          ListTile(
            title: Text('${cols[i]['title']}'),
            selected: sortCol == i,
            trailing: sortCol == i ? Icon(sortDesc ? Icons.arrow_downward : Icons.arrow_upward) : null,
            onTap: () => Navigator.pop(ctx, i),
          ),
      ]),
    );
    if (r == null) return;
    setState(() {
      if (r < 0) {
        sortCol = null;
      } else {
        sortDesc = sortCol == r ? !sortDesc : false;
        sortCol = r;
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final res = m.res;
    final rows = shown;
    final list = m.list;
    return Scaffold(
      backgroundColor: Colors.transparent,
      bottomNavigationBar: selecting
          ? BulkBar(
              count: selected.length,
              total: rows.length,
              onAll: () => setState(() => selected.addAll(rows.map(K8sModel.idOf))),
              onNone: () => setState(selected.clear),
              onClose: () => setState(() {
                selecting = false;
                selected.clear();
              }),
              actions: bulkActions(),
              onAction: (a) async {
                final ran = await runBulk(context, a, selected.toList(), label: (id) => id, one: '${res['kind']}'.toLowerCase(), many: '${res['label']}'.toLowerCase());
                replicas = null;
                if (ran) {
                  selected.clear();
                  m.refreshList();
                }
              },
            )
          : null,
      body: Column(children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
          child: Row(children: [
            Expanded(
              child: OutlinedButton.icon(
                style: OutlinedButton.styleFrom(alignment: Alignment.centerLeft, minimumSize: const Size(0, 44)),
                onPressed: pickKind,
                icon: const Icon(Icons.category_outlined, size: 18),
                label: Text('${res['label']}${list != null ? '  ·  ${rows.length}${rows.length != m.rows.length ? ' of ${m.rows.length}' : ''}' : ''}', overflow: TextOverflow.ellipsis),
              ),
            ),
            IconButton(tooltip: 'Sort', icon: const Icon(Icons.sort), onPressed: list == null ? null : sortMenu),
            if (hasBulk)
              IconButton(tooltip: selecting ? 'Stop selecting' : 'Select', icon: Icon(selecting ? Icons.checklist_rtl : Icons.checklist), onPressed: () => setState(() {
                    selecting = !selecting;
                    selected.clear();
                  })),
            IconButton(tooltip: 'Refresh', icon: const Icon(Icons.refresh), onPressed: m.loading ? null : m.refreshList),
          ]),
        ),
        Padding(padding: const EdgeInsets.fromLTRB(12, 4, 12, 4), child: SearchField(hint: 'Filter name, namespace, status…', onChanged: (v) => setState(() => query = v))),
        if (m.listError != null) NoteBox(m.listError!, icon: Icons.error_outline, color: nx.bad),
        if (list?['metricsError'] != null) NoteBox('kubectl top: ${list!['metricsError']}', icon: Icons.warning_amber, color: nx.warn),
        if (m.loading) const LinearProgressIndicator(minHeight: 2),
        Expanded(
          child: RefreshIndicator(
            onRefresh: m.refreshList,
            child: list == null
                ? ListView(children: [const Gap(40), EmptyState(icon: Icons.cloud_queue, title: m.listError != null ? 'No list (see above)' : 'Loading…')])
                : rows.isEmpty
                    ? ListView(children: [const Gap(40), EmptyState(icon: Icons.inbox_outlined, title: m.rows.isEmpty ? 'No ${res['label']} here' : 'Nothing matches the filter')])
                    : ListDetail<String>(
                        selected: null,
                        listWidth: 380,
                        detailTitle: (id) => id,
                        empty: const EmptyState(icon: Icons.touch_app_outlined, title: 'Select an object', message: 'Its details and actions show here.'),
                        list: (context, open) => ListView.builder(
                          padding: const EdgeInsets.only(bottom: 24),
                          itemCount: rows.length,
                          itemBuilder: (context, i) => _row(context, rows[i], open),
                        ),
                        detail: (context, id) => K8sObjectDetail(m: m, id: id),
                      ),
          ),
        ),
      ]),
    );
  }

  Widget _row(BuildContext context, Map<String, dynamic> r, void Function(String) open) {
    final nx = Nx.of(context);
    final id = K8sModel.idOf(r);
    final cells = strList(r['cells']);
    final cols = columns;
    final tones = <int, String>{for (final t in (r['tones'] is List ? r['tones'] as List : const [])) if (t is List && t.length == 2) (t[0] as num).toInt(): '${t[1]}'};
    Color? tone(int i) => switch (tones[i]) { 'good' => nx.good, 'warn' => nx.warn, 'bad' => nx.bad, 'muted' => nx.muted, _ => null };
    final sel = selected.contains(id);
    final stIdx = cols.indexWhere((c) => c['title'] == 'Status');
    return Card(
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: selecting
            ? () => setState(() => sel ? selected.remove(id) : selected.add(id))
            : () => open(id),
        onLongPress: selecting
            ? null
            : () {
                final res = '${m.res['resource']}';
                if (res == 'pods') {
                  m.openLogs(r);
                } else if (res == 'customresourcedefinitions' || res == 'namespaces') {
                  open(id);
                }
              },
        child: Padding(
          padding: const EdgeInsets.fromLTRB(4, 8, 10, 8),
          child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
            if (selecting) SelectBox(value: sel, onChanged: (v) => setState(() => v ? selected.add(id) : selected.remove(id))) else const SizedBox(width: 8),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Row(children: [
                  Expanded(child: Text(cells.isNotEmpty ? cells.first : '${r['name']}', style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
                  if (stIdx > 0 && stIdx < cells.length) ...[const SizedBox(width: 6), Flexible(child: StatusChip(cells[stIdx], color: tone(stIdx)))],
                ]),
                const Gap(4),
                Wrap(spacing: 10, runSpacing: 2, children: [
                  for (var i = 1; i < cells.length && i < cols.length; i++)
                    if (i != stIdx && cells[i].isNotEmpty)
                      Text.rich(
                        TextSpan(children: [
                          TextSpan(text: '${cols[i]['title']} ', style: TextStyle(color: nx.muted, fontSize: 12)),
                          TextSpan(text: cells[i], style: TextStyle(color: tone(i) ?? nx.text2, fontSize: 12.5)),
                        ]),
                        overflow: TextOverflow.ellipsis,
                      ),
                ]),
              ]),
            ),
          ]),
        ),
      ),
    );
  }
}

/// The detail of one object: its actions (as the web page's buttons) and the text they show.
class K8sObjectDetail extends StatefulWidget {
  const K8sObjectDetail({super.key, required this.m, required this.id});
  final K8sModel m;
  final String id;
  @override
  State<K8sObjectDetail> createState() => _K8sObjectDetailState();
}

class _K8sObjectDetailState extends State<K8sObjectDetail> {
  K8sModel get m => widget.m;
  String? what;
  String? text;
  bool busy = false;

  Future<void> show(String w) async {
    final row = m.rowOf(widget.id);
    if (row == null) return;
    final r = '${m.res['resource']}';
    setState(() {
      what = w;
      text = 'loading…';
    });
    if ((r == 'configmaps' && w == 'data') || r == 'events') {
      setState(() => text = '${asMap(row['extra'])['text'] ?? ''}');
      return;
    }
    try {
      final t = await m.detail(row, w == 'reveal' ? 'secret' : w, reveal: w == 'reveal');
      if (mounted && what == w) setState(() => text = t);
    } catch (e) {
      if (mounted && what == w) setState(() => text = '$e');
    }
  }

  Future<void> change(String act, String working, [Map<String, dynamic> extra = const {}]) async {
    final row = m.rowOf(widget.id);
    if (row == null) return;
    setState(() => busy = true);
    final msg = await run(context, () => m.change(row, act, extra));
    if (mounted) setState(() => busy = false);
    if (msg != null && mounted) {
      toast(context, msg);
      m.refreshList();
    }
  }

  Future<void> act(String a) async {
    final row = m.rowOf(widget.id);
    if (row == null) return;
    final res = m.res;
    final r = '${res['resource']}';
    final ex = asMap(row['extra']);
    final what0 = '${row['namespace'] ?? ''}'.isNotEmpty ? '${res['kind']} ${row['name']} in ${row['namespace']}' : '${res['kind']} ${row['name']}';
    switch (a) {
      case 'describe' || 'events' || 'rstatus' || 'rhistory':
        return show(a);
      case 'data':
        return show(r == 'secrets' ? 'secret' : 'data');
      case 'reveal':
        return show(what == 'reveal' ? 'secret' : 'reveal');
      case 'logs':
        m.openLogs(row);
        _closeIfPushed();
        return;
      case 'shell':
        return _shell(row);
      case 'forward':
        return _forward(row);
      case 'yaml':
        m.loadYaml({'resource': res['resource'], 'kind': res['kind'], 'name': row['name'], 'namespace': row['namespace'] ?? ''});
        _closeIfPushed();
        return;
      case 'browse':
        final c = asMap(ex['crd']);
        final cr = '${c['resource'] ?? ''}';
        if (cr.isEmpty || cr.startsWith('.')) return;
        if (!m.customs.any((x) => x['resource'] == cr)) m.customs.add({'resource': cr, 'kind': c['kind'], 'label': c['kind'], 'namespaced': c['namespaced']});
        m.chooseKind(cr);
        _closeIfPushed();
        return;
      case 'usens':
        m.setNamespace('${row['name']}');
        m.chooseKind('pods');
        _closeIfPushed();
        return;
      case 'delete':
        const extra = {
          'namespaces': '\n\nEverything in this namespace is deleted with it.',
          'persistentvolumeclaims': '\n\nIts data may be deleted too (reclaim policy Delete).',
          'persistentvolumes': '\n\nIts data may be deleted too (reclaim policy Delete).',
          'pods': '\n\nA pod of a Deployment, StatefulSet or Job is replaced by a new one.',
        };
        if (await confirm(context, 'Delete ${res['kind']}', message: 'Delete $what0?${extra[r] ?? ''}', ok: 'Delete', danger: true)) {
          await change('delete', 'Deleting…');
          _closeIfPushed();
        }
        return;
      case 'scale':
        final v = await prompt(context, 'Scale ${res['kind']} ${row['name']}', initial: '${ex['replicas'] ?? 1}', hint: 'Number of replicas (0 stops every pod)');
        if (v == null || !mounted) return;
        if (!RegExp(r'^\d+$').hasMatch(v.trim())) return toast(context, 'The number of replicas must be a whole number, 0 or more.', error: true);
        if (v.trim() == '0' && !await confirm(context, 'Scale to 0', message: 'Scale ${res['kind']} ${row['name']} to 0 replicas? Every pod of it stops.', ok: 'Scale to 0', danger: true)) return;
        return change('scale', 'Scaling…', {'replicas': int.parse(v.trim())});
      case 'restart':
        if (await confirm(context, 'Rollout restart', message: 'Restart every pod of ${res['kind']} ${row['name']}, one after the other (kubectl rollout restart)?', ok: 'Restart')) {
          await change('restart', 'Restarting…');
        }
        return;
      case 'undo':
        final v = await prompt(context, 'Undo the rollout of ${row['name']}', hint: 'Revision to go back to (empty: the previous one)');
        if (v == null || !mounted) return;
        if (v.isNotEmpty && !RegExp(r'^\d+$').hasMatch(v.trim())) return toast(context, 'A revision is a number.', error: true);
        final to = v.isNotEmpty ? 'revision $v' : 'the previous revision';
        if (await confirm(context, 'Rollout undo', message: 'Roll ${res['kind']} ${row['name']} back to $to?', ok: 'Roll back', danger: true)) {
          await change('undo', 'Rolling back…', {'revision': int.tryParse(v.trim()) ?? 0});
        }
        return;
    }
  }

  /// On a phone the detail is a page of its own: back to the tab that shows what was opened.
  void _closeIfPushed() {
    final nav = Navigator.of(context);
    if (ModalRoute.of(context)?.isFirst == false && nav.canPop() && MediaQuery.sizeOf(context).width < 720) nav.pop();
  }

  Future<void> _shell(Map<String, dynamic> row) async {
    final ex = asMap(row['extra']);
    final status = '${ex['status'] ?? ''}';
    if (status != 'Running' && !status.startsWith('Init')) {
      return toast(context, '${row['name']} is $status: a shell needs a running container.', error: true);
    }
    final containers = strList(ex['containers']);
    var container = containers.isNotEmpty ? containers.first : '';
    var command = '';
    if (containers.length > 1) {
      final cmd = TextEditingController();
      var pick = container;
      final ok = await showForm<bool>(context, title: 'Shell in ${row['name']}', builder: (ctx) => StatefulBuilder(builder: (ctx, set) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Pick<String>(label: 'Container', value: pick, items: [for (final c in containers) (c, c)], onChanged: (v) => set(() => pick = v)),
                const Gap(10),
                TextField(controller: cmd, autocorrect: false, decoration: const InputDecoration(labelText: 'Command (empty: bash when the image has it, else sh)', hintText: '/bin/ash')),
                const Gap(14),
                FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Open shell')),
              ])));
      if (ok != true) return;
      container = pick;
      command = cmd.text;
    }
    if (!mounted) return;
    final r = await run(context, () => m.openShell(row, container, command).then((_) => true));
    if (r == true) _closeIfPushed();
  }

  Future<void> _forward(Map<String, dynamic> row) async {
    final res = '${m.res['resource']}';
    final kindName = res == 'services' ? 'service' : 'pod';
    final ports = (asMap(row['extra'])['ports'] as List? ?? const []).map((p) => '$p').toList();
    final remote = ports.isNotEmpty ? ports.first : '';
    final rp = int.tryParse(remote);
    final remoteC = TextEditingController(text: remote), localC = TextEditingController(text: rp == null ? '' : '${rp >= 1024 ? rp : 8000 + rp}');
    final ok = await showForm<bool>(context, title: 'Port-forward to $kindName ${row['name']}', builder: (ctx) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text(ports.isNotEmpty ? 'Its ports: ${ports.join(', ')}' : 'It declares no port: type the one its program listens on.', style: TextStyle(color: Nx.of(ctx).text2)),
          const Gap(10),
          TextField(controller: remoteC, keyboardType: TextInputType.number, decoration: const InputDecoration(labelText: 'Port in the cluster')),
          const Gap(10),
          TextField(controller: localC, keyboardType: TextInputType.number, decoration: const InputDecoration(labelText: 'Local port (on 127.0.0.1 of the server)')),
          const Gap(14),
          FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Start')),
        ]));
    if (ok != true || !mounted) return;
    if (!RegExp(r'^\d+$').hasMatch(remoteC.text.trim()) || !RegExp(r'^\d+$').hasMatch(localC.text.trim())) return toast(context, 'Ports are numbers from 1 to 65535.', error: true);
    final msg = await run(context, () => m.startForward('$kindName/${row['name']}', '${row['namespace'] ?? ''}', remoteC.text.trim(), localC.text.trim()));
    if (msg != null && mounted) {
      toast(context, msg);
      K8sModel.tab = 'pf';
      m.changed();
      _closeIfPushed();
    }
  }

  List<(String, String, IconData, bool)> actionsOf(String r) {
    final a = <(String, String, IconData, bool)>[];
    void b(String label, String act, IconData icon, [bool danger = false]) => a.add((label, act, icon, danger));
    if (r != 'events') {
      b('Describe', 'describe', Icons.info_outline);
      b('Events', 'events', Icons.event_note_outlined);
    }
    if (r == 'pods') {
      b('Logs', 'logs', Icons.subject);
      b('Shell', 'shell', Icons.terminal);
      b('Port-forward…', 'forward', Icons.swap_horiz);
    } else if (r == 'deployments' || r == 'statefulsets') {
      b('Scale…', 'scale', Icons.unfold_more);
      b('Restart', 'restart', Icons.restart_alt);
      b('Rollout status', 'rstatus', Icons.timeline);
      b('History', 'rhistory', Icons.history);
      b('Undo…', 'undo', Icons.undo);
    } else if (r == 'daemonsets') {
      b('Restart', 'restart', Icons.restart_alt);
      b('Rollout status', 'rstatus', Icons.timeline);
      b('History', 'rhistory', Icons.history);
      b('Undo…', 'undo', Icons.undo);
    } else if (r == 'replicasets') {
      b('Scale…', 'scale', Icons.unfold_more);
    } else if (r == 'services') {
      b('Port-forward…', 'forward', Icons.swap_horiz);
    } else if (r == 'secrets') {
      b('Data', 'data', Icons.vpn_key_outlined);
      b(what == 'reveal' ? 'Hide values' : 'Reveal values', 'reveal', what == 'reveal' ? Icons.visibility_off : Icons.visibility);
    } else if (r == 'configmaps' || r == 'events') {
      b('Data', 'data', Icons.data_object);
    } else if (r == 'customresourcedefinitions') {
      b('Browse objects', 'browse', Icons.travel_explore);
    } else if (r == 'namespaces') {
      b('Use this namespace', 'usens', Icons.check_circle_outline);
    }
    if (r != 'events') {
      b('YAML', 'yaml', Icons.description_outlined);
      b('Delete…', 'delete', Icons.delete_outline, true);
    }
    return a;
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: m,
      builder: (context, _) {
        final row = m.rowOf(widget.id);
        if (row == null) return const EmptyState(icon: Icons.help_outline, title: 'Gone', message: 'This object is not in the list any more.');
        final cols = mapList(m.list?['columns']);
        final cells = strList(row['cells']);
        return ListView(
          padding: EdgeInsets.all(pagePadding(context)),
          children: [
            Text('${'${row['namespace'] ?? ''}'.isNotEmpty ? '${row['namespace']}/' : ''}${row['name']}', style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600)),
            const Gap(6),
            for (var i = 1; i < cells.length && i < cols.length; i++) KV('${cols[i]['title']}', cells[i]),
            const Gap(10),
            Wrap(spacing: 8, runSpacing: 8, children: [
              for (final a in actionsOf('${m.res['resource']}'))
                OutlinedButton.icon(
                  style: a.$4 ? OutlinedButton.styleFrom(foregroundColor: nx.bad) : null,
                  onPressed: busy ? null : () => act(a.$2),
                  icon: Icon(a.$3, size: 18),
                  label: Text(a.$1),
                ),
            ]),
            if (busy) const Padding(padding: EdgeInsets.only(top: 10), child: LinearProgressIndicator(minHeight: 2)),
            if (text != null) ...[
              const Gap(12),
              Row(children: [
                Expanded(child: Text(what ?? '', style: const TextStyle(fontWeight: FontWeight.w600))),
                IconButton(icon: const Icon(Icons.copy, size: 18), tooltip: 'Copy', onPressed: () => copyText(context, text!)),
                IconButton(icon: const Icon(Icons.close, size: 18), tooltip: 'Close', onPressed: () => setState(() => text = what = null)),
              ]),
              MonoBlock(text!),
            ],
          ],
        );
      },
    );
  }
}
