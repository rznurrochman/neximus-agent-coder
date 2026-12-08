// The Helm sub-tab of Kubernetes (web/js/k8s.js): releases (filter, all namespaces), a release's status, values,
// all values and history, upgrade, rollback, uninstall; install a chart (with search in the repositories);
// the chart repositories (add, remove, update).
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'k8s_model.dart';
import 'linux_api.dart';
import 'ui_bits.dart';

class K8sHelmView extends StatefulWidget {
  const K8sHelmView({super.key, required this.m});
  final K8sModel m;
  @override
  State<K8sHelmView> createState() => _K8sHelmViewState();
}

class _K8sHelmViewState extends State<K8sHelmView> {
  K8sModel get m => widget.m;
  List<Map<String, dynamic>> releases = [];
  String? error;
  bool loading = false, all = false;
  String query = '';

  bool get hasHelm => m.status?['helm'] != null && m.status?['helm'] != false;

  @override
  void initState() {
    super.initState();
    refresh();
  }

  Future<void> refresh() async {
    if (!hasHelm) return;
    setState(() => loading = true);
    try {
      releases = mapList(asMap(await m.api.get('/api/k8s/helm/releases', query: m.q({'all': all ? '1' : '0'})))['releases']);
      error = null;
    } catch (e) {
      releases = [];
      error = '$e';
    }
    if (mounted) setState(() => loading = false);
  }

  Future<void> install() async {
    if (!hasHelm) return toast(context, 'helm is not installed. ${m.status?['helmHint'] ?? ''}', error: true);
    final f = await chartForm(context, m, 'Install a chart', false, release: '', chart: '', namespace: m.ns.isNotEmpty ? m.ns : 'default', values: '# values to set, e.g.\n# replicaCount: 2\n');
    if (f != null && mounted) {
      final ok = await helmChange(context, m, {'act': 'install', ...f}, 'Install');
      if (ok) refresh();
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final q = query.toLowerCase();
    final rows = releases.where((r) => q.isEmpty || '${r['name']} ${r['namespace']} ${r['status']} ${r['chart']}'.toLowerCase().contains(q)).toList();
    return Scaffold(
      backgroundColor: Colors.transparent,
      floatingActionButton: hasHelm ? FloatingActionButton.extended(onPressed: install, icon: const Icon(Icons.add), label: const Text('Install chart')) : null,
      body: Column(children: [
        if (m.status != null && !hasHelm) NoteBox('helm is not installed on the Neximus server: the Helm tab needs it for releases, charts and repositories. ${m.status?['helmHint'] ?? ''}', icon: Icons.warning_amber, color: nx.warn),
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
          child: Row(children: [
            Expanded(child: SearchField(hint: 'Filter releases…', onChanged: (v) => setState(() => query = v))),
            IconButton(tooltip: 'Repositories', icon: const Icon(Icons.inventory_2_outlined), onPressed: hasHelm ? () => showRepos(context, m) : null),
            IconButton(tooltip: 'Load again', icon: const Icon(Icons.refresh), onPressed: refresh),
          ]),
        ),
        ChipsRow(children: [
          FilterChip(label: const Text('All namespaces'), selected: all, onSelected: (v) {
            all = v;
            refresh();
          }),
          if (releases.isNotEmpty) Text(plural(rows.length, 'release'), style: TextStyle(color: nx.muted)),
        ]),
        if (error != null) NoteBox(error!, icon: Icons.error_outline, color: nx.bad),
        if (loading) const LinearProgressIndicator(minHeight: 2),
        Expanded(
          child: RefreshIndicator(
            onRefresh: refresh,
            child: rows.isEmpty
                ? ListView(children: [const Gap(40), EmptyState(icon: Icons.sailing_outlined, title: hasHelm ? (loading ? 'Loading…' : 'No release here') : 'helm is missing')])
                : ListDetail<String>(
                    selected: null,
                    detailTitle: (id) => id.split('\n').first,
                    empty: const EmptyState(icon: Icons.touch_app_outlined, title: 'Select a release', message: 'Its status, values and history show here.'),
                    list: (context, open) => ListView.builder(
                      padding: const EdgeInsets.only(bottom: 96),
                      itemCount: rows.length,
                      itemBuilder: (context, i) {
                        final r = rows[i];
                        final tone = switch (r['tone']) { 'good' => nx.good, 'warn' => nx.warn, 'bad' => nx.bad, _ => nx.muted };
                        return Card(
                          child: ListTile(
                            title: Text('${r['name']}', style: const TextStyle(fontWeight: FontWeight.w600)),
                            subtitle: Text('${r['chart']} · app ${r['appVersion']}\n${r['namespace']} · revision ${r['revision']} · ${r['updated']}', maxLines: 2, overflow: TextOverflow.ellipsis),
                            trailing: StatusChip('${r['status']}', color: tone),
                            onTap: () => open('${r['name']}\n${r['namespace']}'),
                          ),
                        );
                      },
                    ),
                    detail: (context, id) => _ReleaseDetail(
                      m: m,
                      release: releases.where((r) => '${r['name']}\n${r['namespace']}' == id).firstOrNull ?? {'name': id.split('\n').first, 'namespace': id.split('\n').last},
                      onChanged: refresh,
                    ),
                  ),
          ),
        ),
      ]),
    );
  }
}

class _ReleaseDetail extends StatefulWidget {
  const _ReleaseDetail({required this.m, required this.release, required this.onChanged});
  final K8sModel m;
  final Map<String, dynamic> release;
  final Future<void> Function() onChanged;
  @override
  State<_ReleaseDetail> createState() => _ReleaseDetailState();
}

class _ReleaseDetailState extends State<_ReleaseDetail> {
  String? out;
  K8sModel get m => widget.m;
  Map<String, dynamic> get r => widget.release;
  Map<String, dynamic> get base => {'release': r['name'], 'namespace': r['namespace']};

  Future<void> show(String what) async {
    setState(() => out = 'loading…');
    try {
      final t = '${asMap(await m.api.get('/api/k8s/helm/show', query: m.q({...base, 'what': what})))['text'] ?? ''}';
      if (mounted) setState(() => out = t.isEmpty ? '(empty)' : t);
    } catch (e) {
      if (mounted) setState(() => out = '$e');
    }
  }

  Future<void> upgrade() async {
    setState(() => out = 'loading the release\'s values…');
    var cur = '';
    try {
      cur = '${asMap(await m.api.get('/api/k8s/helm/show', query: m.q({...base, 'what': 'rawvalues'})))['text'] ?? ''}';
    } catch (_) {}
    if (!mounted) return;
    setState(() => out = null);
    final f = await chartForm(context, m, 'Upgrade ${r['name']}', true, release: '${r['name']}', chart: '${r['chartName'] ?? ''}', namespace: '${r['namespace']}', values: cur.trim().isNotEmpty ? cur : '# values to set, e.g.\n# replicaCount: 2\n');
    if (f == null || !mounted) return;
    await _change({'act': 'upgrade', ...f}, 'Upgrade');
  }

  Future<void> rollback() async {
    setState(() => out = 'loading the history…');
    Map<String, dynamic> h;
    try {
      h = asMap(await m.api.get('/api/k8s/helm/show', query: m.q({...base, 'what': 'history'})));
    } catch (e) {
      if (mounted) setState(() => out = '$e');
      return;
    }
    if (!mounted) return;
    setState(() => out = '${h['text'] ?? ''}');
    final older = mapList(h['revisions']).where((x) => x['revision'] != r['revision']).toList().reversed.toList();
    if (older.isEmpty) return toast(context, 'This release has no other revision to go back to.', error: true);
    int? rev = (older.first['revision'] as num?)?.toInt();
    final ok = await showForm<bool>(context, title: 'Roll back ${r['name']}', builder: (ctx) => StatefulBuilder(builder: (ctx, set) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Text('Now at revision ${r['revision']}. Pick the revision to go back to: helm makes a new revision with its chart and values.', style: TextStyle(color: Nx.of(ctx).text2)),
              const Gap(10),
              Pick<int>(label: 'Revision', value: rev, items: [for (final x in older) ((x['revision'] as num).toInt(), '${x['revision']} · ${x['chart']} · ${x['updated']} · ${x['status']}')], onChanged: (v) => set(() => rev = v)),
              const Gap(14),
              FilledButton(style: FilledButton.styleFrom(backgroundColor: Nx.of(ctx).bad), onPressed: () => Navigator.pop(ctx, true), child: const Text('Roll back')),
            ])));
    if (ok == true && rev != null && mounted) await _change({'act': 'rollback', ...base, 'revision': rev}, 'Rollback');
  }

  Future<void> uninstall() async {
    if (!await confirm(context, 'Uninstall release', message: 'Uninstall ${r['name']} from ${r['namespace']}? Every resource of the release is deleted (persistent volume claims may stay).', ok: 'Uninstall', danger: true)) return;
    if (mounted) await _change({'act': 'uninstall', ...base}, 'Uninstall');
  }

  Future<void> _change(Map<String, dynamic> body, String what) async {
    setState(() => out = '$what…');
    try {
      final x = asMap(await m.api.post('/api/k8s/helm/change', {...m.scope, ...body}));
      if (!mounted) return;
      setState(() => out = '${x['text'] ?? ''}');
      toast(context, x['ok'] == true ? '$what: done' : '$what failed', error: x['ok'] != true);
      if (x['ok'] == true) widget.onChanged();
    } catch (e) {
      if (!mounted) return;
      setState(() => out = '$e');
      toast(context, '$what failed', error: true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListView(
      padding: EdgeInsets.all(pagePadding(context)),
      children: [
        Text('${r['name']}', style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600)),
        KV('Namespace', '${r['namespace'] ?? ''}'),
        KV('Revision', '${r['revision'] ?? ''}'),
        KV('Status', '${r['status'] ?? ''}'),
        KV('Chart', '${r['chart'] ?? ''}'),
        KV('App version', '${r['appVersion'] ?? ''}'),
        KV('Updated', '${r['updated'] ?? ''}'),
        const Gap(10),
        Wrap(spacing: 8, runSpacing: 8, children: [
          OutlinedButton(onPressed: () => show('status'), child: const Text('Status')),
          OutlinedButton(onPressed: () => show('values'), child: const Text('Values')),
          OutlinedButton(onPressed: () => show('allvalues'), child: const Text('All values')),
          OutlinedButton(onPressed: () => show('history'), child: const Text('History')),
          OutlinedButton.icon(onPressed: upgrade, icon: const Icon(Icons.upgrade, size: 18), label: const Text('Upgrade…')),
          OutlinedButton.icon(onPressed: rollback, icon: const Icon(Icons.history, size: 18), label: const Text('Rollback…')),
          OutlinedButton.icon(style: OutlinedButton.styleFrom(foregroundColor: nx.bad), onPressed: uninstall, icon: const Icon(Icons.delete_outline, size: 18), label: const Text('Uninstall')),
        ]),
        if (out != null) ...[
          const Gap(12),
          Row(children: [const Spacer(), IconButton(icon: const Icon(Icons.copy, size: 18), tooltip: 'Copy', onPressed: () => copyText(context, out!))]),
          MonoBlock(out!),
        ],
      ],
    );
  }
}

/// Runs a helm change; shows the output; answers whether it worked.
Future<bool> helmChange(BuildContext context, K8sModel m, Map<String, dynamic> body, String what) async {
  try {
    final x = asMap(await m.api.post('/api/k8s/helm/change', {...m.scope, ...body}));
    if (!context.mounted) return x['ok'] == true;
    await TextPage.show(context, x['ok'] == true ? '$what: done' : '$what failed', '${x['text'] ?? ''}');
    return x['ok'] == true;
  } catch (e) {
    if (context.mounted) toast(context, '$what failed: $e', error: true);
    return false;
  }
}

/// The install / upgrade form; answers the body's fields.
Future<Map<String, dynamic>?> chartForm(BuildContext context, K8sModel m, String title, bool upgrade, {required String release, required String chart, required String namespace, required String values}) async {
  final rel = TextEditingController(text: release), ch = TextEditingController(text: chart), nsC = TextEditingController(text: namespace);
  final version = TextEditingController(), file = TextEditingController(), vals = TextEditingController(text: values);
  var createNs = true, reuse = false;
  List<Map<String, dynamic>> found = [];
  String? error;
  final ok = await showForm<bool>(context, title: title, builder: (ctx) => StatefulBuilder(builder: (ctx, set) {
        Future<void> search() async {
          try {
            final r = mapList(asMap(await m.api.get('/api/k8s/helm/search', query: m.q({'q': ch.text})))['charts']);
            if (r.isEmpty) {
              if (ctx.mounted) toast(ctx, 'No chart found in your repositories (add one with Repositories, then update them).', error: true);
              return;
            }
            set(() {
              found = r;
              ch.text = '${r.first['name']}';
            });
          } catch (e) {
            if (ctx.mounted) toast(ctx, '$e', error: true);
          }
        }

        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          TextField(controller: rel, readOnly: upgrade, autocorrect: false, decoration: const InputDecoration(labelText: 'Release name')),
          const Gap(10),
          Row(children: [
            Expanded(child: TextField(controller: ch, autocorrect: false, decoration: const InputDecoration(labelText: 'Chart', helperText: 'repo/chart, a folder or .tgz of the server, or an oci:// URL', helperMaxLines: 2))),
            const SizedBox(width: 6),
            OutlinedButton(onPressed: search, child: const Text('Search')),
          ]),
          if (found.isNotEmpty) ...[
            const Gap(6),
            Pick<String>(label: 'Found', value: ch.text, items: [for (final c in found) ('${c['name']}', '${c['name']}  ${c['version']} (app ${c['appVersion']})')], onChanged: (v) => set(() => ch.text = v)),
          ],
          const Gap(10),
          Row(children: [
            Expanded(child: TextField(controller: nsC, readOnly: upgrade, autocorrect: false, decoration: const InputDecoration(labelText: 'Namespace'))),
            const SizedBox(width: 8),
            Expanded(child: TextField(controller: version, autocorrect: false, decoration: const InputDecoration(labelText: 'Chart version', hintText: 'empty: the latest'))),
          ]),
          if (!upgrade) CheckboxListTile(contentPadding: EdgeInsets.zero, value: createNs, onChanged: (v) => set(() => createNs = v ?? false), title: const Text('Create the namespace when it does not exist')),
          const Gap(6),
          TextField(controller: file, autocorrect: false, decoration: const InputDecoration(labelText: 'Values file of the server (optional)')),
          if (upgrade) CheckboxListTile(contentPadding: EdgeInsets.zero, value: reuse, onChanged: (v) => set(() => reuse = v ?? false), title: const Text('Reuse the release\'s values (--reuse-values), then apply the ones below')),
          const Gap(10),
          TextField(
            controller: vals,
            minLines: 6,
            maxLines: 16,
            autocorrect: false,
            enableSuggestions: false,
            style: const TextStyle(fontFamily: mono, fontSize: 12.5),
            decoration: const InputDecoration(labelText: 'Values (YAML, applied after the file)', alignLabelWithHint: true),
          ),
          if (error != null) ...[const Gap(8), Text(error!, style: TextStyle(color: Nx.of(ctx).bad))],
          const Gap(14),
          FilledButton(
            onPressed: () {
              if (ch.text.trim().isEmpty || nsC.text.trim().isEmpty) return set(() => error = 'Type the chart and the namespace.');
              if (!upgrade && !RegExp(r'^[a-z0-9][a-z0-9.-]{0,52}$').hasMatch(rel.text)) {
                return set(() => error = "The release name must be lowercase letters, digits, '-' or '.', at most 53 characters.");
              }
              Navigator.pop(ctx, true);
            },
            child: Text(upgrade ? 'Upgrade' : 'Install'),
          ),
        ]);
      }));
  if (ok != true) return null;
  return {
    'release': rel.text,
    'chart': ch.text,
    'namespace': nsC.text,
    'version': version.text,
    'file': file.text,
    'values': vals.text,
    if (!upgrade) 'createNamespace': createNs,
    if (upgrade) 'reuse': reuse,
  };
}

/// The chart repositories: list, add, remove, update all.
Future<void> showRepos(BuildContext context, K8sModel m) {
  return Navigator.of(context).push(MaterialPageRoute(builder: (_) => _ReposPage(m: m)));
}

class _ReposPage extends StatefulWidget {
  const _ReposPage({required this.m});
  final K8sModel m;
  @override
  State<_ReposPage> createState() => _ReposPageState();
}

class _ReposPageState extends State<_ReposPage> {
  final _key = GlobalKey<AsyncViewState<List<Map<String, dynamic>>>>();
  final name = TextEditingController(), url = TextEditingController();
  String msg = '';

  Future<void> _run(Map<String, dynamic> body) async {
    setState(() => msg = 'working…');
    try {
      final t = '${asMap(await widget.m.api.post('/api/k8s/helm/repos', {...widget.m.scope, ...body}))['text'] ?? ''}';
      if (mounted) setState(() => msg = t);
    } catch (e) {
      if (mounted) setState(() => msg = '$e');
    }
    _key.currentState?.reload();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return NxPage(
      title: 'Chart repositories',
      actions: [PageAction(Icons.sync, 'Update all (helm repo update)', () => _run({'act': 'update'}), primary: true)],
      body: ListView(
        padding: EdgeInsets.all(pagePadding(context)),
        children: [
          AsyncView<List<Map<String, dynamic>>>(
            key: _key,
            load: () async => mapList(asMap(await widget.m.api.get('/api/k8s/helm/repos', query: widget.m.q()))['repos']),
            builder: (context, repos, _) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              if (repos.isEmpty) Text('No repository yet. Add one below (for example bitnami, https://charts.bitnami.com/bitnami).', style: TextStyle(color: nx.muted)),
              for (final r in repos)
                Card(
                  margin: const EdgeInsets.symmetric(vertical: 4),
                  child: ListTile(
                    title: Text('${r['name']}', style: const TextStyle(fontWeight: FontWeight.w600)),
                    subtitle: Text('${r['url']}', overflow: TextOverflow.ellipsis),
                    trailing: TextButton(
                      style: TextButton.styleFrom(foregroundColor: nx.bad),
                      onPressed: () async {
                        if (await confirm(context, 'Remove repository', message: 'Remove the chart repository ${r['name']}? Releases installed from it keep running.', ok: 'Remove', danger: true)) {
                          _run({'act': 'remove', 'name': r['name']});
                        }
                      },
                      child: const Text('Remove'),
                    ),
                  ),
                ),
            ]),
          ),
          const Gap(16),
          Section(title: 'Add a repository', children: [
            TextField(controller: name, autocorrect: false, decoration: const InputDecoration(labelText: 'Name', hintText: 'bitnami')),
            const Gap(8),
            TextField(controller: url, autocorrect: false, keyboardType: TextInputType.url, decoration: const InputDecoration(labelText: 'URL', hintText: 'https://charts.bitnami.com/bitnami')),
            const Gap(10),
            Align(
              alignment: Alignment.centerRight,
              child: FilledButton(
                onPressed: () async {
                  await _run({'act': 'add', 'name': name.text.trim(), 'url': url.text.trim()});
                  name.clear();
                  url.clear();
                },
                child: const Text('Add'),
              ),
            ),
          ]),
          if (msg.isNotEmpty) ...[const Gap(8), MonoBlock(msg)],
        ],
      ),
    );
  }
}
