// The transfers of the Files menu: the server's queue (live from /ws/events "transfers": cancel, retry, clear) and
// this phone's own uploads/downloads.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'files_controller.dart';
import 'files_net.dart';

const _order = {'running': 0, 'placing': 0, 'queued': 1, 'error': 2, 'cancelled': 3, 'done': 3};

String _eta(Map j) {
  final speed = (j['speed'] as num?) ?? 0;
  final total = j['total'] as num?;
  if (speed <= 0 || total == null) return '';
  final s = ((total - ((j['bytes'] as num?) ?? 0)) / speed).round().clamp(0, 1 << 31);
  return s >= 3600 ? '${s ~/ 3600}h ${(s % 3600 ~/ 60).toString().padLeft(2, '0')}m' : '${s ~/ 60}:${(s % 60).toString().padLeft(2, '0')}';
}

/// One line about the transfers in flight (rates up/down); tap opens the list.
class TransferDock extends StatelessWidget {
  const TransferDock({super.key, required this.ctrl, required this.onOpen});
  final FilesController ctrl;
  final VoidCallback onOpen;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Listenable.merge([ctrl, DeviceJobs.instance]),
      builder: (context, _) {
        final nx = Nx.of(context);
        num up = 0, down = 0;
        var running = 0, waiting = 0;
        for (final j in ctrl.transfers) {
          if (j['state'] == 'running') {
            running++;
            if (j['direction'] == 'upload') {
              up += (j['speed'] as num?) ?? 0;
            } else {
              down += (j['speed'] as num?) ?? 0;
            }
          } else if (j['state'] == 'queued') {
            waiting++;
          }
        }
        final phone = DeviceJobs.instance.active;
        if (running + waiting + phone == 0) return const SizedBox.shrink();
        final parts = [if (running > 0) '$running running', if (waiting > 0) '$waiting waiting', if (phone > 0) '$phone on this phone'];
        return Material(
          color: nx.panel2,
          child: InkWell(
            onTap: onOpen,
            child: SafeArea(
              top: false,
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
                child: Row(children: [
                  Icon(Icons.swap_vert, size: 18, color: nx.accent2),
                  const Gap.h(8),
                  Expanded(child: Text(parts.join(' · '), overflow: TextOverflow.ellipsis)),
                  Icon(Icons.north, size: 14, color: up > 0 ? nx.good : nx.muted),
                  Text(' ${humanRate(up)}  ', style: TextStyle(fontSize: 12, color: nx.text2)),
                  Icon(Icons.south, size: 14, color: down > 0 ? nx.good : nx.muted),
                  Text(' ${humanRate(down)}', style: TextStyle(fontSize: 12, color: nx.text2)),
                ]),
              ),
            ),
          ),
        );
      },
    );
  }
}

/// The list of transfers (a sheet on phones, a panel on wide screens).
class TransfersView extends StatelessWidget {
  const TransfersView({super.key, required this.ctrl, this.scroll});
  final FilesController ctrl;
  final ScrollController? scroll;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Listenable.merge([ctrl, DeviceJobs.instance]),
      builder: (context, _) {
        final nx = Nx.of(context);
        final device = DeviceJobs.instance.list.take(20).toList();
        final list = [...ctrl.transfers]
          ..sort((a, b) {
            final o = (_order['${a['state']}'] ?? 3) - (_order['${b['state']}'] ?? 3);
            if (o != 0) return o;
            final ta = (b['endedAt'] ?? b['createdAt'] ?? 0) as num;
            final tb = (a['endedAt'] ?? a['createdAt'] ?? 0) as num;
            return ta.compareTo(tb);
          });
        final shown = list.take(60).toList();
        final canClear = ctrl.transfers.any((j) => j['state'] != 'running' && j['state'] != 'queued') || device.any((j) => j.state != 'running' && j.state != 'placing');
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 4, 8, 4),
            child: Row(children: [
              const Expanded(child: Text('Transfers', style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600))),
              TextButton.icon(onPressed: canClear ? ctrl.clearTransfers : null, icon: const Icon(Icons.clear_all), label: const Text('Clear finished')),
            ]),
          ),
          const Divider(),
          Expanded(
            child: shown.isEmpty && device.isEmpty
                ? ListView(controller: scroll, children: const [
                    Gap(40),
                    EmptyState(
                      icon: Icons.swap_vert,
                      title: 'No transfers yet',
                      message: 'Select files and send them to the other side, or upload from / download to this phone.',
                    ),
                  ])
                : ListView.builder(
                    controller: scroll,
                    itemCount: device.length + shown.length,
                    itemBuilder: (context, i) => i < device.length ? _deviceRow(context, nx, device[i]) : _jobRow(context, nx, shown[i - device.length]),
                  ),
          ),
        ]);
      },
    );
  }

  Widget _row(Nx nx, {required bool up, required String title, required String sub, required double? pct, required Widget stats, required String state, List<Widget> trailing = const []}) {
    final c = state == 'error' ? nx.bad : (state == 'done' ? nx.good : (state == 'cancelled' ? nx.muted : nx.accent));
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 8, 6, 8),
      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Padding(padding: const EdgeInsets.only(top: 2), child: Icon(up ? Icons.north_east : Icons.south_west, size: 20, color: c)),
        const Gap.h(10),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text(title, maxLines: 1, overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600)),
            Text(sub, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 12, color: nx.muted)),
            const Gap(6),
            ClipRRect(
              borderRadius: BorderRadius.circular(3),
              child: LinearProgressIndicator(value: pct, minHeight: 5, color: c, backgroundColor: nx.line),
            ),
            const Gap(4),
            DefaultTextStyle.merge(style: TextStyle(fontSize: 12, color: state == 'error' ? nx.bad : nx.text2), child: stats),
          ]),
        ),
        ...trailing,
      ]),
    );
  }

  Widget _jobRow(BuildContext context, Nx nx, Map<String, dynamic> j) {
    final up = j['direction'] == 'upload';
    final state = '${j['state']}';
    final total = j['total'] as num?;
    final bytes = (j['bytes'] as num?) ?? 0;
    final pct = state == 'done' ? 1.0 : (total != null && total > 0 ? (bytes / total).clamp(0.0, 1.0).toDouble() : (state == 'running' ? null : 0.0));
    final files = (j['files'] as num? ?? 0) > 1 ? ' · ${j['filesDone']}/${j['files']} files' : '';
    final how = [if ('${j['method'] ?? ''}'.isNotEmpty) '${j['method']}', if (j['fromBrowser'] == true) 'from a device'].join(' · ');
    final where = up ? '${j['remote'] ?? ''}' : '${j['local'] ?? ''}';
    String stats;
    switch (state) {
      case 'running':
        final eta = _eta(j);
        stats = '${humanBytes(bytes)} / ${total == null ? '…' : humanBytes(total)} · ${humanRate(j['speed'] as num?)}${eta.isNotEmpty ? ' · $eta left' : ''}';
      case 'queued':
        stats = 'waiting…';
      case 'done':
        stats = '${humanBytes(total)} · avg ${humanRate(j['speed'] as num?)}';
      case 'cancelled':
        stats = 'cancelled';
      default:
        stats = '${j['error'] ?? 'failed'}';
    }
    final id = '${j['id']}';
    return _row(
      nx,
      up: up,
      title: '${j['name'] ?? ''}${j['dir'] == true ? '/' : ''}',
      sub: '${up ? 'to' : 'from'} ${j['serverName'] ?? ''}$files${j['root'] == true ? ' · as root' : ''}${how.isNotEmpty ? ' · $how' : ''}\n$where',
      pct: pct,
      stats: Text(stats, maxLines: 3, overflow: TextOverflow.ellipsis),
      state: state,
      trailing: [
        if (state == 'error' || state == 'cancelled')
          IconButton(icon: const Icon(Icons.replay), tooltip: 'Try again (an interrupted file goes on from where it stopped)', onPressed: () => ctrl.retryTransfer(id)),
        if (state == 'running' || state == 'queued') IconButton(icon: const Icon(Icons.close), tooltip: 'Cancel', onPressed: () => ctrl.cancelTransfer(id)),
        if (state == 'done') Padding(padding: const EdgeInsets.all(12), child: Icon(Icons.check, color: nx.good, size: 20)),
      ],
    );
  }

  Widget _deviceRow(BuildContext context, Nx nx, DeviceJob u) {
    final pct = u.total > 0 ? (u.bytes / u.total).clamp(0.0, 1.0).toDouble() : (u.state == 'done' ? 1.0 : null);
    final stats = switch (u.state) {
      'running' => '${humanBytes(u.bytes)} / ${u.total > 0 ? humanBytes(u.total) : '…'} · ${humanRate(u.rate)}',
      'placing' => 'putting it in place…',
      'done' => '${humanBytes(u.total)} · ${u.upload ? 'uploaded' : 'downloaded'}',
      'cancelled' => 'cancelled',
      _ => u.error ?? 'failed',
    };
    return _row(
      nx,
      up: u.upload,
      title: '${u.name}${u.dir ? '/' : ''}',
      sub: u.upload ? 'from this phone to ${u.where}' : 'from ${u.where} to this phone',
      pct: u.state == 'placing' ? null : pct,
      stats: Text(stats, maxLines: 3, overflow: TextOverflow.ellipsis),
      state: u.state == 'placing' ? 'running' : u.state,
      trailing: [
        if (u.state == 'running')
          IconButton(
            icon: const Icon(Icons.close),
            tooltip: 'Cancel',
            onPressed: () {
              u.cancel();
              DeviceJobs.instance.changed();
            },
          )
        else if (u.state == 'done')
          Padding(padding: const EdgeInsets.all(12), child: Icon(Icons.check, color: nx.good, size: 20)),
      ],
    );
  }
}

/// The transfers in a bottom sheet (phones) or a dialog (wide).
Future<void> showTransfers(BuildContext context, FilesController ctrl) {
  if (Breakpoint.of(context).isWide) {
    return showDialog(
      context: context,
      builder: (ctx) => Dialog(
        child: ConstrainedBox(constraints: const BoxConstraints(maxWidth: 640, maxHeight: 640), child: TransfersView(ctrl: ctrl)),
      ),
    );
  }
  return showModalBottomSheet(
    context: context,
    isScrollControlled: true,
    useSafeArea: true,
    showDragHandle: true,
    builder: (ctx) => DraggableScrollableSheet(
      expand: false,
      initialChildSize: 0.6,
      minChildSize: 0.3,
      maxChildSize: 0.95,
      builder: (ctx, scroll) => TransfersView(ctrl: ctrl, scroll: scroll),
    ),
  );
}
