// The engine menu (Docker or Podman): a bar with where the engine runs and its connection, then the tabs Containers,
// Images, Volumes, Networks, Sessions (terminals and log streams) and Files (inside a container or a volume).
// The same page for both engines (`engine`: 'docker' | 'podman'), as the web's createEngineMenu.
import 'package:flutter/material.dart';

import '../../../core/app_state.dart';
import '../../../core/responsive.dart';
import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import '../../access/tab_memory.dart';
import 'bulk.dart';
import 'compose.dart';
import 'containers.dart';
import 'engine_controller.dart';
import 'files.dart';
import 'images.dart';
import 'net.dart';
import 'networks.dart';
import 'sessions.dart';
import 'volumes.dart';

class EnginePage extends StatefulWidget {
  const EnginePage({super.key, required this.engine});

  /// 'docker' | 'podman'
  final String engine;

  @override
  State<EnginePage> createState() => _EnginePageState();
}

class _EnginePageState extends State<EnginePage> {
  late final EngineController c = EngineController(widget.engine);
  late final ValueNotifier<dynamic> _liveN = AppState.instance.events.watch(widget.engine);
  late final ValueNotifier<dynamic> _serversN = AppState.instance.events.watch('servers');
  TabController? _tabs;

  @override
  void initState() {
    super.initState();
    c.onMessage = (t, e) {
      if (mounted) toast(context, t, error: e);
    };
    c.askHostKey = (hk) => mounted ? confirmHostKey(context, hk, name: c.host.name) : Future.value(false);
    c.askSudo = (m) => mounted && c.api != null ? askLocalSudo(context, c.api!, m) : Future.value(false);
    c.onShowTab = (i) => _tabs?.animateTo(i);
    _liveN.addListener(_onLive);
    _serversN.addListener(_onServers);
    if (_serversN.value != null) c.setServers(_serversN.value);
    if (_liveN.value != null) c.setLive(_liveN.value);
  }

  void _onLive() => c.setLive(_liveN.value);
  void _onServers() => c.setServers(_serversN.value);

  @override
  void dispose() {
    _liveN.removeListener(_onLive);
    _serversN.removeListener(_onServers);
    c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return LiveHold(
      onChange: c.hold,
      child: ListenableBuilder(
        listenable: c,
        builder: (context, _) {
          final running = c.containers.where((x) => x['state'] == 'running').length;
          final liveSessions = c.sessions.where((s) => s['state'] == 'running').length;
          String count(int n) => n == 0 ? '' : ' $n';
          return NxPage(
            title: c.name,
            subtitle: _subtitle(),
            actions: [
              PageAction(c.connected ? Icons.link_off : Icons.link, c.connected ? 'Disconnect' : 'Connect', c.busyConnecting ? null : () => _toggleConnect(context), primary: !c.connected),
              PageAction(Icons.refresh, 'Refresh', c.connected ? c.afterChange : null),
              PageAction(Icons.cleaning_services_outlined, 'System prune', c.connected ? () => systemPrune(context, c) : null),
            ],
            tabs: [
              Tab(text: 'Containers${c.containers.isEmpty ? '' : ' $running/${c.containers.length}'}'),
              Tab(text: 'Images${count(c.images.length)}'),
              Tab(text: 'Volumes${count(c.volumes.length)}'),
              Tab(text: 'Networks${count(c.networks.length)}'),
              Tab(text: 'Sessions${count(liveSessions)}'),
              const Tab(text: 'Files'),
              const Tab(text: 'Compose'),
            ],
            fab: _EngineFab(c: c),
            body: TabMemory(
              prefKey: '${widget.engine}.tab',
              child: Builder(builder: (context) {
                _tabs = DefaultTabController.of(context);
                return Column(children: [
                  _HostBar(c: c),
                  Expanded(
                    child: TabBarView(children: [
                      ContainersTab(c: c),
                      ImagesTab(c: c),
                      VolumesTab(c: c),
                      NetworksTab(c: c),
                      SessionsTab(c: c),
                      FilesTab(c: c),
                      ComposeTab(c: c),
                    ]),
                  ),
                ]);
              }),
            ),
          );
        },
      ),
    );
  }

  String _subtitle() {
    final st = c.status;
    if (c.busyConnecting) return 'connecting to ${c.host.name}…';
    if (!c.connected) return '${c.host.name} · not connected';
    return '${c.host.name} · ${c.name} ${st['version'] ?? ''}';
  }

  Future<void> _toggleConnect(BuildContext context) async {
    if (!c.connected) return c.connect();
    final live = c.sessions.where((s) => s['hostId'] == c.hostId && s['state'] == 'running').length;
    if (live > 0 &&
        !await confirm(context, 'Disconnect?', message: '$live terminal or log session${live > 1 ? 's' : ''} on ${c.host.name} will end.', ok: 'Disconnect', danger: true)) {
      return;
    }
    await c.disconnect();
  }
}

/// The floating action of the tab shown: Run (containers), Pull (images), Create (volumes), Open terminal (sessions).
class _EngineFab extends StatefulWidget {
  const _EngineFab({required this.c});
  final EngineController c;
  @override
  State<_EngineFab> createState() => _EngineFabState();
}

class _EngineFabState extends State<_EngineFab> {
  TabController? _tabs;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final t = DefaultTabController.maybeOf(context);
    if (t != _tabs) {
      _tabs?.removeListener(_changed);
      _tabs = t?..addListener(_changed);
    }
  }

  void _changed() {
    if (mounted) setState(() {});
  }

  @override
  void dispose() {
    _tabs?.removeListener(_changed);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = widget.c;
    if (!c.connected) return const SizedBox.shrink();
    switch (_tabs?.index ?? 0) {
      case 0:
        return FloatingActionButton.extended(heroTag: null, onPressed: () => openRunForm(context, c), icon: const Icon(Icons.play_arrow), label: const Text('Run'));
      case 1:
        return FloatingActionButton.extended(heroTag: null, onPressed: () => pullImage(context, c), icon: const Icon(Icons.download), label: const Text('Pull'));
      case 2:
        return FloatingActionButton.extended(heroTag: null, onPressed: () => openVolumeForm(context, c), icon: const Icon(Icons.add), label: const Text('Volume'));
      default:
        return const SizedBox.shrink();
    }
  }
}

/// Where the engine runs: this server or a saved SSH server; its state and version.
class _HostBar extends StatelessWidget {
  const _HostBar({required this.c});
  final EngineController c;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final st = c.status;
    final busy = c.busyConnecting;
    final color = busy ? nx.warn : (c.connected ? nx.good : nx.muted);
    final info = c.connected ? [st['version'], st['os'], st['arch'], st['via']].where((x) => x != null && '$x'.isNotEmpty).join(' · ') : '';
    return Material(
      color: nx.surface,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 6, 8, 6),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            Icon(Icons.circle, size: 10, color: color),
            const Gap.h(8),
            Expanded(
              child: DropdownButtonHideUnderline(
                child: DropdownButton<String>(
                  value: c.hosts.any((h) => h.id == c.hostId) ? c.hostId : localHost,
                  isExpanded: true,
                  items: [
                    for (final h in c.hosts)
                      DropdownMenuItem(
                        value: h.id,
                        child: Text('${h.name}${h.detail.isEmpty ? '' : '  (${h.detail})'}${c.statusOf(h.id)['connected'] == true ? '  ●' : ''}', overflow: TextOverflow.ellipsis),
                      ),
                  ],
                  onChanged: (id) {
                    if (id == null) return;
                    c.selectHost(id);
                    if (!c.connected && id == localHost) c.connect(quiet: true);
                  },
                ),
              ),
            ),
            if (busy) const Padding(padding: EdgeInsets.all(8), child: SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2))),
            if (!busy) StatusChip(c.connected ? 'connected' : 'not connected', color: color),
          ]),
          if (info.isNotEmpty) Text(info, style: TextStyle(fontSize: 12, color: nx.muted, fontFamily: mono), overflow: TextOverflow.ellipsis),
        ]),
      ),
    );
  }
}

/// Shown in a tab while the engine is not connected.
class OfflineView extends StatelessWidget {
  const OfflineView({super.key, required this.c});
  final EngineController c;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final st = c.status;
    final local = c.hostId == localHost;
    final podman = c.key == 'podman';
    final what = local
        ? (podman
            ? 'Podman on this server, through its API socket (systemctl --user enable --now podman.socket).'
            : 'Docker Engine on this server (/var/run/docker.sock, or a rootless Docker\'s socket).')
        : '${c.name} on ${c.host.detail}, over SSH.';
    final hint = local
        ? (podman
            ? 'Your own rootless socket first, then the rootful one (/run/podman/podman.sock), which Neximus reaches through sudo.'
            : 'When the server\'s user may not open the socket (not in the docker group), Neximus reaches it through sudo and asks for the password.')
        : 'Uses the saved SSH server. The SSH user must be allowed to use ${c.name}.';
    return ListView(padding: const EdgeInsets.all(20), children: [
      const Gap(20),
      Icon(Icons.cloud_off, size: 44, color: nx.muted),
      const Gap(12),
      Text(c.busyConnecting ? 'Connecting to ${c.name} on ${c.host.name}…' : c.host.name, textAlign: TextAlign.center, style: const TextStyle(fontSize: 17, fontWeight: FontWeight.w600)),
      const Gap(6),
      Text('$what Not connected.', textAlign: TextAlign.center, style: TextStyle(color: nx.text2)),
      const Gap(16),
      Center(child: FilledButton.icon(onPressed: c.busyConnecting ? null : () => c.connect(), icon: const Icon(Icons.link), label: const Text('Connect'))),
      if (st['error'] != null) ...[const Gap(12), Text('${st['error']}', textAlign: TextAlign.center, style: TextStyle(color: nx.bad))],
      const Gap(12),
      Text(hint, textAlign: TextAlign.center, style: TextStyle(color: nx.muted, fontSize: 12.5)),
    ]);
  }
}

/// A search field, a menu and the list area of a tab (the shared layout of the four lists).
class TabToolbar extends StatelessWidget {
  const TabToolbar({super.key, required this.search, this.hint = 'Search', this.filters, this.menu = const []});
  final TextEditingController search;
  final String hint;
  final Widget? filters;
  final List<PageAction> menu;
  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 8, 4, 4),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          Expanded(
            child: ValueListenableBuilder(
              valueListenable: search,
              builder: (context, v, _) => TextField(
                controller: search,
                decoration: InputDecoration(
                  prefixIcon: const Icon(Icons.search, size: 20),
                  hintText: hint,
                  suffixIcon: v.text.isEmpty ? null : IconButton(icon: const Icon(Icons.clear, size: 18), onPressed: search.clear),
                ),
              ),
            ),
          ),
          if (menu.isNotEmpty)
            PopupMenuButton<int>(
              tooltip: 'More',
              onSelected: (i) => menu[i].onPressed?.call(),
              itemBuilder: (_) => [
                for (var i = 0; i < menu.length; i++)
                  PopupMenuItem(
                    value: i,
                    enabled: menu[i].onPressed != null,
                    child: ListTile(dense: true, contentPadding: EdgeInsets.zero, leading: Icon(menu[i].icon), title: Text(menu[i].label)),
                  ),
              ],
            ),
        ]),
        if (filters != null) Padding(padding: const EdgeInsets.only(top: 6), child: filters!),
      ]),
    );
  }
}

/// Words of a search, all found in [haystack].
bool matches(String query, List<Object?> haystack) {
  final terms = query.toLowerCase().split(RegExp(r'\s+')).where((t) => t.isNotEmpty);
  final h = haystack.map((x) => x?.toString() ?? '').join(' ').toLowerCase();
  return terms.every(h.contains);
}

// ---------------------------------------------------------------- system prune

const _pruneKinds = [
  ('containers', 'Stopped containers'),
  ('images', 'Unused images'),
  ('volumes', 'Unused volumes'),
  ('networks', 'Unused networks'),
  ('build-cache', 'Build cache'),
];

/// `docker system prune`: each kind a step of the bulk route's "prune", with what it frees.
Future<void> systemPrune(BuildContext context, EngineController c) async {
  if (!c.connected) return;
  if (!(c.usageHost == c.hostId && c.usage != null && DateTime.now().difference(c.usageAt).inSeconds < 30)) {
    toast(context, 'Measuring disk usage…');
    await c.loadUsage(force: true);
  }
  if (!context.mounted) return;
  final d = c.usageHost == c.hostId ? c.usage : null;
  if (d == null) {
    toast(context, c.usageError != null ? 'Disk usage: ${c.usageError}' : 'Could not measure the disk usage.', error: true);
    return;
  }
  final cache = d['hasBuildCache'] != false;
  final kinds = _pruneKinds.where((k) => k.$1 != 'build-cache' || cache).toList();
  final users = c.volumeUsers();
  final unusedImages = c.images.where((i) => c.imageUsers(str(i['id'])).isEmpty).toList();
  final counts = {
    'containers': c.containers.where((x) => !EngineController.isLive(x)).length,
    'images': unusedImages.length,
    'dangling': unusedImages.where((i) => strList(i['tags']).isEmpty).length,
    'volumes': c.volumes.where((v) => !users.containsKey(v['name'])).length,
    'networks': c.networks.where((n) => n['builtin'] != true && c.netUsers(str(n['name'])).isEmpty).length,
  };
  num rec(String k) => numOf(asMap(d[k])['reclaimable']);
  var freed = 0;
  final action = BulkAction(
    name: 'prune',
    label: 'Prune',
    verb: 'Pruning',
    subtitle: 'Frees disk space. What is deleted cannot be brought back (images can be pulled again).',
    options: [
      for (final (k, label) in kinds) BulkOption(k, label, initial: k != 'volumes'),
      const BulkOption('imagesAll', 'Images: every unused one, not only dangling (-a)'),
    ],
    applies: (k, o) => o[k] == true,
    detail: (k, o) => switch (k) {
      'containers' => '${counts['containers']} · about ${humanBytes(rec('containers'))}',
      'images' => o['imagesAll'] == true
          ? '${counts['images']} · about ${humanBytes(rec('images'))}'
          : '${counts['dangling']} · about ${humanBytes(numOf(d['dangling']))}',
      'volumes' => '${counts['volumes']} · about ${humanBytes(rec('volumes'))}',
      'networks' => '${counts['networks']} to delete',
      _ => '${humanBytes(rec('buildCache'))} reclaimable',
    },
    warn: (k, o) => k == 'volumes' ? 'the data in unused volumes is gone for good' : null,
    chunk: 1,
    runMany: (ids, o) async {
      final r = await c.bulk('prune', ids, {'imagesAll': o['imagesAll'] == true});
      return [
        for (final x in r)
          if (x['ok'] != true)
            BulkResult.of(x)
          else
            () {
              final res = asMap(x['result']);
              freed += numOf(res['reclaimed']).toInt();
              final n = numOf(res['deleted']).toInt();
              return BulkResult(str(x['id']), true, detail: x['id'] == 'networks' ? '$n deleted' : '$n deleted, ${humanBytes(numOf(res['reclaimed']))} freed');
            }(),
      ];
    },
  );
  await openBulk(
    context,
    action: action,
    ids: [for (final k in kinds) k.$1],
    label: (k) => kinds.firstWhere((x) => x.$1 == k).$2,
    one: 'kind',
    many: 'kinds',
    done: () {
      if (context.mounted && freed > 0) toast(context, 'System prune freed ${humanBytes(freed)} in all');
      c.afterChange();
    },
  );
}
