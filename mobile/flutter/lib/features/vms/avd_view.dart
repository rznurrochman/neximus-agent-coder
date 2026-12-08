// The Android (AVD) view of the Virtual machines menu (web/js/vms-avd.js), on the machine the Neximus server runs on:
// what the SDK lacks (and its install through the Dependencies run, shown in a terminal), the AVDs and the devices
// adb sees (search, jobs, bulk Start / Stop / Delete), the chosen one beside the list on a tablet or pushed on a
// phone (actions, Overview, Screen, Logcat, Apps, Shell, Snapshots), and the System images view (filters, licence,
// download / remove as jobs).
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../docker/engine/bulk.dart';
import '../docker/engine/net.dart';
import 'avd_controller.dart';
import 'avd_tools.dart';
import 'vm_controller.dart';

class AvdView extends StatefulWidget {
  const AvdView({super.key, required this.modeSwitch});
  final PreferredSizeWidget modeSwitch;
  @override
  State<AvdView> createState() => _AvdViewState();
}

class _AvdViewState extends State<AvdView> {
  final c = AvdController();

  @override
  void initState() {
    super.initState();
    c.onMessage = (t, e) {
      if (mounted) toast(context, t, error: e);
    };
  }

  @override
  void dispose() {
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
          final missing = strList(c.sdk['missing']);
          final status = c.data == null ? (c.error ?? 'loading…') : (missing.isEmpty ? 'SDK ready' : 'SDK: ${missing.length} missing');
          final images = c.view == 'images';
          return NxPage(
            title: 'Virtual machines',
            subtitle: 'Android (AVD) · this server · $status',
            bottom: widget.modeSwitch,
            actions: [
              PageAction(Icons.add, 'New AVD', c.data == null ? null : () => createAvd(context, c), primary: true),
              PageAction(images ? Icons.phone_android : Icons.layers_outlined, images ? 'Devices' : 'System images', () => c.setView(images ? 'devices' : 'images')),
              PageAction(Icons.refresh, 'Refresh (and look for the SDK again)', c.redetect),
            ],
            body: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (c.data != null && (missing.isNotEmpty || c.depsId != null))
                  ConstrainedBox(
                    constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * 0.45),
                    child: SingleChildScrollView(child: _SdkCard(c: c)),
                  ),
                Expanded(
                  child: images
                      ? _Images(c: c)
                      : ListDetail<String>(
                          selected: c.selected,
                          listWidth: 380,
                          detailTitle: (k) {
                            final cur = c.current(k);
                            final a = cur?.avd;
                            if (a != null) return str(a['display_name']).isEmpty ? str(a['name']) : str(a['display_name']);
                            return str(cur?.run?['model'] ?? k.substring(4));
                          },
                          empty: const EmptyState(icon: Icons.phone_android, title: 'Choose an AVD or a device', message: 'Or make one: + New AVD.'),
                          list: (context, open) {
                            c.openKey = (k) {
                              c.select(k);
                              open(k);
                            };
                            return _AvdList(c: c);
                          },
                          detail: (context, k) => _AvdDetail(c: c, k: k),
                        ),
                ),
              ],
            ),
          );
        },
      ),
    );
  }
}

// ---------------------------------------------------------------- SDK

class _SdkCard extends StatelessWidget {
  const _SdkCard({required this.c});
  final AvdController c;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final s = c.sdk;
    final missing = strList(s['missing']);
    final hints = strList(s['hints']);
    final onlyKvm = missing.length == 1 && missing.first == 'kvm';
    final running = c.depsId != null && !c.depsDone;
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 8, 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Wrap(
              spacing: 8,
              runSpacing: 6,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  missing.isEmpty ? 'Android SDK' : (onlyKvm ? 'Emulators cannot start yet' : 'The Android SDK is not complete on this server'),
                  style: TextStyle(fontWeight: FontWeight.w600, color: missing.isEmpty ? nx.text : nx.warn),
                ),
                if (!onlyKvm) FilledButton(onPressed: running ? null : () => _install(context), child: Text(running ? 'Installing…' : 'Install Android SDK + emulator')),
                OutlinedButton(onPressed: c.redetect, child: const Text('Check again')),
              ],
            ),
            if (missing.isNotEmpty)
              ExpansionTile(
                tilePadding: EdgeInsets.zero,
                dense: true,
                title: Text('${missing.length} missing', style: TextStyle(color: nx.text2, fontSize: 13)),
                children: [
                  for (var i = 0; i < missing.length; i++)
                    ListTile(dense: true, contentPadding: EdgeInsets.zero, title: Text(missingLabel[missing[i]] ?? missing[i]), subtitle: i < hints.length ? Text(hints[i]) : null),
                ],
              ),
            if (missing.contains('kvm'))
              Note(
                '${str(asMap(s['kvm'])['hint']).isEmpty ? 'KVM is not usable: emulators would be very slow.' : asMap(s['kvm'])['hint']} Neximus does not change groups or install KVM itself.',
                color: nx.warn,
              ),
            if (!onlyKvm && c.depsId == null)
              const Note(
                'The button runs the Android items of Dependencies (Android SDK command-line tools and the emulator, with Java and platform-tools as needed) in a terminal of the server, then looks again.',
              ),
            if (c.depsId != null) ...[
              Row(
                children: [
                  Expanded(
                    child: Text('Dependencies run · ${c.depsDone ? (c.depsExit == 0 ? 'finished: all ok' : 'finished (exit ${c.depsExit ?? '?'})') : 'running…'}', style: TextStyle(color: nx.muted)),
                  ),
                  if (!c.depsDone)
                    TextButton(
                      style: TextButton.styleFrom(foregroundColor: nx.bad),
                      onPressed: () => run(context, () => c.api!.post('/api/deps/stop')),
                      child: const Text('Stop'),
                    ),
                  TextButton(onPressed: c.closeDeps, child: const Text('Close')),
                ],
              ),
              SizedBox(
                height: 220,
                child: ServerTerminal(key: ValueKey(c.depsId), path: '/ws/deps', query: {'id': c.depsId}, autofocus: false),
              ),
            ],
          ],
        ),
      ),
    );
  }

  Future<void> _install(BuildContext context) async {
    try {
      await c.installDeps(
        (plan) async {
          final steps = asList(plan['steps']);
          return confirm(
            context,
            'Install the Android SDK',
            message:
                '${plan['dryRun'] == true ? 'Dry run: nothing is downloaded or installed.\n\n' : ''}'
                'The Dependencies menu installs these on the server, in this order, in one terminal shown here. Licences of the Android SDK are accepted on your behalf (sdkmanager --licenses).\n\n'
                '${[for (var i = 0; i < steps.length; i++) '${i + 1}. ${steps[i]['label']}${steps[i]['needs_sudo'] == true ? ' (sudo)' : ''}${steps[i]['added_by_requirement'] == true ? ' (required)' : ''}'].join('\n')}'
                '${plan['needs_sudo'] == true ? '\n\nSome steps need root: the sudo password is asked once.' : ''}',
            ok: 'Install ${steps.length} step${steps.length == 1 ? '' : 's'}',
          );
        },
        (msg) => askLocalSudo(context, c.api!, msg),
        () => confirm(context, 'sudo password', message: 'Type the sudo password in the install terminal instead?', ok: 'Use the terminal'),
      );
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
  }
}

// ---------------------------------------------------------------- list

class _AvdList extends StatefulWidget {
  const _AvdList({required this.c});
  final AvdController c;
  @override
  State<_AvdList> createState() => _AvdListState();
}

class _AvdListState extends State<_AvdList> {
  final _search = TextEditingController();
  final _sel = Selection();

  AvdController get c => widget.c;

  @override
  void initState() {
    super.initState();
    _search.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _search.dispose();
    _sel.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final avds = c.avds;
    final others = c.running.where((r) => !(r['kind'] == 'emulator' && r['avd'] != null && avds.any((a) => a['name'] == r['avd']))).toList();
    final q = _search.text.trim().toLowerCase();
    bool match(List<Object?> xs) => q.isEmpty || xs.map((x) => x?.toString() ?? '').join(' ').toLowerCase().contains(q);
    final shown = avds.where((a) => match([a['name'], a['display_name'], a['android_name'], a['api'], a['device_name'], a['tag_label'], a['abi']])).toList();
    final devs = others.where((r) => match([r['serial'], r['model'], r['avd'], r['state']])).toList();
    final keys = [for (final a in shown) 'avd:${a['name']}'];
    _sel.ids.retainWhere((k) => avds.any((a) => 'avd:${a['name']}' == k));
    final now = DateTime.now().millisecondsSinceEpoch / 1000;
    final jobs = c.jobs.where((j) => !c.closedJobs.contains(str(j['id'])) && (j['done'] != true || (j['finished'] is num && now - (j['finished'] as num) < 30))).toList();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 4, 4),
          child: Row(
            children: [
              Expanded(
                child: SearchField(controller: _search, onChanged: (_) {}, hint: 'Search name, Android version, device…'),
              ),
              PopupMenuButton<int>(
                tooltip: 'More',
                onSelected: (i) => i == 0 ? _sel.setAll(keys, true) : c.setView('images'),
                itemBuilder: (_) => [PopupMenuItem(value: 0, enabled: keys.isNotEmpty, child: const Text('Select all shown')), const PopupMenuItem(value: 1, child: Text('System images'))],
              ),
            ],
          ),
        ),
        if (jobs.isNotEmpty)
          Card(
            child: Padding(
              padding: const EdgeInsets.fromLTRB(12, 4, 4, 4),
              child: Column(
                children: [for (final j in jobs) AvdJobTile(c: c, j: j)],
              ),
            ),
          ),
        BulkBar(
          selection: _sel,
          shown: keys,
          actions: [
            ('Start', Icons.play_arrow, false, (ids) => _bulk(context, 'start', ids)),
            ('Stop', Icons.stop, false, (ids) => _bulk(context, 'stop', ids)),
            ('Delete', Icons.delete_outline, true, (ids) => _bulk(context, 'delete', ids)),
          ],
        ),
        Expanded(
          child: RefreshIndicator(
            onRefresh: c.redetect,
            child: c.data == null
                ? (c.error != null
                      ? ListView(
                          children: [ErrorView(error: c.error!, onRetry: c.poll)],
                        )
                      : const LoadingView())
                : ListenableBuilder(
                    listenable: _sel,
                    builder: (context, _) => ListView(
                      padding: const EdgeInsets.only(bottom: 24),
                      children: [
                        if (avds.isEmpty)
                          Padding(
                            padding: const EdgeInsets.only(top: 30),
                            child: EmptyState(
                              icon: Icons.phone_android,
                              title: 'No AVD yet',
                              message: c.okFor('create') ? '+ New AVD makes one from an installed system image.' : 'Install the SDK first (above).',
                              action: c.okFor('create') ? FilledButton.icon(onPressed: () => createAvd(context, c), icon: const Icon(Icons.add), label: const Text('New AVD')) : null,
                            ),
                          ),
                        for (final a in shown) _AvdCard(c: c, a: a, sel: _sel),
                        if (devs.isNotEmpty)
                          Padding(
                            padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
                            child: Text(
                              'Other devices adb sees',
                              style: TextStyle(color: nx.muted, fontWeight: FontWeight.w600),
                            ),
                          ),
                        for (final r in devs) _DevCard(c: c, r: r),
                      ],
                    ),
                  ),
          ),
        ),
      ],
    );
  }

  Future<void> _bulk(BuildContext context, String name, List<String> ids) {
    J? avd(String k) => c.avdOf(k.substring(4));
    final BulkAction action;
    switch (name) {
      case 'start':
        action = BulkAction(
          name: 'start',
          label: 'Start',
          verb: 'Starting',
          applies: (k, o) {
            final a = avd(k);
            if (a == null) return 'gone';
            if (c.isUp(a)) return 'already running';
            if (str(a['broken']).isNotEmpty) return str(a['broken']);
            return c.okFor('run') ? true : 'the emulator cannot run here yet (see the SDK note)';
          },
          detail: (k, o) => avd(k) == null ? null : '${str(avd(k)!['android_name']).isEmpty ? 'API ${avd(k)!['api']}' : avd(k)!['android_name']} · ${mb(numOf(avd(k)!['ram_mb']))} RAM',
          notes: (ids, o) => ids.length > 2 ? ['${ids.length} emulators at once need a lot of memory: each takes its RAM (and more).'] : const [],
          run: (k, o) async {
            final r = asMap(await c.api!.post('/api/avd/start', {'name': avd(k)!['name'], 'opts': c.startOpts()}));
            final s = asMap(r['running'])['serial'];
            return s == null ? '' : 'on $s';
          },
        );
      case 'stop':
        action = BulkAction(
          name: 'stop',
          label: 'Stop',
          verb: 'Stopping',
          applies: (k, o) {
            final a = avd(k);
            if (a == null) return 'gone';
            final r = c.runningOfAvd(a);
            if (r != null) return c.isStopping(r['serial']) ? 'stopping already' : true;
            return a['pid'] != null ? 'still starting: adb does not list it yet' : 'not running';
          },
          run: (k, o) async {
            await c.api!.post('/api/avd/stop', {'serial': c.runningOfAvd(avd(k))!['serial']});
            return 'stopping';
          },
        );
      default:
        action = BulkAction(
          name: 'delete',
          label: 'Delete',
          verb: 'Deleting',
          danger: true,
          subtitle: 'The AVDs and everything in them (apps, data, snapshots) are removed. System images stay installed.',
          applies: (k, o) {
            final a = avd(k);
            if (a == null) return 'gone';
            return c.isUp(a) ? 'running: stop it first' : true;
          },
          detail: (k, o) => avd(k) == null ? null : '${mb(numOf(avd(k)!['size_on_disk_mb']))} on disk',
          run: (k, o) async {
            await c.api!.post('/api/avd/delete', {'name': avd(k)!['name']});
            if (c.selected == k) c.select(null);
            return '';
          },
        );
    }
    return openBulk(
      context,
      action: action,
      ids: ids,
      label: (k) => str(avd(k)?['display_name'] ?? k.substring(4)),
      one: 'AVD',
      many: 'AVDs',
      done: () {
        _sel.clear();
        c.poll();
      },
    );
  }
}

Color _stateColor(Nx nx, String st) => switch (st) {
  'running' => nx.good,
  'busy' || 'paused' => nx.warn,
  'broken' => nx.bad,
  _ => nx.muted,
};

class _AvdCard extends StatelessWidget {
  const _AvdCard({required this.c, required this.a, required this.sel});
  final AvdController c;
  final J a;
  final Selection sel;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final k = 'avd:${a['name']}';
    final run = c.runningOfAvd(a);
    final (st, label) = c.stateOf((avd: a, run: run));
    final up = st == 'running' || st == 'busy' || st == 'paused';
    final selected = sel.has(k);
    final current = k == c.selected && Breakpoint.of(context).isWide;
    final color = _stateColor(nx, st);
    void open() => sel.active ? sel.toggle(k) : c.openKey?.call(k);
    return Card(
      color: selected || current ? nx.accentSoft : null,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: open,
        onLongPress: () => sel.toggle(k),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(4, 6, 4, 2),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  SizedBox(
                    width: 40,
                    child: sel.active ? Checkbox(value: selected, onChanged: (_) => sel.toggle(k)) : Icon(Icons.phone_android, size: 20, color: color),
                  ),
                  Expanded(
                    child: Text(
                      str(a['display_name']).isEmpty ? str(a['name']) : str(a['display_name']),
                      style: const TextStyle(fontWeight: FontWeight.w600),
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  const Gap.h(6),
                  Flexible(child: StatusChip(label, color: color)),
                  const Gap.h(8),
                ],
              ),
              Padding(
                padding: const EdgeInsets.only(left: 40, right: 8, top: 2),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      '${str(a['android_name']).isEmpty ? 'API ${a['api']}' : a['android_name']} · ${str(a['tag_label']).isEmpty ? a['tag'] : a['tag_label']} · ${str(a['device_name']).isEmpty ? a['device_id'] : a['device_name']}',
                      style: TextStyle(fontSize: 12, color: nx.text2),
                      overflow: TextOverflow.ellipsis,
                    ),
                    if (str(a['broken']).isNotEmpty)
                      Text(
                        str(a['broken']),
                        style: TextStyle(fontSize: 12, color: nx.bad),
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                      ),
                    Text('${mb(numOf(a['ram_mb']))} RAM · ${mb(numOf(a['size_on_disk_mb']))} on disk', style: TextStyle(fontSize: 12, color: nx.muted)),
                  ],
                ),
              ),
              Row(
                mainAxisAlignment: MainAxisAlignment.end,
                children: [
                  if (up) ...[
                    IconButton(tooltip: 'Stop', icon: const Icon(Icons.stop), onPressed: run != null && !c.isStopping(run['serial']) ? () => c.stop(run) : null),
                    IconButton(
                      tooltip: 'Screen',
                      icon: const Icon(Icons.smartphone),
                      onPressed: () {
                        avdTab.value = 'screen';
                        c.openKey?.call(k);
                      },
                    ),
                  ] else
                    IconButton(
                      tooltip: 'Start (headless on a server without a display)',
                      icon: const Icon(Icons.play_arrow),
                      onPressed: str(a['broken']).isNotEmpty || !c.okFor('run') ? null : () => c.start(a),
                    ),
                  IconButton(tooltip: 'Open', icon: const Icon(Icons.chevron_right), onPressed: () => c.openKey?.call(k)),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _DevCard extends StatelessWidget {
  const _DevCard({required this.c, required this.r});
  final AvdController c;
  final J r;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final k = 'dev:${r['serial']}';
    final (st, label) = c.stateOf((avd: null, run: r));
    final current = k == c.selected && Breakpoint.of(context).isWide;
    return Card(
      color: current ? nx.accentSoft : null,
      child: ListTile(
        leading: Icon(r['kind'] == 'device' ? Icons.smartphone : Icons.phone_android, color: _stateColor(nx, st)),
        title: Text(str(r['model']).isEmpty ? str(r['serial']) : str(r['model']), overflow: TextOverflow.ellipsis),
        subtitle: Text('${r['kind'] == 'device' ? 'Physical device' : 'Emulator${r['avd'] != null ? ' (${r['avd']})' : ''}'} · ${r['serial']}', overflow: TextOverflow.ellipsis),
        trailing: StatusChip(label, color: _stateColor(nx, st)),
        onTap: () => c.openKey?.call(k),
      ),
    );
  }
}

// ---------------------------------------------------------------- detail

/// The tab of the device shown (kept between devices; the cards' Screen button sets it).
final avdTab = ValueNotifier<String>('overview');

class _AvdDetail extends StatelessWidget {
  const _AvdDetail({required this.c, required this.k});
  final AvdController c;
  final String k;
  @override
  Widget build(BuildContext context) {
    return LiveHold(
      onChange: c.hold,
      child: ListenableBuilder(
        listenable: c,
        builder: (context, _) {
          final cur = c.current(k);
          if (cur == null) return EmptyState(icon: Icons.phone_android, title: c.data == null ? 'Loading…' : 'Gone');
          return _DetailBody(c: c, cur: cur);
        },
      ),
    );
  }
}

class _DetailBody extends StatefulWidget {
  const _DetailBody({required this.c, required this.cur});
  final AvdController c;
  final ({J? avd, J? run}) cur;
  @override
  State<_DetailBody> createState() => _DetailBodyState();
}

class _DetailBodyState extends State<_DetailBody> with TickerProviderStateMixin {
  TabController? _tabs;
  List<(String, String)> _list = const [];

  List<(String, String)> _tabsFor(({J? avd, J? run}) c) => [
    if (c.avd != null) ('overview', 'Overview'),
    ('screen', 'Screen'),
    ('logcat', 'Logcat'),
    ('apps', 'Apps'),
    ('shell', 'Shell'),
    if (c.avd != null || c.run?['kind'] == 'emulator') ('snapshots', 'Snapshots'),
  ];

  void _sync() {
    final next = _tabsFor(widget.cur);
    if (_tabs != null && next.map((t) => t.$1).join() == _list.map((t) => t.$1).join()) return;
    _tabs?.removeListener(_fromTabs);
    _tabs?.dispose();
    _list = next;
    final i = next.indexWhere((t) => t.$1 == avdTab.value);
    _tabs = TabController(length: next.length, vsync: this, initialIndex: i < 0 ? 0 : i)..addListener(_fromTabs);
  }

  void _fromTabs() {
    final t = _tabs;
    if (t != null && t.index < _list.length) avdTab.value = _list[t.index].$1;
  }

  void _toTabs() {
    final i = _list.indexWhere((t) => t.$1 == avdTab.value);
    if (i >= 0 && _tabs != null && _tabs!.index != i) _tabs!.animateTo(i);
  }

  @override
  void initState() {
    super.initState();
    _sync();
    avdTab.addListener(_toTabs);
  }

  @override
  void didUpdateWidget(covariant _DetailBody old) {
    super.didUpdateWidget(old);
    _sync();
  }

  @override
  void dispose() {
    avdTab.removeListener(_toTabs);
    _tabs?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = widget.c, cur = widget.cur;
    final a = cur.avd, r = cur.run;
    final (st, label) = c.stateOf(cur);
    final serial = AvdController.serialOf(cur);
    final name = a != null ? (str(a['display_name']).isEmpty ? str(a['name']) : str(a['display_name'])) : (str(r?['model']).isEmpty ? str(r?['serial']) : str(r?['model']));
    final sub = a != null ? '${a['android_name']} · API ${a['api']} · ${a['abi']}${r != null ? ' · ${r['serial']}' : ''}' : '${r?['serial']} · ${r?['kind']}';
    final notReady = a != null && r == null
        ? 'Start the emulator to use its screen, logcat, apps, shell and snapshots.'
        : r?['state'] == 'starting'
        ? 'The emulator is starting: adb sees it in a moment.'
        : 'The device is not ready (adb: ${r?['state'] ?? 'gone'}).';
    Widget tool(Widget Function(String serial) b) => serial == null ? EmptyState(icon: Icons.phonelink_off, title: 'Not ready', message: notReady) : b(serial);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * 0.4),
          child: SingleChildScrollView(
            padding: const EdgeInsets.fromLTRB(14, 10, 14, 4),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Row(
                  children: [
                    Icon(Icons.circle, size: 10, color: _stateColor(nx, st)),
                    const Gap.h(8),
                    Expanded(
                      child: Text(
                        name,
                        style: const TextStyle(fontSize: 17, fontWeight: FontWeight.w600),
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    StatusChip(label, color: _stateColor(nx, st)),
                  ],
                ),
                Text(
                  sub,
                  style: TextStyle(fontSize: 12, color: nx.muted, fontFamily: mono),
                  overflow: TextOverflow.ellipsis,
                ),
                const Gap(6),
                _actions(context, c, cur, st),
              ],
            ),
          ),
        ),
        TabBar(
          controller: _tabs,
          isScrollable: true,
          tabAlignment: TabAlignment.start,
          tabs: [for (final t in _list) Tab(text: t.$2)],
        ),
        Expanded(
          child: TabBarView(
            controller: _tabs,
            children: [
              for (final t in _list)
                switch (t.$1) {
                  'overview' => AvdOverview(c: c, avd: a!, run: r),
                  'screen' => tool((s) => AvdScreen(key: ValueKey('screen|$s'), c: c, serial: s, booted: r?['booted'] == true)),
                  'logcat' => tool((s) => AvdLogcat(key: ValueKey('logcat|$s'), c: c, serial: s)),
                  'apps' => tool((s) => AvdApps(c: c, serial: s)),
                  'shell' => tool((s) => AvdShell(c: c, serial: s)),
                  _ => tool((s) => AvdSnapshots(key: ValueKey('snaps|$s'), c: c, serial: s, emulator: r?['kind'] == 'emulator')),
                },
            ],
          ),
        ),
      ],
    );
  }

  Widget _actions(BuildContext context, AvdController c, ({J? avd, J? run}) cur, String st) {
    final nx = Nx.of(context);
    final a = cur.avd, r = cur.run;
    final up = r != null || st == 'busy';
    final out = <Widget>[];
    if (a != null) {
      if (!up) {
        out.add(FilledButton.tonalIcon(onPressed: str(a['broken']).isNotEmpty || !c.okFor('run') ? null : () => c.start(a), icon: const Icon(Icons.play_arrow, size: 18), label: const Text('Start')));
        out.add(OutlinedButton(onPressed: str(a['broken']).isNotEmpty || !c.okFor('run') ? null : () => startWithOptions(context, c, a), child: const Text('Start with options…')));
      } else {
        out.add(OutlinedButton.icon(onPressed: r != null && !c.isStopping(r['serial']) ? () => c.stop(r) : null, icon: const Icon(Icons.stop, size: 18), label: const Text('Stop')));
      }
      out.add(
        PopupMenuButton<String>(
          tooltip: 'More',
          onSelected: (x) => avdAct(context, c, x, a),
          itemBuilder: (_) => [
            PopupMenuItem(value: 'edit', enabled: !up, child: const Text('Edit hardware…')),
            const PopupMenuItem(value: 'duplicate', child: Text('Duplicate…')),
            PopupMenuItem(value: 'rename', enabled: !up, child: const Text('Rename…')),
            PopupMenuItem(value: 'wipe', enabled: !up, child: const Text('Wipe data…')),
            PopupMenuItem(
              value: 'delete',
              enabled: !up,
              child: Text('Delete…', style: TextStyle(color: up ? null : nx.bad)),
            ),
          ],
        ),
      );
    } else if (r?['kind'] == 'emulator') {
      out.add(OutlinedButton.icon(onPressed: c.isStopping(r!['serial']) ? null : () => c.stop(r), icon: const Icon(Icons.stop, size: 18), label: const Text('Stop')));
    }
    if (r != null && AvdController.serialOf(cur) == null) {
      out.add(
        Text(
          r['state'] == 'unauthorized'
              ? 'Allow USB debugging on the device (the prompt on its screen).'
              : r['state'] == 'starting'
              ? 'The emulator is starting…'
              : 'adb says: ${r['state']}',
          style: TextStyle(color: nx.muted, fontSize: 12.5),
        ),
      );
    }
    return Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: out);
  }
}

// ---------------------------------------------------------------- AVD forms

/// The hardware fields of an AVD (new or edited).
class _HwFields {
  _HwFields([J? a])
    : ram = TextEditingController(text: '${a?['ram_mb'] ?? 2048}'),
      storage = TextEditingController(text: '${a?['storage_mb'] ?? 6144}'),
      sdcard = TextEditingController(text: '${a?['sdcard_mb'] ?? 512}'),
      gpu = str(a?['gpu']).isEmpty ? 'auto' : str(a?['gpu']),
      keyboard = a == null ? true : a['keyboard'] == true,
      frame = a == null ? true : a['frame'] == true;
  final TextEditingController ram, storage, sdcard;
  String gpu;
  bool keyboard, frame;

  J get json => {
    'ram_mb': int.tryParse(ram.text.trim()) ?? 0,
    'storage_mb': int.tryParse(storage.text.trim()) ?? 0,
    'sdcard_mb': int.tryParse(sdcard.text.trim()) ?? 0,
    'gpu': gpu,
    'keyboard': keyboard,
    'frame': frame,
  };

  String? error() {
    bool n(String s) => RegExp(r'^\d+$').hasMatch(s.trim());
    final r = int.tryParse(ram.text.trim()) ?? 0, s = int.tryParse(storage.text.trim()) ?? 0, sd = int.tryParse(sdcard.text.trim()) ?? 0;
    if (!n(ram.text) || r < 256 || r > 65536) return 'RAM: 256 to 65536 MB.';
    if (!n(storage.text) || s < 512 || s > 1048576) return 'Internal storage: 512 MB to 1 TB.';
    if (!n(sdcard.text) || (sd != 0 && (sd < 10 || sd > 1048576))) return 'SD card: 0 (none) or 10 MB to 1 TB.';
    return null;
  }

  Widget build(AvdController c, StateSetter set) {
    final gpus = strList(c.data?['gpu_modes']);
    final list = gpus.isEmpty ? const ['auto', 'host', 'swiftshader_indirect', 'angle_indirect', 'guest', 'off'] : gpus;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        FieldRow([Field('RAM (MB)', ram, number: true), Field('Internal storage (MB)', storage, number: true), Field('SD card (MB, 0 = none)', sdcard, number: true)]),
        Pick<String>('Graphics', gpu, [for (final g in list) (g, gpuLabel(g))], (v) => set(() => gpu = v)),
        Wrap(
          spacing: 6,
          children: [
            FilterChip(label: const Text('Hardware keyboard'), selected: keyboard, onSelected: (v) => set(() => keyboard = v)),
            FilterChip(label: const Text('Device frame'), selected: frame, onSelected: (v) => set(() => frame = v)),
          ],
        ),
      ],
    );
  }
}

Future<void> createAvd(BuildContext context, AvdController c) async {
  if (c.data == null) return;
  if (!c.okFor('create')) {
    toast(context, 'Making an AVD needs avdmanager and Java: ${strList(c.sdk['hints']).join(' ')}', error: true);
    return;
  }
  final imgs = asList(c.data!['images']);
  if (imgs.isEmpty) {
    if (await confirm(context, 'No system image', message: 'An AVD runs a system image, and none is installed. Open the system images to download one?', ok: 'System images')) {
      c.setView('images');
    }
    return;
  }
  if (!context.mounted) return;
  final taken = {for (final a in c.avds) str(a['name'])};
  final hw = _HwFields();
  final name = TextEditingController();
  var touched = false;
  var image = str(imgs.first['pkg']);
  var device = '';
  List<J> devices = [];
  List<J> cats = [];
  String? loadErr, error;
  var busy = false;
  void suggest() {
    if (touched) return;
    final img = imgs.where((i) => i['pkg'] == image).firstOrNull;
    final dev = devices.where((d) => d['id'] == device).firstOrNull;
    final base0 = (str(dev?['name']).isEmpty ? 'Device' : str(dev?['name'])).replaceAll(RegExp(r'[^A-Za-z0-9._-]+'), '_');
    var base = '${base0}_API_${str(img?['api']).replaceAll(RegExp(r'[^A-Za-z0-9._-]+'), '')}'.replaceAll(RegExp(r'_+'), '_');
    if (base.length > 60) base = base.substring(0, 60);
    var n = base;
    for (var i = 2; taken.contains(n); i++) {
      n = '${base}_$i';
    }
    name.text = n;
  }

  suggest();
  final loader = c.api!.get('/api/avd/devices');
  await showForm(
    context,
    title: 'New Android Virtual Device',
    builder: (ctx) {
      var started = false;
      return StatefulBuilder(
        builder: (ctx, set) {
          if (!started) {
            started = true;
            loader.then(
              (d) {
                final m = asMap(d);
                devices = asList(m['devices']);
                cats = asList(m['categories']);
                final pick =
                    devices.where((x) => RegExp(r'^pixel_8$|^pixel_7$').hasMatch(str(x['id']))).firstOrNull ?? devices.where((x) => x['category'] == 'phone').firstOrNull ?? devices.firstOrNull;
                if (ctx.mounted) {
                  set(() {
                    device = str(pick?['id']);
                    suggest();
                  });
                }
              },
              onError: (e) {
                if (ctx.mounted) set(() => loadErr = '$e');
              },
            );
          }
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Field('Name', name, hint: 'e.g. Pixel_8_API_36', onChanged: (_) => touched = true),
              if (loadErr != null)
                FormError(loadErr)
              else if (devices.isEmpty)
                const Padding(padding: EdgeInsets.only(bottom: 10), child: LinearProgressIndicator(minHeight: 2))
              else
                Pick<String>(
                  'Device profile',
                  device,
                  [
                    for (final cat in cats)
                      for (final x in devices.where((x) => x['category'] == cat['id']))
                        (
                          str(x['id']),
                          '${cat['label']} · ${x['name']}${str(x['screen']).isEmpty ? '' : '  ${x['screen']}'}${str(x['oem']).isNotEmpty && x['oem'] != 'Google' ? '  (${x['oem']})' : ''}',
                        ),
                  ],
                  (v) => set(() {
                    device = v;
                    suggest();
                  }),
                ),
              Pick<String>(
                'System image',
                image,
                [for (final i in imgs) (str(i['pkg']), '${i['android_name']} (API ${i['api']}) · ${i['tag_label']} · ${i['abi']}${i['recommended'] == true ? '  ★' : ''}')],
                (v) => set(() {
                  image = v;
                  suggest();
                }),
              ),
              Align(
                alignment: Alignment.centerLeft,
                child: TextButton(
                  onPressed: () {
                    Navigator.pop(ctx);
                    c.setView('images');
                  },
                  child: const Text('Only installed images are listed: download another image…'),
                ),
              ),
              hw.build(c, set),
              const Gap(8),
              FormError(error),
              FormButtons(
                ok: 'Create',
                busy: busy,
                onOk: () async {
                  final n = name.text.trim();
                  final e = !avdNameRe.hasMatch(n)
                      ? 'Name: letters, digits, dot, dash and underscore, at most 64.'
                      : taken.contains(n)
                      ? 'There is an AVD named $n already.'
                      : device.isEmpty
                      ? 'Choose a device profile.'
                      : hw.error();
                  if (e != null) return set(() => error = e);
                  set(() {
                    busy = true;
                    error = null;
                  });
                  try {
                    await c.api!.post('/api/avd/create', {'name': n, 'display_name': n.replaceAll('_', ' '), 'device_id': device, 'image_pkg': image, 'hw': hw.json});
                    if (ctx.mounted) Navigator.pop(ctx);
                    c.onMessage?.call('$n is ready.', false);
                    avdTab.value = 'overview';
                    await c.poll();
                    c.openKey?.call('avd:$n');
                  } catch (err) {
                    if (ctx.mounted) set(() => error = '$err');
                  } finally {
                    if (ctx.mounted) set(() => busy = false);
                  }
                },
              ),
            ],
          );
        },
      );
    },
  );
}

Future<void> startWithOptions(BuildContext context, AvdController c, J a) async {
  final o = c.startOpts();
  final display = c.sdk['display'] == true;
  var headless = o['headless'] == true, cold = o['cold'] == true, wipe = false, noAnim = o['no_boot_anim'] == true;
  var gpu = str(o['gpu']);
  final port = TextEditingController(text: o['port'] == null ? '' : '${o['port']}');
  final gpus = [
    '',
    ...(strList(c.data?['gpu_modes']).isEmpty ? const ['auto', 'host', 'swiftshader_indirect'] : strList(c.data?['gpu_modes'])),
  ];
  String? error;
  final ok = await showForm<bool>(
    context,
    title: 'Start ${str(a['display_name']).isEmpty ? a['name'] : a['display_name']}',
    builder: (ctx) {
      return StatefulBuilder(
        builder: (ctx, set) {
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Note('${a['android_name']} · on the Neximus server${display ? '' : ' (it has no display: the emulator runs headless, and is used from the Screen tab)'}.'),
              CheckboxListTile(
                dense: true,
                contentPadding: EdgeInsets.zero,
                value: headless || !display,
                onChanged: display ? (v) => set(() => headless = v == true) : null,
                title: const Text('Headless (no window, no audio)'),
              ),
              CheckboxListTile(
                dense: true,
                contentPadding: EdgeInsets.zero,
                value: cold,
                onChanged: (v) => set(() => cold = v == true),
                title: const Text('Cold boot (ignore the quick-boot snapshot)'),
              ),
              CheckboxListTile(dense: true, contentPadding: EdgeInsets.zero, value: wipe, onChanged: (v) => set(() => wipe = v == true), title: const Text('Wipe data first (factory reset)')),
              CheckboxListTile(dense: true, contentPadding: EdgeInsets.zero, value: noAnim, onChanged: (v) => set(() => noAnim = v == true), title: const Text('No boot animation (boots faster)')),
              FieldRow([
                Pick<String>('Graphics', gpu, [for (final g in gpus) (g, g.isEmpty ? 'The AVD\'s setting (${gpuLabel(str(a['gpu']))})' : gpuLabel(g))], (v) => set(() => gpu = v)),
                Field('Console port (even, 5554–5682)', port, number: true, hint: 'first free'),
              ]),
              if (!display) const Note('Without a display, Automatic and Host graphics become software rendering (SwiftShader).'),
              FormError(error),
              FormButtons(
                ok: 'Start',
                onOk: () {
                  final p = port.text.trim();
                  final n = int.tryParse(p);
                  if (p.isNotEmpty && (n == null || n < 5554 || n > 5682 || n.isOdd)) {
                    return set(() => error = 'Port: an even number from 5554 to 5682, or empty for the first free one.');
                  }
                  Navigator.pop(ctx, true);
                },
              ),
            ],
          );
        },
      );
    },
  );
  if (ok != true || !context.mounted) return;
  final p = int.tryParse(port.text.trim());
  final opts = {'headless': display ? headless : true, 'cold': cold, 'wipe': wipe, 'gpu': gpu, 'no_boot_anim': noAnim, 'port': p};
  if (wipe && !await confirm(context, 'Wipe data', message: 'Start ${a['name']} with its data wiped? Apps and files on it are lost.', ok: 'Wipe and start', danger: true)) return;
  AvdController.startOptions = {...opts, 'wipe': false};
  await c.start(a, opts);
}

Future<void> avdAct(BuildContext context, AvdController c, String x, J a) async {
  final name = str(a['name']);
  try {
    if (x == 'edit') {
      final hw = _HwFields(a);
      String? error;
      final ok = await showForm<bool>(
        context,
        title: 'Hardware of $name',
        builder: (ctx) {
          return StatefulBuilder(
            builder: (ctx, set) {
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  const Note('A new SD card size makes a new, empty SD card.'),
                  hw.build(c, set),
                  FormError(error),
                  FormButtons(
                    ok: 'Save',
                    onOk: () {
                      final e = hw.error();
                      if (e != null) return set(() => error = e);
                      Navigator.pop(ctx, true);
                    },
                  ),
                ],
              );
            },
          );
        },
      );
      if (ok != true) return;
      await c.api!.post('/api/avd/edit', {'name': name, 'hw': hw.json});
      c.onMessage?.call('$name saved.', false);
    } else if (x == 'duplicate' || x == 'rename') {
      final taken = {for (final v in c.avds) str(v['name'])};
      var n = x == 'duplicate' ? '${name}_copy' : name;
      for (var i = 2; x == 'duplicate' && taken.contains(n); i++) {
        n = '${name}_copy$i';
      }
      final v = (await prompt(
        context,
        x == 'duplicate' ? 'Duplicate $name' : 'Rename $name',
        initial: n,
        hint: x == 'duplicate' ? 'The copy gets the settings and the data of this AVD (not its snapshots).' : 'Letters, digits, dot, dash and underscore.',
      ))?.trim();
      if (v == null || v.isEmpty || v == name) return;
      if (!avdNameRe.hasMatch(v)) return c.onMessage?.call('Name: letters, digits, dot, dash and underscore, at most 64.', true);
      if (taken.contains(v)) return c.onMessage?.call('There is an AVD named $v already.', true);
      if (x == 'duplicate') c.onMessage?.call('Copying $name…', false);
      await c.api!.post('/api/avd/$x', {'name': name, 'new': v});
      c.onMessage?.call(x == 'duplicate' ? '$v made from $name.' : 'Renamed to $v.', false);
      await c.poll();
      if (x == 'rename' && context.mounted) await Navigator.of(context).maybePop();
      if (c.openKey != null) {
        c.openKey!('avd:$v');
      } else {
        c.select('avd:$v');
      }
    } else if (x == 'wipe') {
      if (!await confirm(
        context,
        'Wipe data',
        message: 'Wipe the data of $name? Its apps, files, settings and quick-boot snapshots are deleted; the next start is like a new device.',
        ok: 'Wipe data',
        danger: true,
      )) {
        return;
      }
      await c.api!.post('/api/avd/wipe', {'name': name});
      c.onMessage?.call('$name wiped.', false);
    } else if (x == 'delete') {
      if (!await confirm(context, 'Delete AVD', message: 'Delete $name and its folder (${mb(numOf(a['size_on_disk_mb']))})? This cannot be undone.', ok: 'Delete', danger: true)) return;
      await c.api!.post('/api/avd/delete', {'name': name});
      c.onMessage?.call('$name deleted.', false);
      c.select(null);
      if (context.mounted) Navigator.of(context).maybePop();
    }
  } catch (e) {
    c.onMessage?.call('$e', true);
  }
  c.poll();
}

// ---------------------------------------------------------------- system images

class _Images extends StatefulWidget {
  const _Images({required this.c});
  final AvdController c;
  @override
  State<_Images> createState() => _ImagesState();
}

class _ImagesState extends State<_Images> {
  final _q = TextEditingController();
  String _api = '', _group = '', _abi = 'host';
  bool _installed = false, _obsolete = false;

  AvdController get c => widget.c;

  @override
  void initState() {
    super.initState();
    _q.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _q.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final imgs = c.images;
    final all = asList(imgs?['images']);
    final hostAbi = str(imgs?['host_abi']).isNotEmpty ? str(imgs?['host_abi']) : (str(c.sdk['host_abi']).isNotEmpty ? str(c.sdk['host_abi']) : 'x86_64');
    final apis = <String, String>{for (final i in all) str(i['api']): str(i['android_name'])};
    final groups = {for (final i in all) str(i['tag_group'])}.toList();
    final abis = {for (final i in all) str(i['abi'])}.where((a) => a != hostAbi).toList();
    final ql = _q.text.trim().toLowerCase();
    final list = all.where((i) {
      final hay = '${i['android_name']} api ${i['api']} ${i['tag_label']} ${i['tag_group']} ${i['abi']} ${i['pkg']} ${i['description']}'.toLowerCase();
      return (ql.isEmpty || hay.contains(ql)) &&
          (_api.isEmpty || str(i['api']) == _api) &&
          (_group.isEmpty || str(i['tag_group']) == _group) &&
          (_abi.isEmpty || (_abi == 'host' ? i['abi'] == hostAbi : i['abi'] == _abi)) &&
          (!_installed || i['installed'] == true) &&
          (_obsolete || i['obsolete'] != true || i['installed'] == true);
    }).toList();
    final rec = list.where((i) => i['recommended'] == true).toList();
    final rest = list.where((i) => i['recommended'] != true).toList();
    final now = DateTime.now().millisecondsSinceEpoch / 1000;
    final jobs = c.jobs
        .where((j) => str(j['kind']).startsWith('image-') && !c.closedJobs.contains(str(j['id'])) && (j['done'] != true || (j['finished'] is num && now - (j['finished'] as num) < 60)))
        .toList();
    final rows = <Object>[
      if (rec.isNotEmpty) 'Recommended for this machine ($hostAbi, Google APIs / Google Play)',
      ...rec,
      if (rest.isNotEmpty) '${rec.isNotEmpty ? 'Other images' : 'Images'} (${rest.length})',
      ...rest,
    ];
    final canList = c.data == null || c.okFor('images');
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(4, 4, 8, 0),
          child: Row(
            children: [
              TextButton.icon(onPressed: () => c.setView('devices'), icon: const Icon(Icons.arrow_back), label: const Text('Devices')),
              const Spacer(),
              TextButton.icon(onPressed: c.imagesLoading ? null : () => c.loadImages(refresh: true), icon: const Icon(Icons.refresh), label: const Text('Refresh list')),
            ],
          ),
        ),
        Expanded(
          child: !canList
              ? Padding(
                  padding: const EdgeInsets.all(16),
                  child: Text('Listing and downloading images needs sdkmanager and Java. ${strList(c.sdk['hints']).join(' ')}', style: TextStyle(color: nx.bad)),
                )
              : ListView.builder(
                  padding: const EdgeInsets.only(bottom: 24),
                  itemCount: rows.length + 1,
                  itemBuilder: (context, i) {
                    if (i == 0) {
                      return Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 12),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            SearchField(controller: _q, onChanged: (_) {}, hint: 'Search Android version, API, tag…'),
                            const Gap(8),
                            FieldRow([
                              Pick<String>('Android version', _api, [
                                ('', 'All Android versions'),
                                for (final e in apis.entries) (e.key, '${e.value} (API ${e.key})'),
                              ], (v) => setState(() => _api = v)),
                              Pick<String>('Kind', _group, [('', 'All kinds'), for (final g in groups) (g, g)], (v) => setState(() => _group = v)),
                              Pick<String>('ABI', _abi, [('host', '$hostAbi (fast here)'), ('', 'All ABIs'), for (final a in abis) (a, a)], (v) => setState(() => _abi = v)),
                            ]),
                            Wrap(
                              spacing: 6,
                              children: [
                                FilterChip(label: const Text('Installed only'), selected: _installed, onSelected: (v) => setState(() => _installed = v)),
                                FilterChip(label: const Text('Obsolete too'), selected: _obsolete, onSelected: (v) => setState(() => _obsolete = v)),
                              ],
                            ),
                            ExpansionTile(
                              tilePadding: EdgeInsets.zero,
                              title: const Text('Licences: downloading an image accepts the Android SDK licence', style: TextStyle(fontSize: 13.5)),
                              children: [
                                Note(str(imgs?['note'] ?? c.data?['licence_note'])),
                                if (str(imgs?['licence']).isNotEmpty)
                                  MonoBlock(str(imgs?['licence']), maxHeight: 300)
                                else
                                  const Note('The full text is shown once an SDK package that carries it is installed (sdkmanager prints it while it installs, in its log).'),
                                if (strList(imgs?['accepted']).isNotEmpty) Note('Accepted already: ${strList(imgs?['accepted']).join(', ')}'),
                              ],
                            ),
                            for (final j in jobs) AvdJobTile(c: c, j: j),
                            if (c.imagesLoading && imgs == null) const Padding(padding: EdgeInsets.all(16), child: Text('Asking the Android repository for the images (sdkmanager --list)…')),
                            if (c.imagesLoading) const LinearProgressIndicator(minHeight: 2),
                            if (imgs?['error'] != null)
                              Padding(
                                padding: const EdgeInsets.all(8),
                                child: Text(str(imgs!['error']), style: TextStyle(color: nx.bad)),
                              ),
                            if (imgs != null && imgs['error'] == null && all.isEmpty) const Note('No images listed.'),
                            if (all.isNotEmpty && list.isEmpty) const Note('No image matches the filters.'),
                          ],
                        ),
                      );
                    }
                    final row = rows[i - 1];
                    if (row is String) {
                      return Padding(
                        padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
                        child: Text(
                          row,
                          style: TextStyle(color: nx.text2, fontWeight: FontWeight.w600),
                        ),
                      );
                    }
                    return _ImageTile(c: c, i: row as J, job: jobs.where((j) => j['target'] == row['pkg'] && j['done'] != true).firstOrNull);
                  },
                ),
        ),
      ],
    );
  }
}

class _ImageTile extends StatelessWidget {
  const _ImageTile({required this.c, required this.i, this.job});
  final AvdController c;
  final J i;
  final J? job;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final installed = i['installed'] == true;
    final pkg = str(i['pkg']);
    final sub = '$pkg${str(i['revision']).isEmpty ? '' : ' · rev ${i['revision']}'}${numOf(i['size_mb']) > 0 ? ' · ${mb(numOf(i['size_mb']))}' : ''}';
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 8, 8),
        child: Row(
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Wrap(
                    spacing: 6,
                    runSpacing: 4,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text(str(i['android_name']), style: const TextStyle(fontWeight: FontWeight.w600)),
                      Text('API ${i['api']}', style: TextStyle(color: nx.muted)),
                      Tag(str(i['tag_label'])),
                      Tag(str(i['abi'])),
                      if (i['recommended'] == true) Tag('recommended', color: nx.good),
                      if (i['obsolete'] == true) Tag('obsolete', color: nx.muted),
                    ],
                  ),
                  Text(
                    sub,
                    style: TextStyle(fontSize: 11.5, color: nx.muted, fontFamily: mono),
                    overflow: TextOverflow.ellipsis,
                  ),
                  if (job != null)
                    Text('${job!['kind'] == 'image-install' ? 'Downloading' : 'Removing'}${job!['percent'] != null ? ' ${job!['percent']}%' : '…'}', style: TextStyle(fontSize: 12, color: nx.warn)),
                  if (installed && job == null) Text('✓ installed', style: TextStyle(fontSize: 12, color: nx.good)),
                ],
              ),
            ),
            if (installed)
              OutlinedButton(onPressed: job != null ? null : () => _remove(context), child: const Text('Remove'))
            else
              FilledButton(onPressed: job != null ? null : () => _install(context), child: const Text('Download')),
          ],
        ),
      ),
    );
  }

  Future<void> _install(BuildContext context) async {
    final ok = await confirm(
      context,
      'Download a system image',
      message:
          '${i['android_name']} (API ${i['api']}) · ${i['tag_label']} · ${i['abi']}\n\n'
          'About 1 GB or more, downloaded by sdkmanager on the server; the progress shows here and in the list.\n\n'
          '${str(c.images?['note'] ?? c.data?['licence_note'])}',
      ok: 'Accept and download',
    );
    if (!ok || !context.mounted) return;
    await run(context, () => c.api!.post('/api/avd/images/install', {'pkg': i['pkg']}), done: 'Downloading: the progress is shown above the list.');
    c.poll();
  }

  Future<void> _remove(BuildContext context) async {
    try {
      final using = strList(asMap(await c.api!.get('/api/avd/images/using', query: {'pkg': str(i['pkg'])}))['avds']);
      if (!context.mounted) return;
      final warn = using.isEmpty ? '' : ' ${using.length == 1 ? 'The AVD' : 'These AVDs'} ${using.join(', ')} use${using.length == 1 ? 's' : ''} it and cannot start without it.';
      if (!await confirm(context, 'Remove system image', message: 'Remove ${i['android_name']} · ${i['tag_label']} · ${i['abi']}?$warn', ok: 'Remove', danger: true)) return;
      await c.api!.post('/api/avd/images/uninstall', {'pkg': i['pkg']});
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
    c.poll();
  }
}
