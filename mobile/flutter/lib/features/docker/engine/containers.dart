// The Containers tab: filter (All / Running / Stopped), search, grouped by compose project (its menu: compose.dart),
// each running container's live stats (stats.dart), bulk selection (Start,
// Stop, Restart, Delete with -f / -v, Delete stopped, Delete all); each container's actions (start, stop, restart,
// pause, unpause, kill, terminal, logs, files, inspect, delete), its detail page (state, ports, mounts, networks, the
// inspect JSON) and the Run form (docker run -d with ports, env, volumes, restart policy).
import 'package:flutter/material.dart';

import '../../../core/prefs.dart';
import '../../../core/responsive.dart';
import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import 'bulk.dart';
import 'engine_controller.dart';
import 'engine_page.dart';
import 'compose.dart';
import 'net.dart';
import 'stats.dart';

const _stateColors = {'running': 'good', 'paused': 'warn', 'restarting': 'warn', 'created': 'accent', 'removing': 'warn', 'dead': 'bad'};

Color containerColor(BuildContext context, EngineController c, J ct) {
  final nx = Nx.of(context);
  final s = str(ct['state']);
  if (s == 'exited' && c.exitCodeOf(ct) != 0) return nx.bad;
  return switch (_stateColors[s]) { 'good' => nx.good, 'warn' => nx.warn, 'accent' => nx.accent2, 'bad' => nx.bad, _ => nx.muted };
}

class ContainersTab extends StatefulWidget {
  const ContainersTab({super.key, required this.c});
  final EngineController c;
  @override
  State<ContainersTab> createState() => _ContainersTabState();
}

class _ContainersTabState extends State<ContainersTab> with AutomaticKeepAliveClientMixin {
  final _search = TextEditingController();
  final _sel = Selection();
  /// all / running / stopped: remembered (Prefs 'docker.containersFilter' / 'podman.…')
  late String _filter = Prefs.str('${widget.c.key}.containersFilter') ?? 'all';

  EngineController get c => widget.c;

  @override
  bool get wantKeepAlive => true;

  @override
  void initState() {
    super.initState();
    c.addListener(_onSearch);
    _onSearch();
    _search.addListener(() => setState(() {}));
  }

  void _onSearch() {
    final req = c.searchRequest;
    if (req == null || req.$1 != 0) return;
    c.searchRequest = null;
    _filter = 'all';
    _search.text = req.$2;
  }

  @override
  void dispose() {
    c.removeListener(_onSearch);
    _search.dispose();
    _sel.dispose();
    super.dispose();
  }

  bool _test(J ct) => switch (_filter) { 'running' => ct['state'] == 'running', 'stopped' => ct['state'] != 'running', _ => true };

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) {
        if (!c.connected) return OfflineView(c: c);
        final all = c.containers;
        _sel.ids.retainWhere((id) => all.any((x) => x['id'] == id));
        final shown = all
            .where((ct) =>
                _test(ct) &&
                matches(_search.text, [ct['name'], ct['image'], ct['state'], ct['status'], ct['project'], shortId(ct['id']), ...asList(ct['ports']).map((p) => p['text'])]))
            .toList()
          ..sort((a, b) {
            final pa = str(a['project']), pb = str(b['project']);
            if (pa.isEmpty != pb.isEmpty) return pa.isEmpty ? 1 : -1;
            final p = pa.compareTo(pb);
            return p != 0 ? p : str(a['name']).compareTo(str(b['name']));
          });
        final shownIds = [for (final x in shown) str(x['id'])];
        final running = all.where((x) => x['state'] == 'running').length;
        // rows: a compose project's header, then its containers
        final rows = <Object>[];
        String? group;
        for (final ct in shown) {
          final p = str(ct['project']);
          if (p.isNotEmpty && p != group) rows.add(p);
          if (p.isEmpty && group != null && group.isNotEmpty) rows.add('');
          group = p;
          rows.add(ct);
        }
        return Column(children: [
          TabToolbar(
            search: _search,
            hint: 'Search name, image, port, project…',
            filters: FilterChips(
              items: [('all', 'All', all.length), ('running', 'Running', running), ('stopped', 'Stopped', all.length - running)],
              value: _filter,
              onChanged: (v) {
                setState(() => _filter = v);
                Prefs.setStr('${c.key}.containersFilter', v);
              },
            ),
            menu: [
              PageAction(Icons.select_all, 'Select all shown', shownIds.isEmpty ? null : () => _sel.setAll(shownIds, true)),
              PageAction(Icons.delete_sweep_outlined, 'Delete stopped…', () => deleteUnusedContainers(context, c)),
              PageAction(Icons.delete_forever_outlined, 'Delete all…', all.isEmpty ? null : () => deleteContainers(context, c, [for (final x in all) str(x['id'])], word: c.cli)),
              PageAction(Icons.refresh, 'Refresh', c.refresh),
            ],
          ),
          BulkBar(selection: _sel, shown: shownIds, actions: [
            ('Start', Icons.play_arrow, false, (ids) => _bulk(context, 'start', ids)),
            ('Stop', Icons.stop, false, (ids) => _bulk(context, 'stop', ids)),
            ('Restart', Icons.restart_alt, false, (ids) => _bulk(context, 'restart', ids)),
            ('Delete', Icons.delete_outline, true, (ids) => deleteContainers(context, c, ids, done: _sel.clear)),
          ]),
          if (c.loading && c.loadedHost != c.hostId) const LinearProgressIndicator(minHeight: 2),
          Expanded(
            child: RefreshIndicator(
              onRefresh: c.refresh,
              child: c.listError != null && all.isEmpty
                  ? ListView(children: [ErrorView(error: c.listError!, onRetry: c.refresh)])
                  : all.isEmpty
                      ? ListView(children: [
                          const Gap(40),
                          EmptyState(
                            icon: Icons.inventory_2_outlined,
                            title: c.loadedHost != c.hostId ? 'Loading…' : 'No containers yet',
                            message: c.loadedHost != c.hostId ? null : 'Run one with the Run button.',
                          ),
                        ])
                      : shown.isEmpty
                          ? ListView(children: const [Gap(40), EmptyState(icon: Icons.search_off, title: 'No containers match')])
                          : LayoutBuilder(builder: (context, box) {
                              final wide = box.maxWidth >= 720;
                              return ListenableBuilder(
                                listenable: _sel,
                                builder: (context, _) => ListView.builder(
                                  padding: const EdgeInsets.only(bottom: 88),
                                  itemCount: rows.length + (wide ? 1 : 0),
                                  itemBuilder: (context, i) {
                                    if (wide && i == 0) return const _WideHeader();
                                    final r = rows[wide ? i - 1 : i];
                                    if (r is String) return _ProjectHeader(project: r, c: c, sel: _sel, ids: [for (final x in shown.where((x) => str(x['project']) == r)) str(x['id'])]);
                                    return ContainerTile(c: c, ct: r as J, sel: _sel, wide: wide);
                                  },
                                ),
                              );
                            }),
            ),
          ),
        ]);
      },
    );
  }

  Future<void> _bulk(BuildContext context, String act, List<String> ids) =>
      openBulk(context, action: containerBulk(c, act), ids: ids, label: (id) => str(c.container(id)?['name'] ?? shortId(id)), one: 'container', many: 'containers', done: () {
        _sel.clear();
        c.afterChange();
      });
}

class _WideHeader extends StatelessWidget {
  const _WideHeader();
  @override
  Widget build(BuildContext context) {
    final st = TextStyle(color: Nx.of(context).muted, fontSize: 12, fontWeight: FontWeight.w600);
    return Padding(
      padding: const EdgeInsets.fromLTRB(56, 6, 12, 4),
      child: Row(children: [
        Expanded(flex: 4, child: Text('NAME', style: st)),
        Expanded(flex: 4, child: Text('IMAGE', style: st)),
        Expanded(flex: 3, child: Text('STATE', style: st)),
        Expanded(flex: 3, child: Text('PORTS', style: st)),
        const SizedBox(width: 196),
      ]),
    );
  }
}

class _ProjectHeader extends StatelessWidget {
  const _ProjectHeader({required this.project, required this.c, required this.sel, required this.ids});
  final String project;
  final EngineController c;
  final Selection sel;
  final List<String> ids;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (project.isEmpty) {
      return Padding(padding: const EdgeInsets.fromLTRB(16, 12, 16, 2), child: Text('Without a project', style: TextStyle(color: nx.muted, fontSize: 12.5, fontWeight: FontWeight.w600)));
    }
    final all = ids.isNotEmpty && ids.every(sel.has);
    return Padding(
      padding: const EdgeInsets.fromLTRB(4, 8, 12, 0),
      child: Row(children: [
        Checkbox(value: all, onChanged: (v) => sel.setAll(ids, v == true)),
        Icon(Icons.layers_outlined, size: 16, color: nx.accent2),
        const Gap.h(6),
        Expanded(child: Text('Compose project $project', style: TextStyle(color: nx.text2, fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
        Text('${ids.length}', style: TextStyle(color: nx.muted)),
        IconButton(icon: const Icon(Icons.more_vert, size: 20), tooltip: 'Compose: up, pull, restart, down, logs', onPressed: () => showComposeActions(context, c, project)),
      ]),
    );
  }
}

/// A container: a card on a phone, a row of a table on a wide screen.
class ContainerTile extends StatelessWidget {
  const ContainerTile({super.key, required this.c, required this.ct, required this.sel, required this.wide});
  final EngineController c;
  final J ct;
  final Selection sel;
  final bool wide;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final id = str(ct['id']);
    final busy = c.pending.contains(id);
    final color = containerColor(context, c, ct);
    final state = str(ct['state']);
    final ports = [for (final p in asList(ct['ports'])) str(p['text'])];
    final selected = sel.has(id);
    final stats = state == 'running' ? c.statsOf(id) : null;
    void open() => sel.active ? sel.toggle(id) : openContainer(context, c, id);
    final check = SizedBox(
      width: 40,
      child: (wide || sel.active) ? Checkbox(value: selected, onChanged: (_) => sel.toggle(id)) : Icon(Icons.circle, size: 10, color: color),
    );
    final lifecycle = <Widget>[
      if (state == 'running')
        _iconBtn(Icons.stop, 'Stop', busy ? null : () => containerAction(context, c, ct, 'stop'))
      else if (state == 'paused')
        _iconBtn(Icons.play_arrow, 'Unpause', busy ? null : () => containerAction(context, c, ct, 'unpause'))
      else
        _iconBtn(Icons.play_arrow, 'Start', busy ? null : () => containerAction(context, c, ct, 'start')),
      _iconBtn(Icons.article_outlined, 'Logs', busy ? null : () => openLogs(context, c, id)),
      if (state == 'running') _iconBtn(Icons.terminal, 'Terminal', busy ? null : () => openTerminal(context, c, id)),
      _iconBtn(Icons.more_vert, 'More', () => showContainerActions(context, c, ct)),
    ];
    final name = Row(children: [
      Flexible(child: Text(str(ct['name']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
      if (str(ct['project']).isNotEmpty) ...[const Gap.h(6), Flexible(child: Tag(str(ct['project'])))],
    ]);
    final stateW = Row(mainAxisSize: MainAxisSize.min, children: [
      if (busy) const Padding(padding: EdgeInsets.only(right: 6), child: SizedBox(width: 12, height: 12, child: CircularProgressIndicator(strokeWidth: 2))),
      Flexible(child: StatusChip(state, color: color)),
    ]);
    if (wide) {
      return Material(
        color: selected ? nx.accentSoft : Colors.transparent,
        child: InkWell(
          onTap: open,
          onLongPress: () => sel.toggle(id),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(8, 4, 8, 4),
            child: Row(children: [
              check,
              Expanded(flex: 4, child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [name, Text(shortId(id), style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted))])),
              Expanded(flex: 4, child: Text(str(ct['image']), style: const TextStyle(fontFamily: mono, fontSize: 12.5), overflow: TextOverflow.ellipsis)),
              Expanded(
                flex: 3,
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  stateW,
                  Text(str(ct['status']), style: TextStyle(fontSize: 12, color: nx.muted), overflow: TextOverflow.ellipsis),
                  if (stats != null) StatsLine(stats),
                ]),
              ),
              Expanded(flex: 3, child: Text(ports.isEmpty ? '-' : ports.join('  '), style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text2), maxLines: 2, overflow: TextOverflow.ellipsis)),
              SizedBox(width: 196, child: Row(mainAxisAlignment: MainAxisAlignment.end, children: lifecycle)),
            ]),
          ),
        ),
      );
    }
    return Card(
      color: selected ? nx.accentSoft : null,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: open,
        onLongPress: () => sel.toggle(id),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(4, 8, 4, 2),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [check, Expanded(child: name), const Gap.h(6), stateW, const Gap.h(8)]),
            Padding(
              padding: const EdgeInsets.only(left: 40, right: 8, top: 2),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(str(ct['image']), style: const TextStyle(fontFamily: mono, fontSize: 12.5), overflow: TextOverflow.ellipsis),
                Text([str(ct['status']), if (ports.isNotEmpty) ports.join('  '), ago(ct['created'])].where((s) => s.isNotEmpty).join(' · '),
                    style: TextStyle(fontSize: 12, color: nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
                if (stats != null) Padding(padding: const EdgeInsets.only(top: 2), child: StatsLine(stats)),
              ]),
            ),
            Row(mainAxisAlignment: MainAxisAlignment.end, children: lifecycle),
          ]),
        ),
      ),
    );
  }

  static Widget _iconBtn(IconData icon, String tip, VoidCallback? onPressed) => IconButton(icon: Icon(icon, size: 20), tooltip: tip, onPressed: onPressed);
}

// ---------------------------------------------------------------- actions

const _done = {'start': 'started', 'stop': 'stopped', 'restart': 'restarted', 'pause': 'paused', 'unpause': 'unpaused', 'kill': 'killed'};

Future<void> containerAction(BuildContext context, EngineController c, J ct, String act) async {
  final id = str(ct['id']);
  if (act == 'kill' && !await confirm(context, 'Kill ${ct['name']}?', message: 'SIGKILL: the processes stop at once, without cleaning up.', ok: 'Kill', danger: true)) return;
  final ok = await c.busy(id, () => c.api!.post('${c.containerUrl(id)}/$act').then((_) => true));
  if (ok == true && context.mounted) toast(context, '${ct['name']} ${_done[act] ?? act}');
  c.refresh();
}

void showContainerActions(BuildContext context, EngineController c, J ct) {
  final id = str(ct['id']);
  final s = str(ct['state']);
  final running = s == 'running', paused = s == 'paused';
  showActions(context, title: str(ct['name']), actions: [
    if (!running && !paused) PageAction(Icons.play_arrow, 'Start', () => containerAction(context, c, ct, 'start')),
    if (paused) PageAction(Icons.play_arrow, 'Unpause', () => containerAction(context, c, ct, 'unpause')),
    if (running || paused) PageAction(Icons.stop, 'Stop', () => containerAction(context, c, ct, 'stop')),
    if (!paused) PageAction(Icons.restart_alt, 'Restart', () => containerAction(context, c, ct, 'restart')),
    if (running) PageAction(Icons.pause, 'Pause', () => containerAction(context, c, ct, 'pause')),
    if (running || paused) PageAction(Icons.dangerous_outlined, 'Kill', () => containerAction(context, c, ct, 'kill')),
    if (running) PageAction(Icons.terminal, 'Terminal…', () => openTerminalForm(context, c, id)),
    PageAction(Icons.article_outlined, 'Logs', () => openLogs(context, c, id)),
    PageAction(Icons.folder_outlined, 'Files', () => c.showFiles('c:$id')),
    PageAction(Icons.info_outline, 'Inspect', () => openContainer(context, c, id)),
    PageAction(Icons.delete_outline, 'Delete…', () => deleteContainers(context, c, [id], preset: {'force': EngineController.isLive(ct)}), primary: true),
  ]);
}

/// Back to the engine page (from a detail page), then [then].
void _toRoot(BuildContext context) => Navigator.of(context).popUntil((r) => r.isFirst);

Future<void> openTerminal(BuildContext context, EngineController c, String cid, {String command = '', String user = ''}) async {
  final s = await c.busy(cid, () => c.api!.post('${c.containerUrl(cid)}/terminal', {'command': command, 'user': user}));
  if (s is Map && context.mounted) {
    _toRoot(context);
    c.showSession(s.cast<String, dynamic>());
  }
}

Future<void> openLogs(BuildContext context, EngineController c, String cid) async {
  final s = await c.busy(cid, () => c.api!.post('${c.containerUrl(cid)}/logs'));
  if (s is Map && context.mounted) {
    _toRoot(context);
    c.showSession(s.cast<String, dynamic>());
  }
}

/// A terminal with another command or user (docker exec -it [-u USER] CMD).
Future<void> openTerminalForm(BuildContext context, EngineController c, String cid) async {
  final cmd = TextEditingController();
  final user = TextEditingController();
  final ok = await showForm<bool>(context, title: 'Terminal in ${c.container(cid)?['name'] ?? shortId(cid)}', builder: (ctx) {
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Field('Command', cmd, hint: 'empty: bash, or sh', mono: true),
      Field('User', user, hint: 'empty: the image\'s user (e.g. root or 1000:1000)', mono: true),
      FormButtons(ok: 'Open', onOk: () => Navigator.pop(ctx, true)),
    ]);
  });
  if (ok == true && context.mounted) await openTerminal(context, c, cid, command: cmd.text.trim(), user: user.text.trim());
}

/// The bulk actions of containers (the server's bulk route, 2 ids per call for the progress and Cancel).
BulkAction containerBulk(EngineController c, String name) {
  String? gone(String id) => c.container(id) == null ? 'gone' : null;
  Future<List<BulkResult>> via(String action, List<String> ids, [Map<String, bool> o = const {}]) async =>
      (await c.bulk(action, ids, o)).map(BulkResult.of).toList();
  switch (name) {
    case 'start':
      return BulkAction(
        name: 'start',
        label: 'Start',
        verb: 'Starting',
        chunk: 2,
        applies: (id, o) => gone(id) ?? (c.container(id)!['state'] == 'running' ? 'already running' : c.container(id)!['state'] == 'paused' ? 'paused: use Unpause' : true),
        runMany: (ids, o) => via('container.start', ids),
      );
    case 'stop':
      return BulkAction(name: 'stop', label: 'Stop', verb: 'Stopping', chunk: 2, applies: (id, o) => EngineController.isLive(c.container(id)) ? true : 'not running', runMany: (ids, o) => via('container.stop', ids));
    case 'restart':
      return BulkAction(
        name: 'restart',
        label: 'Restart',
        verb: 'Restarting',
        chunk: 2,
        applies: (id, o) => gone(id) ?? (c.container(id)!['state'] == 'paused' ? 'paused: use Unpause' : true),
        runMany: (ids, o) => via('container.restart', ids),
      );
    default:
      return BulkAction(
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        chunk: 2,
        subtitle: 'Deleted containers cannot be brought back; their images and named volumes stay.',
        options: const [
          BulkOption('force', 'Force: stop running containers first (-f)', tip: 'Without it, running containers are skipped'),
          BulkOption('volumes', 'Also delete their anonymous volumes (-v)', tip: 'Named volumes always stay'),
        ],
        applies: (id, o) => gone(id) ?? (EngineController.isLive(c.container(id)) && o['force'] != true ? 'running: tick Force to stop and delete it' : true),
        warn: (id, o) => EngineController.isLive(c.container(id)) && o['force'] == true ? 'running: it is stopped first' : null,
        detail: (id, o) => c.container(id)?['image']?.toString(),
        notes: (ids, o) {
          final projects = {for (final id in ids) str(c.container(id)?['project'])}..remove('');
          return projects.isEmpty ? const [] : ['Part of compose project${projects.length > 1 ? 's' : ''} ${projects.join(', ')}: compose up makes them again.'];
        },
        runMany: (ids, o) => via('container.delete', ids, {'force': o['force'] == true, 'volumes': o['volumes'] == true}),
      );
  }
}

Future<void> deleteContainers(BuildContext context, EngineController c, List<String> ids, {String? word, Map<String, bool>? preset, VoidCallback? done}) => openBulk(
      context,
      action: containerBulk(c, 'delete'),
      ids: ids,
      word: word,
      preset: preset,
      label: (id) => str(c.container(id)?['name'] ?? shortId(id)),
      one: 'container',
      many: 'containers',
      done: () {
        done?.call();
        c.afterChange();
      },
    );

Future<void> deleteUnusedContainers(BuildContext context, EngineController c) {
  final ids = [for (final x in c.containers.where((x) => !EngineController.isLive(x))) str(x['id'])];
  if (ids.isEmpty) {
    toast(context, 'No stopped containers.');
    return Future.value();
  }
  return deleteContainers(context, c, ids);
}

// ---------------------------------------------------------------- detail

void openContainer(BuildContext context, EngineController c, String id) {
  Navigator.of(context).push(MaterialPageRoute(builder: (_) => ContainerPage(c: c, id: id)));
}

class ContainerPage extends StatefulWidget {
  const ContainerPage({super.key, required this.c, required this.id});
  final EngineController c;
  final String id;
  @override
  State<ContainerPage> createState() => _ContainerPageState();
}

class _ContainerPageState extends State<ContainerPage> {
  J? _inspect;
  Object? _error;
  bool _json = false;

  EngineController get c => widget.c;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final d = asMap(await c.api!.get(c.containerUrl(widget.id)));
      if (mounted) setState(() => _inspect = d);
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  @override
  Widget build(BuildContext context) {
    return LiveHold(
      onChange: c.hold,
      child: ListenableBuilder(
        listenable: c,
        builder: (context, _) {
          final ct = c.container(widget.id);
          final nx = Nx.of(context);
          if (ct == null) {
            return const NxPage(title: 'Container', body: EmptyState(icon: Icons.inventory_2_outlined, title: 'This container is gone'));
          }
          final state = str(ct['state']);
          final running = state == 'running', paused = state == 'paused';
          final busy = c.pending.contains(widget.id);
          final mounts = asList(_inspect?['Mounts']);
          return NxPage(
            title: str(ct['name']),
            subtitle: '${shortId(ct['id'])} · $state',
            actions: [
              PageAction(Icons.refresh, 'Refresh', () {
                c.refresh();
                _load();
              }),
              PageAction(Icons.delete_outline, 'Delete', () => deleteContainers(context, c, [widget.id], preset: {'force': EngineController.isLive(ct)}, done: () {
                    if (context.mounted) Navigator.of(context).maybePop();
                  })),
            ],
            body: RefreshIndicator(
              onRefresh: () async {
                await c.refresh();
                await _load();
              },
              child: ListView(padding: const EdgeInsets.only(bottom: 24), children: [
                Section(children: [
                  Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
                    StatusChip(state, color: containerColor(context, c, ct)),
                    if (busy) const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)),
                    if (!running && !paused) FilledButton.tonalIcon(onPressed: busy ? null : () => containerAction(context, c, ct, 'start'), icon: const Icon(Icons.play_arrow), label: const Text('Start')),
                    if (paused) FilledButton.tonalIcon(onPressed: busy ? null : () => containerAction(context, c, ct, 'unpause'), icon: const Icon(Icons.play_arrow), label: const Text('Unpause')),
                    if (running || paused) OutlinedButton.icon(onPressed: busy ? null : () => containerAction(context, c, ct, 'stop'), icon: const Icon(Icons.stop), label: const Text('Stop')),
                    if (!paused) OutlinedButton.icon(onPressed: busy ? null : () => containerAction(context, c, ct, 'restart'), icon: const Icon(Icons.restart_alt), label: const Text('Restart')),
                    if (running) OutlinedButton.icon(onPressed: busy ? null : () => containerAction(context, c, ct, 'pause'), icon: const Icon(Icons.pause), label: const Text('Pause')),
                    if (running || paused)
                      OutlinedButton.icon(
                        style: OutlinedButton.styleFrom(foregroundColor: nx.bad),
                        onPressed: busy ? null : () => containerAction(context, c, ct, 'kill'),
                        icon: const Icon(Icons.dangerous_outlined),
                        label: const Text('Kill'),
                      ),
                  ]),
                  const Gap(8),
                  Wrap(spacing: 8, runSpacing: 8, children: [
                    if (running) OutlinedButton.icon(onPressed: () => openTerminal(context, c, widget.id), icon: const Icon(Icons.terminal), label: const Text('Terminal')),
                    if (running) OutlinedButton.icon(onPressed: () => openTerminalForm(context, c, widget.id), icon: const Icon(Icons.tune), label: const Text('Terminal as…')),
                    OutlinedButton.icon(onPressed: () => openLogs(context, c, widget.id), icon: const Icon(Icons.article_outlined), label: const Text('Logs')),
                    OutlinedButton.icon(
                      onPressed: () {
                        Navigator.of(context).popUntil((r) => r.isFirst);
                        c.showFiles('c:${widget.id}');
                      },
                      icon: const Icon(Icons.folder_outlined),
                      label: const Text('Files'),
                    ),
                  ]),
                ]),
                if (running) Section(title: 'Usage', children: [StatsCard(c: c, id: widget.id)]),
                Section(title: 'Container', children: [
                  KV('Name', str(ct['name'])),
                  KV('Status', str(ct['status'])),
                  KV('Image', str(ct['image']), mono: true, copy: true),
                  KV('ID', str(ct['id']), mono: true, copy: true),
                  KV('Created', ago(ct['created'])),
                  if (str(ct['project']).isNotEmpty) KV('Compose project', str(ct['project'])),
                  if (asList(ct['ports']).isNotEmpty) KV('Ports', [for (final p in asList(ct['ports'])) str(p['text'])].join('\n'), mono: true),
                  if (strList(ct['networks']).isNotEmpty) KV('Networks', strList(ct['networks']).join(', ')),
                  if (_inspect != null) ...[
                    if (str(asMap(_inspect!['Config'])['Cmd']).isNotEmpty) KV('Command', strList(asMap(_inspect!['Config'])['Cmd']).join(' '), mono: true),
                    if (str(asMap(_inspect!['HostConfig'])['RestartPolicy']).isNotEmpty) KV('Restart', str(asMap(asMap(_inspect!['HostConfig'])['RestartPolicy'])['Name'])),
                    if (str(asMap(_inspect!['State'])['StartedAt']).isNotEmpty) KV('Started', str(asMap(_inspect!['State'])['StartedAt'])),
                  ],
                ]),
                Section(title: 'Mounts', children: [
                  if (_inspect == null && _error == null) const LinearProgressIndicator(minHeight: 2),
                  if (_error != null) Text('$_error', style: TextStyle(color: nx.bad)),
                  if (_inspect != null && mounts.isEmpty) Text('No volumes or folders mounted.', style: TextStyle(color: nx.muted)),
                  for (final m in mounts)
                    ListTile(
                      contentPadding: EdgeInsets.zero,
                      dense: true,
                      leading: Tag(str(m['Type'])),
                      title: Text(m['Type'] == 'volume' ? str(c.volume(str(m['Name'])) == null ? m['Name'] : EngineController.volumeLabel(c.volume(str(m['Name']))!)) : str(m['Source']),
                          style: const TextStyle(fontFamily: mono, fontSize: 12.5), overflow: TextOverflow.ellipsis),
                      subtitle: Text('→ ${m['Destination']} · ${m['RW'] == false ? 'read-only' : 'read-write'}'),
                      trailing: m['Type'] == 'volume' && str(m['Name']).isNotEmpty ? const Icon(Icons.chevron_right) : null,
                      onTap: m['Type'] == 'volume' && str(m['Name']).isNotEmpty
                          ? () {
                              Navigator.of(context).popUntil((r) => r.isFirst);
                              c.search(2, str(m['Name']));
                            }
                          : null,
                    ),
                ]),
                if (_inspect != null)
                  Section(
                    title: 'Inspect (JSON)',
                    trailing: TextButton(onPressed: () => setState(() => _json = !_json), child: Text(_json ? 'Hide' : 'Show')),
                    children: [
                      if (_json) ...[
                        Align(alignment: Alignment.centerRight, child: TextButton.icon(onPressed: () => copyText(context, prettyJson(_inspect)), icon: const Icon(Icons.copy, size: 16), label: const Text('Copy'))),
                        MonoBlock(prettyJson(_inspect), maxHeight: 480),
                      ],
                    ],
                  ),
              ]),
            ),
          );
        },
      ),
    );
  }
}

// ---------------------------------------------------------------- run

/// `docker run -d …`: image, name, ports, env, volumes (an existing one at a path), command, restart, -it, --rm.
Future<void> openRunForm(BuildContext context, EngineController c, {String image = ''}) {
  return showForm(context, title: 'Run a container', builder: (ctx) => _RunForm(c: c, image: image));
}

String shellQuote(String s) => RegExp('[\\s"\'\$`\\\\]').hasMatch(s) ? "'${s.replaceAll("'", "'\\''")}'" : s;

class _RunForm extends StatefulWidget {
  const _RunForm({required this.c, required this.image});
  final EngineController c;
  final String image;
  @override
  State<_RunForm> createState() => _RunFormState();
}

class _RunFormState extends State<_RunForm> {
  late final _image = TextEditingController(text: widget.image);
  final _name = TextEditingController();
  final _ports = TextEditingController();
  final _env = TextEditingController();
  final _vols = TextEditingController();
  final _cmd = TextEditingController();
  final _volPath = TextEditingController();
  String _restart = 'no';
  String _volPick = '';
  bool _ro = false, _it = false, _rm = false, _busy = false;
  String? _error;

  EngineController get c => widget.c;

  List<String> _lines(TextEditingController t) => t.text.split(RegExp(r'\r?\n')).map((l) => l.trim()).where((l) => l.isNotEmpty).toList();

  String get _preview => [
        '${c.cli} run -d',
        if (_name.text.trim().isNotEmpty) '--name ${shellQuote(_name.text.trim())}',
        for (final p in _ports.text.split(RegExp(r'[\s,]+')).where((p) => p.isNotEmpty)) '-p $p',
        for (final l in _lines(_env)) '-e ${shellQuote(l)}',
        for (final l in _lines(_vols)) '-v ${shellQuote(l)}',
        if (_restart != 'no') '--restart $_restart',
        if (_it) '-it',
        if (_rm && _restart == 'no') '--rm',
        _image.text.trim().isEmpty ? '<image>' : _image.text.trim(),
        _cmd.text.trim(),
      ].where((s) => s.isNotEmpty).join(' ');

  void _addVolume() {
    if (_volPick.isEmpty) return setState(() => _error = 'Pick a volume first.');
    final dest = _volPath.text.trim();
    if (!dest.startsWith('/')) return setState(() => _error = 'Mount the volume at an absolute path in the container, e.g. /data.');
    final line = '$_volPick:$dest${_ro ? ':ro' : ''}';
    final cur = _vols.text.trimRight();
    _vols.text = cur.isEmpty ? line : '$cur\n$line';
    setState(() {
      _volPick = '';
      _volPath.clear();
      _ro = false;
      _error = null;
    });
  }

  Future<void> _submit() async {
    if (_image.text.trim().isEmpty) return setState(() => _error = 'Give an image, e.g. nginx:latest');
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final r = asMap(await c.api!.post('${c.base()}/containers', {
        'image': _image.text,
        'name': _name.text,
        'ports': _ports.text,
        'env': _env.text,
        'volumes': _vols.text,
        'command': _cmd.text,
        'restart': _restart,
        'interactive': _it,
        'autoRemove': _rm,
      }));
      if (!mounted) return;
      Navigator.pop(context);
      toast(context, '${_name.text.trim().isEmpty ? _image.text.trim() : _name.text.trim()} is running');
      for (final w in strList(r['warnings'])) {
        toast(context, w);
      }
      c.refresh();
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    void upd(_) => setState(() {});
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Field('Image', _image, hint: 'nginx:latest', mono: true, onChanged: upd),
      Field('Name', _name, hint: '${c.name} picks one', onChanged: upd),
      Field('Ports', _ports, hint: '8080:80 443:443', mono: true, onChanged: upd),
      Field('Environment (one KEY=value per line)', _env, lines: 4, mono: true, onChanged: upd),
      Field('Volumes (one per line: name-or-path:/in/container[:ro])', _vols, lines: 4, mono: true, onChanged: upd),
      if (c.volumes.isNotEmpty)
        Container(
          padding: const EdgeInsets.fromLTRB(10, 10, 10, 0),
          margin: const EdgeInsets.only(bottom: 10),
          decoration: BoxDecoration(border: Border.all(color: nx.line), borderRadius: BorderRadius.circular(10)),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Pick<String>('Add an existing volume', _volPick, [
              ('', 'Pick a volume…'),
              for (final v in c.volumes) (str(v['name']), '${EngineController.volumeLabel(v)}${v['kind'] != 'local' ? ' (${v['kind']})' : ''}'),
            ], (v) => setState(() => _volPick = v)),
            Field('At (path in the container)', _volPath, hint: '/data', mono: true),
            Wrap(alignment: WrapAlignment.spaceBetween, crossAxisAlignment: WrapCrossAlignment.center, children: [
              Row(mainAxisSize: MainAxisSize.min, children: [Checkbox(value: _ro, onChanged: (v) => setState(() => _ro = v == true)), const Text('read-only')]),
              TextButton.icon(onPressed: _addVolume, icon: const Icon(Icons.add), label: const Text('Add volume')),
            ]),
          ]),
        ),
      Field('Command (optional)', _cmd, mono: true, onChanged: upd),
      Pick<String>('Restart', _restart, const [('no', 'No'), ('always', 'Always'), ('unless-stopped', 'Unless stopped'), ('on-failure', 'On failure')], (v) => setState(() => _restart = v)),
      CheckboxListTile(dense: true, contentPadding: EdgeInsets.zero, value: _it, onChanged: (v) => setState(() => _it = v == true), title: const Text('Interactive (-it)')),
      CheckboxListTile(
        dense: true,
        contentPadding: EdgeInsets.zero,
        value: _rm,
        onChanged: _restart == 'no' ? (v) => setState(() => _rm = v == true) : null,
        title: const Text('Remove when it stops (--rm)'),
      ),
      const Gap(4),
      MonoBlock(_preview),
      const Gap(8),
      FormError(_error),
      FormButtons(ok: 'Run', busy: _busy, onOk: _submit),
    ]);
  }
}
