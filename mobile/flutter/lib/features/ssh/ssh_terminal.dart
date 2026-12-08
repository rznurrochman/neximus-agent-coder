// The SSH terminal sessions: tabs of the open servers, the header of the shown one (state, command, Connect /
// Disconnect / Reconnect) and its terminal (/ws/ssh?id=SERVER). On a wide screen it sits next to the list
// (SshTerminalPane); on a phone it is its own page (SshTerminalScreen).
import 'package:flutter/material.dart';

import '../../core/terminal.dart';
import '../../core/theme.dart';
import 'ssh_common.dart';

/// What the terminal views ask of the SSH page.
class SshActions {
  const SshActions({required this.connect, required this.disconnect});
  final Future<void> Function(String id) connect;
  final Future<void> Function(String id) disconnect;
}

/// The terminal of one server, attached again when its generation changes (a new connection).
Widget sshTerminalView(String id) {
  final gen = SshTabs.instance.generation[id] ?? 0;
  return ServerTerminal(
    key: ValueKey('ssh:$id:$gen'),
    path: '/ws/ssh',
    query: {'id': id},
    protocol: const SshTermProtocol(),
  );
}

J? _find(List<J> servers, String? id) => id == null ? null : servers.where((s) => s['id'] == id).firstOrNull;

/// The tab strip of the open sessions.
class SshTabStrip extends StatelessWidget {
  const SshTabStrip({super.key, required this.servers, this.onTap});
  final List<J> servers;
  final void Function(String id)? onTap;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final tabs = SshTabs.instance;
    return SizedBox(
      height: 44,
      child: ListView(
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 4),
        children: [
          for (final id in tabs.tabs)
            if (_find(servers, id) case final s?)
              Padding(
                padding: const EdgeInsets.only(right: 6),
                child: Material(
                  color: id == tabs.active ? nx.accentSoft : nx.panel2,
                  shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8), side: BorderSide(color: id == tabs.active ? nx.accent : nx.line)),
                  child: InkWell(
                    borderRadius: BorderRadius.circular(8),
                    onTap: () {
                      tabs.open(id);
                      onTap?.call(id);
                    },
                    child: Padding(
                      padding: const EdgeInsets.only(left: 10),
                      child: Row(mainAxisSize: MainAxisSize.min, children: [
                        Dot(parseHex(str(s['color']), nx.accent), size: 8),
                        const SizedBox(width: 6),
                        ConstrainedBox(
                          constraints: const BoxConstraints(maxWidth: 140),
                          child: Text(str(s['name']), overflow: TextOverflow.ellipsis, style: TextStyle(color: isLive(s) ? nx.text : nx.muted)),
                        ),
                        IconButton(
                          visualDensity: VisualDensity.compact,
                          iconSize: 16,
                          tooltip: isLive(s) ? 'Close tab (stays connected)' : 'Close tab',
                          icon: const Icon(Icons.close),
                          onPressed: () => tabs.close(id),
                        ),
                      ]),
                    ),
                  ),
                ),
              ),
        ],
      ),
    );
  }
}

/// The header of the shown session: dot, name, state, the command, and the Connect / Disconnect toggle.
class SshTermHead extends StatelessWidget {
  const SshTermHead({super.key, required this.server, required this.busy, required this.actions, this.trailing = const []});
  final J server;
  final bool busy;
  final SshActions actions;
  final List<Widget> trailing;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final info = statusInfo(context, server);
    final live = isLive(server);
    final st = statusOf(server);
    final cmd = live ? str(st['command']) : str(server['resolvedCommand']);
    final toggle = live ? 'Disconnect' : (st['state'] == 'stopped' || st['state'] == null ? 'Connect' : 'Reconnect');
    final id = str(server['id']);
    return Material(
      color: nx.surface,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 6, 6, 6),
        child: Row(children: [
          Dot(parseHex(str(server['color']), nx.accent)),
          const SizedBox(width: 8),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Row(children: [
                Flexible(child: Text(str(server['name']), overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600))),
                const SizedBox(width: 8),
                Text(info.label, style: TextStyle(color: info.color, fontSize: 12)),
              ]),
              Text(cmd, maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 11, color: nx.muted)),
            ]),
          ),
          const SizedBox(width: 6),
          busy || st['state'] == 'stopping'
              ? const Padding(padding: EdgeInsets.all(10), child: SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)))
              : TextButton(onPressed: () => live ? actions.disconnect(id) : actions.connect(id), child: Text(toggle)),
          ...trailing,
        ]),
      ),
    );
  }
}

/// Tabs + head + terminal, for the right side of a wide SSH page.
class SshTerminalPane extends StatelessWidget {
  const SshTerminalPane({super.key, required this.servers, required this.pending, required this.actions, this.onMaximize, this.maximized = false});
  final ValueNotifier<List<J>> servers;
  final ValueNotifier<Set<String>> pending;
  final SshActions actions;
  final VoidCallback? onMaximize;
  final bool maximized;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: Listenable.merge([servers, SshTabs.instance, pending]),
      builder: (context, _) {
        final list = servers.value;
        final s = _find(list, SshTabs.instance.active);
        if (s == null) {
          return Center(child: Text('Connect to a server to open its terminal here.', style: TextStyle(color: nx.muted), textAlign: TextAlign.center));
        }
        return Column(children: [
          Material(color: nx.surface, child: SshTabStrip(servers: list)),
          const Divider(height: 1),
          SshTermHead(server: s, busy: pending.value.contains(s['id']), actions: actions, trailing: [
            if (onMaximize != null)
              IconButton(tooltip: maximized ? 'Restore' : 'Maximize', icon: Icon(maximized ? Icons.fullscreen_exit : Icons.fullscreen), onPressed: onMaximize),
          ]),
          Expanded(child: sshTerminalView(str(s['id']))),
        ]);
      },
    );
  }
}

/// A phone's page of the open sessions (the active one shown; the others in the tab strip).
class SshTerminalScreen extends StatelessWidget {
  const SshTerminalScreen({super.key, required this.servers, required this.pending, required this.actions});
  final ValueNotifier<List<J>> servers;
  final ValueNotifier<Set<String>> pending;
  final SshActions actions;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: Listenable.merge([servers, SshTabs.instance, pending]),
      builder: (context, _) {
        final list = servers.value;
        final s = _find(list, SshTabs.instance.active);
        if (s == null) {
          // every tab closed: back to the list
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (context.mounted && Navigator.of(context).canPop()) Navigator.of(context).maybePop();
          });
          return const Scaffold(body: SizedBox());
        }
        final id = str(s['id']);
        final info = statusInfo(context, s);
        final live = isLive(s);
        final busy = pending.value.contains(id) || statusOf(s)['state'] == 'stopping';
        return Scaffold(
          backgroundColor: nx.termBg,
          appBar: AppBar(
            titleSpacing: 0,
            title: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(str(s['name']), overflow: TextOverflow.ellipsis),
              Text(info.label, style: TextStyle(fontSize: 12, color: info.color, fontFamily: 'Inter')),
            ]),
            actions: [
              if (busy)
                const Padding(padding: EdgeInsets.all(14), child: SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)))
              else
                IconButton(
                  tooltip: live ? 'Disconnect' : 'Connect',
                  icon: Icon(live ? Icons.link_off : Icons.link),
                  onPressed: () => live ? actions.disconnect(id) : actions.connect(id),
                ),
              IconButton(tooltip: 'Close tab', icon: const Icon(Icons.close), onPressed: () => SshTabs.instance.close(id)),
            ],
            bottom: SshTabs.instance.tabs.length > 1
                ? PreferredSize(preferredSize: const Size.fromHeight(44), child: SshTabStrip(servers: list))
                : null,
          ),
          body: SafeArea(top: false, child: sshTerminalView(id)),
        );
      },
    );
  }
}
