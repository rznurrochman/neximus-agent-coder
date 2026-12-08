// Files (web/js/files.js): the server machine and a saved server (SFTP / FTP / FTPS) side by side on a wide screen,
// one at a time (tabs) on a phone; transfers between them, from/to this phone, and the transfer queue.
import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/widgets.dart';
import 'files_controller.dart';
import 'files_model.dart';
import 'files_net.dart';
import 'files_pane.dart';
import 'files_transfers.dart';

class FilesPage extends StatefulWidget {
  const FilesPage({super.key});

  @override
  State<FilesPage> createState() => _FilesPageState();
}

class _FilesPageState extends State<FilesPage> with SingleTickerProviderStateMixin {
  final ctrl = FilesController();
  /// the side shown on a phone: remembered (Prefs 'files.side')
  late final TabController _tabs = TabController(length: 2, vsync: this, initialIndex: (Prefs.number('files.side') ?? 0).clamp(0, 1));

  @override
  void initState() {
    super.initState();
    ctrl.context = context;
    ctrl.showRemote.addListener(_toRemote);
    ctrl.showLocal.addListener(_toLocal);
    _tabs.addListener(() {
      if (_tabs.indexIsChanging) return;
      setState(() {});
      if (Prefs.number('files.side') != _tabs.index) Prefs.setNumber('files.side', _tabs.index);
    });
  }

  void _toRemote() {
    if (_tabs.index != 1) _tabs.animateTo(1);
  }

  void _toLocal() {
    if (_tabs.index != 0) _tabs.animateTo(0);
  }

  @override
  void dispose() {
    ctrl.showRemote.removeListener(_toRemote);
    ctrl.showLocal.removeListener(_toLocal);
    ctrl.context = null;
    ctrl.dispose();
    _tabs.dispose();
    super.dispose();
  }

  PaneState get _active => _tabs.index == 1 ? ctrl.remote : ctrl.local;

  Future<void> _upload(bool wide) async {
    if (!wide) return ctrl.uploadFromPhone(context, _active);
    await showActions(context, title: 'Upload from this phone to…', actions: [
      PageAction(Icons.dns_outlined, '${ctrl.machine}  ${ctrl.local.cwd ?? ''}', ctrl.local.cwd == null ? null : () => ctrl.uploadFromPhone(context, ctrl.local)),
      PageAction(Icons.cloud_outlined, '${ctrl.current?['name'] ?? 'Server'}  ${ctrl.remote.cwd ?? ''}',
          ctrl.connected && ctrl.remote.cwd != null ? () => ctrl.uploadFromPhone(context, ctrl.remote) : null),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    ctrl.context = context;
    final wide = MediaQuery.sizeOf(context).width >= 720;
    return ListenableBuilder(
      listenable: Listenable.merge([ctrl, ctrl.local, ctrl.remote, DeviceJobs.instance]),
      builder: (context, _) {
        final active = ctrl.activeTransfers;
        final serverName = '${ctrl.current?['name'] ?? 'Server'}';
        return NxPage(
          title: 'Files',
          subtitle: ctrl.connected ? '${ctrl.machine} ⇄ $serverName' : ctrl.machine,
          actions: [
            PageAction(Icons.swap_vert, active > 0 ? 'Transfers ($active)' : 'Transfers', () => showTransfers(context, ctrl), primary: true),
            PageAction(Icons.upload_file, 'Upload from this phone', () => _upload(wide)),
            PageAction(Icons.refresh, 'Refresh', () {
              if (ctrl.local.cwd != null) ctrl.load(ctrl.local, ctrl.local.cwd, keepSelection: true);
              if (ctrl.connected && ctrl.remote.cwd != null) ctrl.load(ctrl.remote, ctrl.remote.cwd, keepSelection: true);
            }),
            if (ctrl.connected) PageAction(Icons.link_off, 'Disconnect $serverName', () => ctrl.disconnect(context)),
          ],
          bottom: wide
              ? null
              : TabBar(
                  controller: _tabs,
                  tabs: [
                    Tab(child: Row(mainAxisSize: MainAxisSize.min, children: [const Icon(Icons.dns_outlined, size: 18), const SizedBox(width: 6), Flexible(child: Text(ctrl.machine, overflow: TextOverflow.ellipsis))])),
                    Tab(
                      child: Row(mainAxisSize: MainAxisSize.min, children: [
                        Icon(ctrl.connected ? Icons.cloud_done_outlined : Icons.cloud_outlined, size: 18),
                        const SizedBox(width: 6),
                        Flexible(child: Text(serverName, overflow: TextOverflow.ellipsis)),
                      ]),
                    ),
                  ],
                ),
          fab: wide || _active.selecting || (_active.remote && !ctrl.connected) || _active.cwd == null
              ? null
              : FloatingActionButton(tooltip: 'Upload from this phone', onPressed: () => _upload(false), child: const Icon(Icons.upload)),
          body: Column(children: [
            Expanded(
              child: wide
                  ? Row(children: [
                      Expanded(child: FilePane(ctrl: ctrl, pane: ctrl.local)),
                      const VerticalDivider(width: 1),
                      Expanded(child: FilePane(ctrl: ctrl, pane: ctrl.remote)),
                    ])
                  : TabBarView(controller: _tabs, children: [
                      FilePane(ctrl: ctrl, pane: ctrl.local, showTitle: false),
                      FilePane(ctrl: ctrl, pane: ctrl.remote, showTitle: false),
                    ]),
            ),
            TransferDock(ctrl: ctrl, onOpen: () => showTransfers(context, ctrl)),
          ]),
        );
      },
    );
  }
}
