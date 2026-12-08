// A VM shown on its own (web/js/vms.js renderDetail): its state and actions (start, start paused, shut down, pause,
// resume, reset, force stop, reboot / autostart for libvirt, clone, rename, delete), and the tabs Overview (chips,
// live rates and graphs, the QEMU log of a stopped VM), Display (its screen over VNC), Console (serial or SSH
// terminal), Storage (disks, CD, snapshots, USB), Network (port forwards, shared folders, agents in the VM) and
// Settings.
import 'dart:convert';

import 'package:fl_chart/fl_chart.dart';
import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../docker/engine/net.dart';
import 'vm_controller.dart';
import 'vm_forms.dart';
import 'vm_screen.dart';

const vmTabs = ['Overview', 'Display', 'Console', 'Storage', 'Network', 'Settings'];

/// The tab of the VM shown (kept between VMs; the list's Screen / Console buttons set it): remembered (Prefs
/// 'vms.detailTab').
final vmTab = ValueNotifier<int>((Prefs.number('vms.detailTab') ?? 0).clamp(0, vmTabs.length - 1))..addListener(_saveVmTab);

void _saveVmTab() {
  if (Prefs.number('vms.detailTab') != vmTab.value) Prefs.setNumber('vms.detailTab', vmTab.value);
}

Color vmColor(BuildContext context, VmController c, J v) {
  final nx = Nx.of(context);
  if (c.busyOf(v) != null) return nx.warn;
  if (v['paused'] == true) return nx.warn;
  return v['running'] == true ? nx.good : nx.muted;
}

String rate(Object? v) => '${humanBytes(numOf(v) < 0 ? 0 : numOf(v).round())}/s';

class VmDetail extends StatelessWidget {
  const VmDetail({super.key, required this.c, required this.vmKey});
  final VmController c;
  final String vmKey;

  @override
  Widget build(BuildContext context) {
    return LiveHold(
      onChange: c.hold,
      child: ListenableBuilder(
        listenable: c,
        builder: (context, _) {
          final v = c.vm(vmKey);
          if (v == null) {
            return EmptyState(icon: Icons.computer_outlined, title: c.data == null ? 'Loading…' : 'This VM is gone');
          }
          return _Detail(c: c, v: v);
        },
      ),
    );
  }
}

class _Detail extends StatefulWidget {
  const _Detail({required this.c, required this.v});
  final VmController c;
  final J v;
  @override
  State<_Detail> createState() => _DetailState();
}

class _DetailState extends State<_Detail> with SingleTickerProviderStateMixin {
  late final TabController _tabs = TabController(length: vmTabs.length, vsync: this, initialIndex: vmTab.value);

  @override
  void initState() {
    super.initState();
    _tabs.addListener(_fromTabs);
    vmTab.addListener(_toTabs);
  }

  void _fromTabs() => vmTab.value = _tabs.index;
  void _toTabs() {
    if (_tabs.index != vmTab.value) _tabs.animateTo(vmTab.value);
  }

  @override
  void dispose() {
    vmTab.removeListener(_toTabs);
    _tabs.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = widget.c, v = widget.v;
    final nx = Nx.of(context);
    final busy = c.busyOf(v);
    final nxVm = v['kind'] == 'nx';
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
                    Icon(Icons.circle, size: 10, color: vmColor(context, c, v)),
                    const Gap.h(8),
                    Expanded(
                      child: Text(
                        str(v['name']),
                        style: const TextStyle(fontSize: 17, fontWeight: FontWeight.w600),
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    const Gap.h(6),
                    StatusChip(busy ?? str(v['state']), color: vmColor(context, c, v)),
                  ],
                ),
                const Gap(4),
                Wrap(
                  spacing: 6,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Tag(nxVm ? 'QEMU · run by Neximus' : 'libvirt'),
                    Text(
                      nxVm ? (v['pid'] != null ? 'pid ${v['pid']}' : '') : str(asMap(v['dom'])['uuid']),
                      style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted),
                    ),
                  ],
                ),
                const Gap(6),
                _Actions(c: c, v: v),
              ],
            ),
          ),
        ),
        TabBar(
          controller: _tabs,
          isScrollable: true,
          tabAlignment: TabAlignment.start,
          tabs: [for (final t in vmTabs) Tab(text: t)],
        ),
        Expanded(
          child: TabBarView(
            controller: _tabs,
            children: [
              _Overview(c: c, v: v),
              VmScreen(c: c, v: v),
              _Console(c: c, v: v),
              _Storage(c: c, v: v),
              _Network(c: c, v: v),
              _Settings(c: c, v: v),
            ],
          ),
        ),
      ],
    );
  }
}

// ---------------------------------------------------------------- actions

class _Actions extends StatelessWidget {
  const _Actions({required this.c, required this.v});
  final VmController c;
  final J v;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final busy = c.busyOf(v);
    if (busy != null) {
      return Row(
        children: [
          const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)),
          const Gap.h(8),
          Expanded(child: Text(busy)),
        ],
      );
    }
    final nxVm = v['kind'] == 'nx';
    final dom = asMap(v['dom']);
    Widget b(String op, String label, IconData icon, {bool primary = false, bool danger = false}) => primary
        ? FilledButton.tonalIcon(onPressed: () => vmOp(context, c, v, op), icon: Icon(icon, size: 18), label: Text(label))
        : OutlinedButton.icon(
            style: danger ? OutlinedButton.styleFrom(foregroundColor: nx.bad) : null,
            onPressed: () => vmOp(context, c, v, op),
            icon: Icon(icon, size: 18),
            label: Text(label),
          );
    final list = <Widget>[];
    if (v['running'] != true) {
      list.add(b('start', 'Start', Icons.play_arrow, primary: true));
      if (nxVm) {
        list.addAll([b('startpaused', 'Start paused', Icons.pause_circle_outline), b('clone', 'Clone', Icons.copy_all_outlined), b('rename', 'Rename', Icons.drive_file_rename_outline)]);
      }
      list.add(b('delete', 'Delete', Icons.delete_outline, danger: true));
    } else if (v['paused'] == true) {
      list.addAll([b('resume', 'Resume', Icons.play_arrow, primary: true), b('reset', 'Reset', Icons.restart_alt), b('force', 'Force stop', Icons.power_off, danger: true)]);
    } else {
      list.addAll([
        b('shutdown', 'Shut down', Icons.power_settings_new, primary: true),
        b('pause', 'Pause', Icons.pause),
        b('reset', 'Reset', Icons.restart_alt),
        b('force', 'Force stop', Icons.power_off, danger: true),
        if (!nxVm) b('reboot', 'Reboot', Icons.replay),
      ]);
    }
    if (!nxVm) list.add(b(dom['autostart'] == true ? 'autostart-off' : 'autostart-on', dom['autostart'] == true ? 'Autostart: on' : 'Autostart: off', Icons.power));
    return Wrap(spacing: 8, runSpacing: 8, children: list);
  }
}

Future<void> vmOp(BuildContext context, VmController c, J v, String name) async {
  final nm = str(v['name']);
  if (name == 'reset') {
    if (!await confirm(context, 'Reset', message: 'Hard reset $nm? What the guest did not save is lost.', ok: 'Reset', danger: true)) return;
  } else if (name == 'force') {
    final lv = v['kind'] == 'lv' ? ' (virsh destroy)' : '';
    if (!await confirm(context, 'Force stop', message: 'Pull the plug of $nm$lv? What the guest did not save is lost.', ok: 'Force stop', danger: true)) return;
  }
  if (!context.mounted) return;
  if (name == 'rename') {
    final n = (await prompt(context, 'Rename', initial: nm, hint: 'The new name of the VM'))?.trim();
    if (n != null && n.isNotEmpty) await c.op('rename', v, {'name': n});
    return;
  }
  if (name == 'clone') {
    final names = c.vms.map((x) => x['name']).toSet();
    var i = 2;
    while (names.contains('$nm-$i')) {
      i++;
    }
    final n = (await prompt(context, 'Clone', initial: '$nm-$i', hint: 'The name of the copy (its disks are copied; reflinks on Btrfs or XFS make that instant)'))?.trim();
    if (n != null && n.isNotEmpty) await c.op('clone', v, {'name': n});
    return;
  }
  if (name == 'delete') return deleteVm(context, c, v);
  await c.op(name, v);
}

Future<void> deleteVm(BuildContext context, VmController c, J v) async {
  if (v['running'] == true) {
    toast(context, 'Stop the VM first.', error: true);
    return;
  }
  final nxVm = v['kind'] == 'nx';
  final disks = [for (final d in asList(asMap(v['def'])['disks'])) shortPath(d['path'])];
  var keep = false;
  final ok = await showForm<bool>(
    context,
    title: 'Delete ${v['name']}?',
    builder: (ctx) {
      return StatefulBuilder(
        builder: (ctx, set) {
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Text(
                nxVm
                    ? 'The VM, its UEFI variables, TPM state and logs are removed. Its disk images too, unless you keep them.'
                    : 'The libvirt domain is undefined (virsh undefine). Without "Keep", its storage volumes are removed too.',
              ),
              if (nxVm && disks.isNotEmpty) ...[const Gap(8), MonoBlock(disks.join('\n'))],
              CheckboxListTile(dense: true, contentPadding: EdgeInsets.zero, value: keep, onChanged: (x) => set(() => keep = x == true), title: const Text('Keep the disk images')),
              FormButtons(ok: 'Delete', danger: true, onOk: () => Navigator.pop(ctx, true)),
            ],
          );
        },
      );
    },
  );
  if (ok != true) return;
  final r = await c.op('delete', v, {'keep': keep});
  if (r != null && context.mounted) {
    c.select(null);
    Navigator.of(context).maybePop();
  }
}

// ---------------------------------------------------------------- overview

class _Overview extends StatelessWidget {
  const _Overview({required this.c, required this.v});
  final VmController c;
  final J v;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final d = asMap(v['def']);
    final dom = asMap(v['dom']);
    final chips = <(String, String)>[];
    if (d.isNotEmpty) {
      chips.add(('${d['arch']} · ${d['machine']}', 'Architecture and machine type'));
      chips.add(('${d['cpus']} vCPU', 'Virtual CPUs'));
      chips.add((gib(numOf(d['memory'])), 'Memory'));
      chips.add((d['firmware'] == 'uefi' ? 'UEFI${d['secureBoot'] == true ? ' · Secure Boot' : ''}' : 'BIOS', 'Firmware'));
      if (d['tpm'] == true) chips.add(('TPM 2.0', 'swtpm'));
      final fw = asList(d['portForwards']).map((f) => ' · ${f['hostPort']}→${f['guestPort']}').join();
      chips.add((
        d['network'] == 'bridge'
            ? 'bridge ${d['bridge']}'
            : d['network'] == 'none'
            ? 'no network'
            : 'NAT$fw',
        'Network',
      ));
      final disks = asList(d['disks']);
      for (var n = 0; n < disks.length; n++) {
        chips.add(('disk$n ${disks[n]['format']}', str(disks[n]['path'])));
      }
      if (str(d['cdrom']).isNotEmpty) chips.add(('ISO ${str(d['cdrom']).split('/').last}', str(d['cdrom'])));
      if (asList(d['sharedFolders']).isNotEmpty) chips.add(('${asList(d['sharedFolders']).length} shared folder(s) · ${c.host['shareKind'] ?? ''}', 'Shared folders'));
      if (str(d['seed']).isNotEmpty) chips.add(('cloud-init', str(d['seed'])));
      if (d['autostart'] == true) chips.add(('starts with Neximus', 'Autostart'));
    } else if (dom.isNotEmpty) {
      chips.add(('${dom['vcpus']} vCPU', 'Virtual CPUs'));
      chips.add((gib(numOf(dom['memoryMib'])), 'Memory'));
      chips.add((dom['persistent'] == true ? 'persistent' : 'transient', 'libvirt domain'));
      chips.add((dom['autostart'] == true ? 'autostart' : 'no autostart', 'Starts with the host'));
    }
    var note = '';
    if (d.isNotEmpty) {
      final ssh = asList(d['portForwards']).where((f) => numOf(f['guestPort']) == 22 && f['proto'] != 'udp').firstOrNull;
      if (ssh != null) {
        note = 'SSH: ssh -p ${ssh['hostPort']} ${str(d['sshUser']).isEmpty ? '' : '${d['sshUser']}@'}127.0.0.1${c.hostId.isNotEmpty ? ' (on ${c.host['name']})' : ' (on the Neximus server)'}';
      }
      if (str(d['notes']).isNotEmpty) note = note.isEmpty ? str(d['notes']) : '$note\n${d['notes']}';
    } else if (dom.isNotEmpty) {
      note = 'Managed by libvirt (qemu:///system): edit its hardware with virt-manager or virsh edit ${v['name']}.';
    }
    final r = asMap(v['rates']);
    final running = v['running'] == true;
    final hist = asMap(c.data?['hist']);
    final memMax = d.isNotEmpty ? numOf(d['memory']) : numOf(dom['memoryMib']);
    final log = str(c.data?['log']);
    return ListView(
      padding: const EdgeInsets.all(12),
      children: [
        Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            for (final (t, tip) in chips)
              Tooltip(
                message: tip,
                child: Chip(label: Text(t), visualDensity: VisualDensity.compact),
              ),
          ],
        ),
        if (running && r.isNotEmpty) ...[
          const Gap(8),
          Wrap(
            spacing: 6,
            runSpacing: 6,
            children: [
              for (final t in [
                'CPU ${numOf(r['cpuVm']).round()}% (${numOf(r['cpu']).round()}% of a host core)',
                'RAM ${gib(numOf(r['memMib']).round())}',
                'disk ↓${rate(r['diskRd'])} ↑${rate(r['diskWr'])}',
                'net ↓${rate(r['netRx'])} ↑${rate(r['netTx'])}',
              ])
                Chip(
                  label: Text(t),
                  visualDensity: VisualDensity.compact,
                  side: BorderSide(color: nx.good.withValues(alpha: 0.5)),
                ),
            ],
          ),
        ],
        if (note.isNotEmpty) ...[const Gap(10), MonoBlock(note)],
        const Gap(10),
        if (running && hist.isNotEmpty) ...[
          _Chart(
            title: 'CPU and memory',
            max: 100,
            format: (x) => '${x.round()}%',
            series: [
              ('CPU %', nx.accent2, [for (final x in (hist['cpu'] as List? ?? const [])) numOf(x).toDouble()]),
              ('Memory %', nx.good, [for (final x in (hist['mem'] as List? ?? const [])) memMax > 0 ? numOf(x) / memMax * 100 : 0.0]),
            ],
          ),
          const Gap(10),
          _Chart(
            title: 'Disk and network',
            format: (x) => rate(x),
            series: [
              ('disk read', const Color(0xFF38BDF8), [for (final x in (hist['diskRd'] as List? ?? const [])) numOf(x).toDouble()]),
              ('disk write', const Color(0xFFF59E0B), [for (final x in (hist['diskWr'] as List? ?? const [])) numOf(x).toDouble()]),
              (v['kind'] == 'nx' ? 'net in ≈' : 'net in', const Color(0xFF10B981), [for (final x in (hist['netRx'] as List? ?? const [])) numOf(x).toDouble()]),
              (v['kind'] == 'nx' ? 'net out ≈' : 'net out', const Color(0xFFEC4899), [for (final x in (hist['netTx'] as List? ?? const [])) numOf(x).toDouble()]),
            ],
          ),
        ] else
          Note(running ? 'The graphs fill in as the VM runs.' : 'Start the VM for its live graphs.', color: nx.muted),
        if (log.isNotEmpty && !running) ...[const Gap(10), Text('Last lines of the QEMU log', style: TextStyle(color: nx.muted)), const Gap(4), MonoBlock(log)],
      ],
    );
  }
}

class _Chart extends StatelessWidget {
  const _Chart({required this.title, required this.series, required this.format, this.max});
  final String title;
  final List<(String, Color, List<double>)> series;
  final String Function(double) format;
  final double? max;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final all = [for (final s in series) ...s.$3];
    final top = max ?? ((all.isEmpty ? 1.0 : all.reduce((a, b) => a > b ? a : b)) * 1.15).clamp(1.0, double.infinity);
    final n = series.fold<int>(2, (m, s) => s.$3.length > m ? s.$3.length : m);
    return Container(
      padding: const EdgeInsets.fromLTRB(10, 8, 10, 8),
      decoration: BoxDecoration(
        color: nx.panel,
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: nx.line),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Wrap(
            spacing: 10,
            runSpacing: 4,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(title, style: const TextStyle(fontWeight: FontWeight.w600)),
              for (final (label, color, values) in series)
                Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Container(width: 10, height: 3, color: color),
                    const Gap.h(4),
                    Text('$label${values.isEmpty ? '' : ' ${format(values.last)}'}', style: TextStyle(fontSize: 12, color: nx.text2)),
                  ],
                ),
              Text('max ${format(top)}', style: TextStyle(fontSize: 11.5, color: nx.muted)),
            ],
          ),
          const Gap(6),
          SizedBox(
            height: 120,
            child: LineChart(
              LineChartData(
                minX: 0,
                maxX: (n - 1).toDouble(),
                minY: 0,
                maxY: top,
                titlesData: const FlTitlesData(show: false),
                borderData: FlBorderData(show: false),
                lineTouchData: const LineTouchData(enabled: false),
                gridData: FlGridData(
                  show: true,
                  drawVerticalLine: false,
                  horizontalInterval: top / 4,
                  getDrawingHorizontalLine: (_) => FlLine(color: nx.line, strokeWidth: 0.6),
                ),
                lineBarsData: [
                  for (final (_, color, values) in series)
                    if (values.length >= 2)
                      LineChartBarData(
                        spots: [for (var i = 0; i < values.length; i++) FlSpot((i + n - values.length).toDouble(), values[i].clamp(0, top).toDouble())],
                        color: color,
                        barWidth: 1.6,
                        dotData: const FlDotData(show: false),
                        belowBarData: BarAreaData(show: true, color: color.withValues(alpha: 0.12)),
                      ),
                ],
              ),
              duration: Duration.zero,
            ),
          ),
        ],
      ),
    );
  }
}

// ---------------------------------------------------------------- console

class _Console extends StatelessWidget {
  const _Console({required this.c, required this.v});
  final VmController c;
  final J v;

  Future<void> _open(BuildContext context, String kind, [J extra = const {}]) async {
    try {
      var r = asMap(await c.api!.post('/api/vms/console', {...c.sel(v), 'kind': kind, ...extra}));
      if (r['needsUser'] == true && context.mounted) {
        final user = (await prompt(context, 'SSH user', initial: str(r['user']), hint: 'The user to log in as in the guest'))?.trim();
        if (user == null || user.isEmpty) return;
        r = asMap(await c.api!.post('/api/vms/console', {...c.sel(v), 'kind': kind, 'user': user, ...extra}));
      }
      await c.poll();
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final con = asMap(v['console']);
    final def = asMap(v['def']);
    final canSsh = asList(def['portForwards']).any((f) => numOf(f['guestPort']) == 22 && f['proto'] != 'udp');
    final running = v['running'] == true;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(8, 4, 8, 4),
          child: Wrap(
            spacing: 6,
            runSpacing: 4,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              OutlinedButton.icon(onPressed: v['kind'] == 'nx' && running ? () => _open(context, 'serial') : null, icon: const Icon(Icons.cable, size: 18), label: const Text('Serial console')),
              OutlinedButton.icon(onPressed: canSsh && running ? () => _open(context, 'ssh') : null, icon: const Icon(Icons.terminal, size: 18), label: const Text('SSH')),
              if (con.isNotEmpty)
                TextButton.icon(
                  style: TextButton.styleFrom(foregroundColor: nx.bad),
                  onPressed: () async {
                    await run(context, () => c.api!.delete('/api/vms/console', null, c.sel(v)));
                    c.poll();
                  },
                  icon: const Icon(Icons.close, size: 18),
                  label: const Text('Close'),
                ),
              if (con.isNotEmpty)
                IconButton(
                  tooltip: 'Full screen',
                  icon: const Icon(Icons.fullscreen),
                  onPressed: () => pushPage(
                    context,
                    title: str(v['name']),
                    subtitle: str(con['kind']),
                    body: ServerTerminal(path: '/ws/vms/console', query: {'id': str(con['id'])}),
                  ),
                ),
              if (con.isNotEmpty) Text('${con['kind']} · ${con['live'] == true ? 'connected' : 'closed'}', style: TextStyle(color: nx.muted, fontSize: 12.5)),
            ],
          ),
        ),
        Expanded(
          child: con.isEmpty
              ? EmptyState(
                  icon: Icons.terminal,
                  title: running ? 'No console open' : 'The VM is not running',
                  message: 'Open the serial console (Linux guests print their boot and a login on ttyS0), or SSH into the guest.',
                )
              : ServerTerminal(key: ValueKey(con['id']), path: '/ws/vms/console', query: {'id': str(con['id'])}, autofocus: false),
        ),
      ],
    );
  }
}

/// Opens a console of [v] and shows its tab (from the list's Console button, or the Network tab's SSH).
Future<void> openVmConsole(BuildContext context, VmController c, J v, String kind, [J extra = const {}]) => _Console(c: c, v: v)._open(context, kind, extra);

// ---------------------------------------------------------------- storage

class _Storage extends StatefulWidget {
  const _Storage({required this.c, required this.v});
  final VmController c;
  final J v;
  @override
  State<_Storage> createState() => _StorageState();
}

class _StorageState extends State<_Storage> with AutomaticKeepAliveClientMixin {
  J? _disks, _snaps, _usb;
  String? _diskErr, _snapErr, _usbErr;
  String _sig = '';

  VmController get c => widget.c;
  J get v => widget.v;

  @override
  bool get wantKeepAlive => true;

  String _sigOf(J v) => '${v['key']}|${v['running']}|${v['paused']}|${jsonEncode(v['def'] ?? v['dom'])}|${v['busy'] != null}';

  @override
  void initState() {
    super.initState();
    _sig = _sigOf(v);
    _loadAll();
  }

  @override
  void didUpdateWidget(covariant _Storage old) {
    super.didUpdateWidget(old);
    final s = _sigOf(v);
    if (s != _sig) {
      _sig = s;
      _loadAll();
    }
  }

  void _loadAll() {
    _loadDisks();
    _loadSnaps();
    _loadUsb();
  }

  Future<void> _loadDisks() async {
    try {
      final r = asMap(await c.api!.get('/api/vms/storage', query: c.sel(v)));
      if (mounted) {
        setState(() {
          _disks = r;
          _diskErr = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _diskErr = '$e');
    }
  }

  Future<void> _loadSnaps() async {
    try {
      final r = asMap(await c.api!.get('/api/vms/snapshots', query: c.sel(v)));
      if (mounted) {
        setState(() {
          _snaps = r;
          _snapErr = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _snapErr = '$e');
    }
  }

  Future<void> _loadUsb() async {
    try {
      final r = asMap(await c.api!.get('/api/vms/usb', query: c.sel(v)));
      if (mounted) {
        setState(() {
          _usb = r;
          _usbErr = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _usbErr = '$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final nx = Nx.of(context);
    final nxVm = v['kind'] == 'nx';
    final running = v['running'] == true;
    final def = asMap(v['def']);
    final disks = asList(_disks?['disks']);
    return RefreshIndicator(
      onRefresh: () async => _loadAll(),
      child: ListView(
        padding: const EdgeInsets.only(bottom: 24),
        children: [
          Section(
            title: 'Disks',
            trailing: nxVm
                ? Wrap(
                    children: [
                      IconButton(tooltip: 'New disk', icon: const Icon(Icons.add), onPressed: () => _newDisk(context)),
                      IconButton(tooltip: 'Attach a disk file', icon: const Icon(Icons.attach_file), onPressed: () => _attach(context)),
                    ],
                  )
                : null,
            children: [
              if (_disks == null && _diskErr == null) const LinearProgressIndicator(minHeight: 2),
              if (_diskErr != null) Text(_diskErr!, style: TextStyle(color: nx.bad)),
              if (_disks?['libvirt'] == true) const Note('The disks of a libvirt VM are managed by libvirt (virt-manager, virsh vol-*).'),
              if (_disks != null && _disks!['libvirt'] != true && disks.isEmpty) const Note('No disk: the VM boots from its ISO only.'),
              for (var n = 0; n < disks.length; n++)
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  leading: const Icon(Icons.album_outlined),
                  title: Text('disk$n · ${disks[n]['format']} · ${disks[n]['bus']}'),
                  subtitle: Text('${disks[n]['size'] ?? '…'}\n${disks[n]['short']}', style: const TextStyle(fontFamily: mono, fontSize: 11.5)),
                  isThreeLine: true,
                  trailing: PopupMenuButton<String>(
                    onSelected: (a) => _disk(context, n, disks[n], a),
                    itemBuilder: (_) => const [
                      PopupMenuItem(value: 'resize', child: Text('Grow…')),
                      PopupMenuItem(value: 'convert', child: Text('Convert qcow2 ↔ raw…')),
                      PopupMenuItem(value: 'detach', child: Text('Detach (the file stays)')),
                    ],
                  ),
                ),
            ],
          ),
          if (nxVm)
            Section(
              title: 'CD / DVD',
              children: [
                Text(str(def['cdrom']).isEmpty ? 'empty' : shortPath(def['cdrom']), style: const TextStyle(fontFamily: mono, fontSize: 12.5)),
                const Gap(6),
                Wrap(
                  spacing: 8,
                  children: [
                    OutlinedButton.icon(
                      onPressed: () async {
                        final p = await pickHostPath(context, c, title: 'Insert an ISO', exts: const ['.iso']);
                        if (p != null) c.op('iso', v, {'path': p});
                      },
                      icon: const Icon(Icons.album, size: 18),
                      label: const Text('Insert ISO…'),
                    ),
                    OutlinedButton.icon(onPressed: str(def['cdrom']).isEmpty ? null : () => c.op('iso', v, {'path': ''}), icon: const Icon(Icons.eject, size: 18), label: const Text('Eject')),
                  ],
                ),
              ],
            ),
          Section(
            title: 'Snapshots',
            trailing: Wrap(
              children: [
                IconButton(tooltip: 'Take snapshot', icon: const Icon(Icons.add_a_photo_outlined), onPressed: () => _takeSnap(context)),
                IconButton(tooltip: 'Read the snapshots again', icon: const Icon(Icons.refresh), onPressed: _loadSnaps),
              ],
            ),
            children: [
              if (_snapErr != null) Text(_snapErr!, style: TextStyle(color: nx.bad)),
              if (str(_snaps?['note']).isNotEmpty) Note(str(_snaps?['note'])),
              for (final s in asList(_snaps?['rows']))
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  leading: const Icon(Icons.photo_camera_outlined),
                  title: Text(str(s['name'])),
                  subtitle: Text('${s['date']}${str(s['size']).isEmpty ? '' : ' · ${s['size']}'}${s['full'] == true ? ' · with RAM' : ' · disks only'}${s['current'] == true ? ' · current' : ''}'),
                  trailing: Wrap(
                    children: [
                      if (nxVm && !running && s['full'] == true)
                        TextButton(onPressed: () => c.op('snapshot', v, {'action': 'startfrom', 'name': str(s['name'])}), child: const Text('Start from it'))
                      else
                        TextButton(onPressed: () => _snapAct(context, 'revert', str(s['name'])), child: const Text('Revert')),
                      IconButton(
                        tooltip: 'Delete',
                        icon: Icon(Icons.delete_outline, color: nx.bad),
                        onPressed: () => _snapAct(context, 'delete', str(s['name'])),
                      ),
                    ],
                  ),
                ),
            ],
          ),
          Section(
            title: 'USB devices',
            trailing: IconButton(tooltip: 'Look again', icon: const Icon(Icons.refresh), onPressed: _loadUsb),
            children: [
              if (_usbErr != null) Text(_usbErr!, style: TextStyle(color: nx.bad)),
              if (str(_usb?['note']).isNotEmpty) Note(str(_usb?['note'])),
              for (final d in asList(_usb?['devices']))
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  leading: const Icon(Icons.usb),
                  title: Text(str(d['name'])),
                  subtitle: Text('${d['id']} · bus ${d['bus']} dev ${d['dev']}', style: const TextStyle(fontFamily: mono, fontSize: 11.5)),
                  trailing: d['attached'] == true
                      ? TextButton(
                          style: TextButton.styleFrom(foregroundColor: nx.bad),
                          onPressed: () => _usbAct('detach', str(d['id'])),
                          child: const Text('Detach'),
                        )
                      : TextButton(onPressed: () => _usbAct('attach', str(d['id'])), child: const Text('Give to the VM')),
                ),
            ],
          ),
        ],
      ),
    );
  }

  Future<void> _usbAct(String action, String dev) async {
    final r = await c.op('usb', v, {'action': action, 'dev': dev});
    if (r != null) Future.delayed(const Duration(milliseconds: 1500), _loadUsb);
  }

  Future<void> _newDisk(BuildContext context) async {
    if (v['running'] == true) return toast(context, 'Stop the VM to add a disk.', error: true);
    final g = (await prompt(context, 'New disk', initial: '20', hint: 'Size in GiB (qcow2: the file grows as the guest writes)'))?.trim();
    if (g != null && g.isNotEmpty) c.op('disk-new', v, {'sizeGib': g});
  }

  Future<void> _attach(BuildContext context) async {
    if (v['running'] == true) return toast(context, 'Stop the VM to attach a disk.', error: true);
    final p = await pickHostPath(context, c, title: 'Attach a disk image', exts: const ['.qcow2', '.img', '.raw']);
    if (p != null) c.op('disk-attach', v, {'path': p});
  }

  Future<void> _disk(BuildContext context, int n, J disk, String a) async {
    final running = v['running'] == true;
    if (a == 'resize') {
      final cur = numOf(disk['virtualGib']);
      final g = (await prompt(
        context,
        'Grow the disk',
        initial: cur > 0 ? '${cur.ceil() + 10}' : '40',
        hint: 'The new size in GiB (bigger than now). Grow the partition in the guest afterwards.',
      ))?.trim();
      if (g != null && g.isNotEmpty) c.op('disk-resize', v, {'index': n, 'sizeGib': g});
    } else if (a == 'convert') {
      if (running) return toast(context, 'Stop the VM to convert a disk.', error: true);
      final to = disk['format'] == 'qcow2' ? 'raw' : 'qcow2';
      if (await confirm(context, 'Convert', message: 'Convert disk$n to $to? The new file is made next to the old one, which is kept (delete it yourself when the VM works).', ok: 'Convert')) {
        c.op('disk-convert', v, {'index': n});
      }
    } else {
      if (running) return toast(context, 'Stop the VM to detach a disk.', error: true);
      if (await confirm(context, 'Detach', message: 'Remove disk$n from the VM? The file stays: ${disk['path']}', ok: 'Detach', danger: true)) {
        c.op('disk-detach', v, {'index': n});
      }
    }
  }

  Future<void> _takeSnap(BuildContext context) async {
    final name = (await prompt(
      context,
      'Take a snapshot',
      initial: str(_snaps?['default']).isEmpty ? 'snap' : str(_snaps?['default']),
      hint: v['running'] == true ? 'A running VM saves its RAM too (it pauses while it is written; every disk must be qcow2).' : 'The VM is stopped: the disks only.',
    ))?.trim();
    if (name != null && name.isNotEmpty) c.op('snapshot', v, {'action': 'create', 'name': name});
  }

  Future<void> _snapAct(BuildContext context, String action, String name) async {
    if (action == 'revert') {
      if (!await confirm(context, 'Snapshot', message: 'Go back to the snapshot $name? What changed since is lost.', ok: 'Revert', danger: true)) return;
    } else if (action == 'delete') {
      if (!await confirm(context, 'Snapshot', message: 'Delete the snapshot $name?', ok: 'Delete', danger: true)) return;
    }
    c.op('snapshot', v, {'action': action, 'name': name});
  }
}

// ---------------------------------------------------------------- network

class _Network extends StatefulWidget {
  const _Network({required this.c, required this.v});
  final VmController c;
  final J v;
  @override
  State<_Network> createState() => _NetworkState();
}

class _NetworkState extends State<_Network> with AutomaticKeepAliveClientMixin {
  J? _r;
  String? _err;
  String _sig = '';

  VmController get c => widget.c;
  J get v => widget.v;

  @override
  bool get wantKeepAlive => true;

  String _sigOf(J v) => '${v['key']}|${v['running']}|${jsonEncode(v['def'])}';

  @override
  void initState() {
    super.initState();
    _sig = _sigOf(v);
    _load();
  }

  @override
  void didUpdateWidget(covariant _Network old) {
    super.didUpdateWidget(old);
    final s = _sigOf(v);
    if (s != _sig) {
      _sig = s;
      _load();
    }
  }

  Future<void> _load() async {
    try {
      final r = asMap(await c.api!.get('/api/vms/network', query: c.sel(v)));
      if (mounted) {
        setState(() {
          _r = r;
          _err = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _err = '$e');
    }
  }

  void _undo(String text, VoidCallback undo) {
    final m = ScaffoldMessenger.maybeOf(context);
    m?.hideCurrentSnackBar();
    m?.showSnackBar(
      SnackBar(
        content: Text(text),
        duration: const Duration(seconds: 8),
        action: SnackBarAction(label: 'Undo', onPressed: undo),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final nx = Nx.of(context);
    final r = _r;
    if (r == null) return _err != null ? ErrorView(error: _err!, onRetry: _load) : const LoadingView();
    if (r['libvirt'] == true) return Padding(padding: const EdgeInsets.all(16), child: Note(str(r['mode'])));
    final forwards = asList(r['forwards']);
    final shares = asList(r['shares']);
    final agents = asList(r['agents']);
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(
        padding: const EdgeInsets.only(bottom: 24),
        children: [
          Padding(padding: const EdgeInsets.fromLTRB(16, 10, 16, 0), child: Note(str(r['mode']))),
          Section(
            title: 'Port forwards',
            trailing: Wrap(
              children: [
                IconButton(tooltip: 'Add', icon: const Icon(Icons.add), onPressed: () => _addFwd(context)),
                TextButton(onPressed: r['sshPort'] != null && r['running'] == true ? () => openVmConsole(context, c, v, 'ssh') : null, child: const Text('SSH into the VM')),
              ],
            ),
            children: [
              if (forwards.isEmpty) const Note('No port forward.'),
              for (var n = 0; n < forwards.length; n++)
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  dense: true,
                  title: Text(
                    '${forwards[n]['proto']} ${str(forwards[n]['hostAddr']).isEmpty ? '127.0.0.1' : forwards[n]['hostAddr']}:${forwards[n]['hostPort']} → guest ${forwards[n]['guestPort']}',
                    style: const TextStyle(fontFamily: mono, fontSize: 12.5),
                  ),
                  subtitle: numOf(forwards[n]['guestPort']) == 22 ? const Text('SSH') : null,
                  trailing: IconButton(
                    tooltip: 'Remove',
                    icon: Icon(Icons.delete_outline, color: nx.bad),
                    onPressed: () async {
                      final res = await c.op('fwd-remove', v, {'index': n});
                      if (res?['removed'] != null) _undo('Port forward removed', () => c.op('fwd-restore', v, {'forward': res!['removed']}));
                    },
                  ),
                ),
              Note('The forwards listen on the host of the VM (${c.host['name']}), not on this phone.', color: nx.muted),
            ],
          ),
          Section(
            title: 'Shared folders',
            trailing: IconButton(
              tooltip: 'Share a folder',
              icon: const Icon(Icons.create_new_folder_outlined),
              onPressed: () async {
                final p = await pickHostPath(context, c, title: 'Share a folder with the VM', dirs: true);
                if (p != null) c.op('share-add', v, {'path': p});
              },
            ),
            children: [
              Note(str(r['shareNote'])),
              for (var n = 0; n < shares.length; n++)
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  title: Text(
                    str(shares[n]['short']),
                    style: const TextStyle(fontFamily: mono, fontSize: 12.5),
                    overflow: TextOverflow.ellipsis,
                  ),
                  subtitle: Text('→ ${shares[n]['mount']} (tag ${shares[n]['tag']})${shares[n]['readonly'] == true ? ' · read-only' : ''}'),
                  trailing: PopupMenuButton<String>(
                    onSelected: (a) async {
                      if (a == 'copy') {
                        copyText(context, str(shares[n]['command']));
                      } else if (a == 'ro') {
                        c.op('share-ro', v, {'index': n});
                      } else {
                        final res = await c.op('share-remove', v, {'index': n});
                        if (res?['removed'] != null) _undo('Shared folder removed', () => c.op('share-restore', v, {'share': res!['removed']}));
                      }
                    },
                    itemBuilder: (_) => [
                      const PopupMenuItem(value: 'copy', child: Text('Copy the mount command')),
                      PopupMenuItem(value: 'ro', child: Text(shares[n]['readonly'] == true ? 'Make writable' : 'Make read-only')),
                      const PopupMenuItem(value: 'remove', child: Text('Remove')),
                    ],
                  ),
                ),
            ],
          ),
          Section(
            title: 'Agents in this VM (sandbox)',
            children: [
              const Note(
                "Run an agent's CLI inside the VM instead of on the server: its project folder is shared into the VM and the CLI runs there over SSH, in that folder. The CLI must be installed in the guest.",
              ),
              if (agents.isEmpty) const Note('No agent yet (Workspace › + Add agent).'),
              for (final a in agents)
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  title: Text(str(a['name'])),
                  subtitle: Text('${a['folder']}\n${a['shared'] != null ? 'shared → ${a['shared']}' : 'not shared'}', style: const TextStyle(fontSize: 12)),
                  isThreeLine: true,
                  trailing: a['shared'] != null
                      ? TextButton(onPressed: () => openVmConsole(context, c, v, 'agent', {'agentId': str(a['id'])}), child: const Text('Run in the VM'))
                      : TextButton(onPressed: () => c.op('agent-share', v, {'agentId': str(a['id'])}), child: const Text('Share its folder')),
                ),
            ],
          ),
        ],
      ),
    );
  }

  Future<void> _addFwd(BuildContext context) async {
    final t = (await prompt(context, 'Port forward', hint: 'host:guest, e.g. 8080:80 (tcp), udp 5353:53, or 0.0.0.0:8080:80 to open it to the host\'s network'))?.trim();
    if (t != null && t.isNotEmpty) c.op('fwd-add', v, {'text': t});
  }
}

// ---------------------------------------------------------------- settings

class _Settings extends StatefulWidget {
  const _Settings({required this.c, required this.v});
  final VmController c;
  final J v;
  @override
  State<_Settings> createState() => _SettingsState();
}

class _SettingsState extends State<_Settings> with AutomaticKeepAliveClientMixin {
  late J d;
  late final _name = TextEditingController();
  late final _cpus = TextEditingController();
  late final _memory = TextEditingController();
  late final _bridge = TextEditingController();
  late final _sshUser = TextEditingController();
  late final _extra = TextEditingController();
  late final _notes = TextEditingController();
  String _os = 'linux', _firmware = 'bios', _machine = 'q35', _network = 'nat', _nic = '', _display = 'std';
  bool _secure = false, _tpm = false, _autostart = false, _busy = false;
  String _sig = '';

  @override
  bool get wantKeepAlive => true;

  @override
  void initState() {
    super.initState();
    _fill();
  }

  @override
  void dispose() {
    for (final t in [_name, _cpus, _memory, _bridge, _sshUser, _extra, _notes]) {
      t.dispose();
    }
    super.dispose();
  }

  @override
  void didUpdateWidget(covariant _Settings old) {
    super.didUpdateWidget(old);
    if (jsonEncode(widget.v['def']) != _sig) _fill();
  }

  void _fill() {
    d = asMap(widget.v['def']);
    _sig = jsonEncode(widget.v['def']);
    _name.text = str(d['name']);
    _cpus.text = str(d['cpus']);
    _memory.text = str(d['memory']);
    _bridge.text = str(d['bridge']);
    _sshUser.text = str(d['sshUser']);
    _extra.text = str(d['extraArgs']);
    _notes.text = str(d['notes']);
    _os = str(d['os']);
    _firmware = str(d['firmware']);
    _machine = str(d['machine']);
    _network = str(d['network']);
    _nic = str(d['nic']);
    _display = str(d['display']);
    _secure = d['secureBoot'] == true;
    _tpm = d['tpm'] == true;
    _autostart = d['autostart'] == true;
  }

  Future<void> _save() async {
    setState(() => _busy = true);
    await widget.c.op('settings', widget.v, {
      'settings': {
        'name': _name.text.trim(),
        'cpus': _cpus.text.trim(),
        'memory': _memory.text.trim(),
        'os': _os,
        'firmware': _firmware,
        'machine': _machine,
        'secureBoot': _secure,
        'tpm': _tpm,
        'network': _network,
        'bridge': _bridge.text.trim(),
        'nic': _nic,
        'display': _display,
        'sshUser': _sshUser.text.trim(),
        'autostart': _autostart,
        'extraArgs': _extra.text.trim(),
        'notes': _notes.text.trim(),
      },
    });
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    if (asMap(widget.v['def']).isEmpty) {
      return const Padding(padding: EdgeInsets.all(16), child: Note('A libvirt VM is configured in libvirt: virt-manager, or virsh edit NAME in a terminal.'));
    }
    Widget chip(String label, bool v, ValueChanged<bool> on) => FilterChip(label: Text(label), selected: v, onSelected: on, visualDensity: VisualDensity.compact);
    return ListView(
      padding: EdgeInsets.all(pagePadding(context)),
      children: [
        MaxWidth(
          max: 760,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Note(widget.v['running'] == true ? 'The VM is running: these settings apply at its next start.' : 'These settings apply at the next start.'),
              const Gap(6),
              Field('Name', _name),
              FieldRow([
                Field('vCPUs', _cpus, number: true),
                Field('Memory (MiB)', _memory, number: true),
                Pick<String>('OS', _os, const [('linux', 'Linux'), ('windows', 'Windows'), ('other', 'Other')], (x) => setState(() => _os = x)),
              ]),
              FieldRow([
                Pick<String>('Firmware', _firmware, const [('bios', 'BIOS'), ('uefi', 'UEFI')], (x) => setState(() => _firmware = x)),
                Pick<String>('Machine', _machine, const [('q35', 'q35 (modern)'), ('pc', 'pc (i440fx, old guests)')], (x) => setState(() => _machine = x)),
              ]),
              Wrap(
                spacing: 6,
                runSpacing: 6,
                children: [
                  chip('Secure Boot', _secure, (x) => setState(() => _secure = x)),
                  chip('TPM 2.0', _tpm, (x) => setState(() => _tpm = x)),
                  chip('Start with Neximus', _autostart, (x) => setState(() => _autostart = x)),
                ],
              ),
              const Gap(10),
              FieldRow([
                Pick<String>('Network', _network, const [('nat', 'NAT'), ('bridge', 'Bridge'), ('none', 'None')], (x) => setState(() => _network = x)),
                Field('Bridge', _bridge, enabled: _network == 'bridge'),
                Pick<String>('Network card', _nic, const [('', 'Auto'), ('virtio', 'virtio'), ('e1000e', 'e1000e')], (x) => setState(() => _nic = x)),
              ]),
              FieldRow([
                Pick<String>('Display', _display, const [('std', 'Standard VGA'), ('virtio', 'virtio-gpu'), ('qxl', 'QXL'), ('none', 'None')], (x) => setState(() => _display = x)),
                Field('SSH user in the guest', _sshUser),
              ]),
              Field('More QEMU arguments', _extra, hint: 'e.g. -device intel-hda -device hda-duplex', mono: true),
              Field('Notes', _notes, lines: 3),
              Align(
                alignment: Alignment.centerRight,
                child: FilledButton(onPressed: _busy ? null : _save, child: const Text('Save')),
              ),
            ],
          ),
        ),
      ],
    );
  }
}
