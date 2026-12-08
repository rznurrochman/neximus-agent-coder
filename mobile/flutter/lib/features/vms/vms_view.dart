// The Virtual machines view (web/js/vms.js): where the VMs run (the Neximus server or a saved SSH server, with
// Connect), what the host lacks, the list (search, template jobs, bulk Start / Shut down / Delete) and the VM beside
// it on a tablet, pushed on a phone. New VM, Templates, Add existing disk.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../docker/engine/bulk.dart';
import '../docker/engine/net.dart';
import 'vm_controller.dart';
import 'vm_detail.dart';
import 'vm_forms.dart';

class VmsView extends StatefulWidget {
  const VmsView({super.key, required this.modeSwitch});
  final PreferredSizeWidget modeSwitch;
  @override
  State<VmsView> createState() => _VmsViewState();
}

class _VmsViewState extends State<VmsView> {
  final c = VmController();

  @override
  void initState() {
    super.initState();
    c.onMessage = (t, e) {
      if (mounted) toast(context, t, error: e);
    };
    c.askHostKey = (hk, name) => mounted ? confirmHostKey(context, hk, name: name) : Future.value(false);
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
          final h = c.host;
          final remote = c.hostId.isNotEmpty;
          final status = c.connecting ? 'connecting…' : str(h['status']).isNotEmpty ? str(h['status']) : (c.connected ? 'loading…' : 'not connected');
          return NxPage(
            title: 'Virtual machines',
            subtitle: '${h['name'] ?? ''} · $status',
            bottom: widget.modeSwitch,
            actions: [
              PageAction(Icons.add, 'New VM', c.connected ? () => openWizard(context, c) : null, primary: true),
              PageAction(Icons.cloud_download_outlined, 'Templates', c.connected ? () => openTemplates(context, c) : null),
              PageAction(Icons.add_to_drive_outlined, 'Add existing disk', c.connected ? () => openWizard(context, c, existing: true) : null),
              if (remote) PageAction(c.connected ? Icons.link_off : Icons.link, c.connected ? 'Disconnect' : 'Connect', c.connecting ? null : (c.connected ? c.disconnect : c.connect)),
              PageAction(Icons.refresh, 'Refresh (and look again for QEMU, libvirt and the tools)', () async {
                await c.loadHosts();
                await c.poll();
              }),
            ],
            body: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              ConstrainedBox(
                constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * 0.35),
                child: SingleChildScrollView(child: _HostBar(c: c)),
              ),
              Expanded(
                child: ListDetail<String>(
                  selected: c.selected,
                  listWidth: 380,
                  detailTitle: (k) => str(c.vm(k)?['name'] ?? 'VM'),
                  empty: const EmptyState(icon: Icons.computer_outlined, title: 'Choose a VM', message: 'Or make one: + New VM, or a template.'),
                  list: (context, open) {
                    c.openVm = (k) {
                      c.select(k);
                      open(k);
                    };
                    return _VmList(c: c);
                  },
                  detail: (context, k) => VmDetail(c: c, vmKey: k),
                ),
              ),
            ]),
          );
        },
      ),
    );
  }
}

class _HostBar extends StatelessWidget {
  const _HostBar({required this.c});
  final VmController c;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final h = c.host;
    final missing = strList(h['missing']);
    final status = str(h['status']);
    final color = c.connecting ? nx.warn : status == 'ready' ? nx.good : status.contains('error') ? nx.bad : nx.muted;
    final ids = [for (final x in c.hosts) str(x['id'])];
    return Material(
      color: nx.surface,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 4, 8, 4),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            Icon(Icons.circle, size: 10, color: color),
            const Gap.h(8),
            Expanded(
              child: DropdownButtonHideUnderline(
                child: DropdownButton<String>(
                  isExpanded: true,
                  value: ids.contains(c.hostId) ? c.hostId : (ids.isEmpty ? null : ids.first),
                  hint: const Text('This machine'),
                  items: [
                    for (final x in c.hosts)
                      DropdownMenuItem(
                        value: str(x['id']),
                        child: Text(x['local'] == true ? 'This machine (the Neximus server)' : '${x['name']}  (${x['target']})${x['connected'] == true ? '  ●' : ''}', overflow: TextOverflow.ellipsis),
                      ),
                  ],
                  onChanged: (id) {
                    if (id != null) c.selectHost(id);
                  },
                ),
              ),
            ),
            if (c.connecting)
              const Padding(padding: EdgeInsets.all(8), child: SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)))
            else if (c.hostId.isNotEmpty && !c.connected)
              TextButton(onPressed: c.connect, child: const Text('Connect'))
            else
              StatusChip(status.isEmpty ? 'loading…' : status, color: color),
          ]),
          if (str(h['info']).isNotEmpty) Text(str(h['info']), style: TextStyle(fontSize: 12, color: nx.muted, fontFamily: mono), overflow: TextOverflow.ellipsis, maxLines: 2),
          if (missing.isNotEmpty)
            Theme(
              data: Theme.of(context).copyWith(dividerColor: Colors.transparent),
              child: ExpansionTile(
                key: ValueKey('${c.hostId}|${h['qemu']}'),
                initiallyExpanded: h['connected'] == true && h['qemu'] != true,
                tilePadding: EdgeInsets.zero,
                dense: true,
                title: Text(
                  h['qemu'] != true && h['connected'] == true ? missing.first : '${missing.length} note${missing.length == 1 ? '' : 's'} about this host: tools that are missing',
                  style: TextStyle(fontSize: 13, color: h['qemu'] != true ? nx.bad : nx.warn),
                ),
                children: [for (final m in missing) Align(alignment: Alignment.centerLeft, child: Padding(padding: const EdgeInsets.only(bottom: 4), child: Text('• $m', style: TextStyle(fontSize: 12.5, color: nx.text2))))],
              ),
            ),
        ]),
      ),
    );
  }
}

class _VmList extends StatefulWidget {
  const _VmList({required this.c});
  final VmController c;
  @override
  State<_VmList> createState() => _VmListState();
}

class _VmListState extends State<_VmList> {
  final _search = TextEditingController();
  final _sel = Selection();

  VmController get c => widget.c;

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
    final h = c.host;
    final vms = c.vms;
    _sel.ids.retainWhere((k) => vms.any((v) => v['key'] == k));
    final terms = _search.text.toLowerCase().split(RegExp(r'\s+')).where((t) => t.isNotEmpty);
    final shown = vms.where((v) => terms.every('${v['name']} ${v['detail']} ${v['state']} ${v['backend']}'.toLowerCase().contains)).toList();
    final shownKeys = [for (final v in shown) str(v['key'])];
    final jobs = c.jobs;
    Widget body;
    if (c.data == null) {
      body = c.pollError != null ? ErrorView(error: c.pollError!, onRetry: c.poll) : const LoadingView();
    } else if (h['connected'] != true) {
      body = EmptyState(
        icon: Icons.link_off,
        title: 'Not connected to ${h['name']}',
        message: 'Connect to see its VMs.',
        action: FilledButton(onPressed: c.connecting ? null : c.connect, child: const Text('Connect')),
      );
    } else if (shown.isEmpty) {
      body = ListView(children: [
        const Gap(30),
        EmptyState(
          icon: Icons.computer_outlined,
          title: vms.isEmpty ? 'No VM yet' : 'No VM matches',
          message: vms.isEmpty ? 'Make one: + New VM, or a template.' : null,
          action: vms.isEmpty ? FilledButton.icon(onPressed: () => openWizard(context, c), icon: const Icon(Icons.add), label: const Text('New VM')) : null,
        ),
      ]);
    } else {
      body = ListenableBuilder(
        listenable: _sel,
        builder: (context, _) => ListView.builder(
          padding: const EdgeInsets.only(bottom: 24),
          itemCount: shown.length,
          itemBuilder: (context, i) => _VmCard(c: c, v: shown[i], sel: _sel),
        ),
      );
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 4, 4),
        child: Row(children: [
          Expanded(child: SearchField(controller: _search, onChanged: (_) {}, hint: 'Search name, OS, state…')),
          PopupMenuButton<int>(
            tooltip: 'More',
            onSelected: (i) => i == 0 ? _sel.setAll(shownKeys, true) : null,
            itemBuilder: (_) => [PopupMenuItem(value: 0, enabled: shownKeys.isNotEmpty, child: const Text('Select all shown'))],
          ),
        ]),
      ),
      for (final j in jobs) _Job(c: c, j: j),
      BulkBar(selection: _sel, shown: h['connected'] == true ? shownKeys : const [], actions: [
        ('Start', Icons.play_arrow, false, (ids) => _bulk(context, 'start', ids)),
        ('Shut down', Icons.power_settings_new, false, (ids) => _bulk(context, 'stop', ids)),
        ('Delete', Icons.delete_outline, true, (ids) => _bulk(context, 'delete', ids)),
      ]),
      if (c.vms.isNotEmpty) Padding(padding: const EdgeInsets.fromLTRB(16, 2, 16, 2), child: Text('${c.vms.length} VM${c.vms.length == 1 ? '' : 's'}', style: TextStyle(color: nx.muted, fontSize: 12))),
      Expanded(child: RefreshIndicator(onRefresh: c.poll, child: body)),
    ]);
  }

  Future<void> _bulk(BuildContext context, String name, List<String> ids) {
    J? vm(String k) => c.vm(k);
    final BulkAction action;
    switch (name) {
      case 'start':
        action = BulkAction(
          name: 'start',
          label: 'Start',
          verb: 'Starting',
          applies: (k, o) {
            final v = vm(k);
            if (v == null) return 'gone';
            if (v['paused'] == true) return 'paused: use Resume';
            return v['running'] == true ? 'already running' : true;
          },
          detail: (k, o) => vm(k)?['backend']?.toString(),
          run: (k, o) => c.opAndWait(vm(k)!, 'start'),
        );
      case 'stop':
        action = BulkAction(
          name: 'stop',
          label: 'Shut down',
          verb: 'Shutting down',
          options: const [BulkOption('force', 'Force stop: pull the plug (what the guests did not save is lost)', tip: 'Without it, the guests are asked to shut down (ACPI)')],
          applies: (k, o) {
            final v = vm(k);
            if (v == null) return 'gone';
            if (v['running'] != true && v['paused'] != true) return 'not running';
            return v['paused'] == true && o['force'] != true ? 'paused: it cannot shut down (tick Force stop)' : true;
          },
          warn: (k, o) => o['force'] == true ? 'pulled: unsaved work in the guest is lost' : null,
          run: (k, o) => c.opAndWait(vm(k)!, o['force'] == true ? 'force' : 'shutdown'),
        );
      default:
        action = BulkAction(
          name: 'delete',
          label: 'Delete',
          verb: 'Deleting',
          danger: true,
          subtitle: 'The VMs, their UEFI variables, TPM state and logs are removed; libvirt domains are undefined.',
          options: const [BulkOption('keep', 'Keep the disk images (libvirt: its storage volumes)', initial: true, tip: 'Untick to delete the disks too')],
          applies: (k, o) {
            final v = vm(k);
            if (v == null) return 'gone';
            return v['running'] == true || v['paused'] == true ? 'running: shut it down first' : true;
          },
          warn: (k, o) {
            final v = vm(k);
            if (v == null || o['keep'] == true) return null;
            if (v['kind'] != 'nx') return 'its storage volumes are removed too (virsh undefine --remove-all-storage)';
            final d = asList(asMap(v['def'])['disks']);
            return d.isEmpty ? null : 'its disk image${d.length > 1 ? 's go' : ' goes'} too: ${d.map((x) => shortPath(x['path'])).join(', ')}';
          },
          detail: (k, o) => vm(k)?['kind'] == 'nx' ? '${asList(asMap(vm(k)?['def'])['disks']).length} disk(s)' : 'libvirt',
          run: (k, o) => c.opAndWait(vm(k)!, 'delete', {'keep': o['keep'] == true}),
        );
    }
    return openBulk(context, action: action, ids: ids, label: (k) => str(vm(k)?['name'] ?? k), one: 'VM', many: 'VMs', done: () {
      _sel.clear();
      if (c.selected != null && c.vm(c.selected) == null) c.select(null);
      c.poll();
    });
  }
}

class _Job extends StatelessWidget {
  const _Job({required this.c, required this.j});
  final VmController c;
  final J j;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final over = j['done'] == true || j['error'] != null;
    final frac = numOf(j['frac']);
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 4, 8),
        child: Row(children: [
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Text(str(j['title']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
              if (!over) Padding(padding: const EdgeInsets.symmetric(vertical: 4), child: LinearProgressIndicator(value: frac < 0 ? null : frac.toDouble(), minHeight: 3)),
              Text(str(j['error'] ?? j['text']), style: TextStyle(fontSize: 12, color: j['error'] != null ? nx.bad : (j['done'] == true ? nx.good : nx.muted)), maxLines: 3, overflow: TextOverflow.ellipsis),
            ]),
          ),
          TextButton(
            style: over ? null : TextButton.styleFrom(foregroundColor: nx.bad),
            onPressed: () async {
              final id = Uri.encodeComponent(str(j['id']));
              await run(context, () => over ? c.api!.delete('/api/vms/jobs/$id') : c.api!.post('/api/vms/jobs/$id/cancel'));
              c.poll();
            },
            child: Text(over ? 'Close' : 'Cancel'),
          ),
        ]),
      ),
    );
  }
}

class _VmCard extends StatelessWidget {
  const _VmCard({required this.c, required this.v, required this.sel});
  final VmController c;
  final J v;
  final Selection sel;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final key = str(v['key']);
    final busy = c.busyOf(v);
    final selected = sel.has(key);
    final current = key == c.selected && Breakpoint.of(context).isWide;
    final rates = asMap(v['rates']);
    final running = v['running'] == true, paused = v['paused'] == true;
    final (op, icon, tip) = running ? (paused ? ('resume', Icons.play_arrow, 'Resume') : ('shutdown', Icons.power_settings_new, 'Shut down (ACPI)')) : ('start', Icons.play_arrow, 'Start');
    void open() => sel.active ? sel.toggle(key) : c.openVm?.call(key);
    return Card(
      color: selected || current ? nx.accentSoft : null,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: open,
        onLongPress: () => sel.toggle(key),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(4, 6, 4, 2),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              SizedBox(width: 40, child: sel.active ? Checkbox(value: selected, onChanged: (_) => sel.toggle(key)) : Icon(Icons.circle, size: 10, color: vmColor(context, c, v))),
              Expanded(child: Text(str(v['name']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
              const Gap.h(6),
              Flexible(child: StatusChip(busy ?? str(v['state']), color: vmColor(context, c, v))),
              const Gap.h(8),
            ]),
            Padding(
              padding: const EdgeInsets.only(left: 40, right: 8, top: 2),
              child: Row(children: [
                Tag(str(v['backend'])),
                const Gap.h(6),
                Expanded(child: Text(str(v['detail']), style: TextStyle(fontSize: 12, color: nx.muted), overflow: TextOverflow.ellipsis)),
                if (rates.isNotEmpty) Text('${numOf(rates['cpuVm']).round()}%', style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text2)),
              ]),
            ),
            Row(mainAxisAlignment: MainAxisAlignment.end, children: [
              IconButton(tooltip: tip, icon: Icon(icon), onPressed: busy != null ? null : () => vmOp(context, c, v, op)),
              IconButton(tooltip: 'Delete', icon: Icon(Icons.delete_outline, color: running || busy != null ? null : nx.bad), onPressed: running || busy != null ? null : () => deleteVm(context, c, v)),
              IconButton(
                tooltip: 'Screen',
                icon: const Icon(Icons.desktop_windows_outlined),
                onPressed: () {
                  vmTab.value = 1;
                  c.openVm?.call(key);
                },
              ),
              IconButton(
                tooltip: 'Console',
                icon: const Icon(Icons.terminal),
                onPressed: () {
                  vmTab.value = 2;
                  c.openVm?.call(key);
                  if (asMap(v['console']).isEmpty && running && v['kind'] == 'nx') openVmConsole(context, c, v, 'serial');
                },
              ),
            ]),
          ]),
        ),
      ),
    );
  }
}
