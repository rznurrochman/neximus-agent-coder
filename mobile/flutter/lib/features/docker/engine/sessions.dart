// The Sessions tab (the web's Terminal section): terminals in containers (`exec -it`) and log streams (`logs
// --follow`, stderr in red), each a session of the server shown over /ws/docker or /ws/podman. Open a new one, switch
// between them, stop / reopen, close (ends it), full screen.
import 'package:flutter/material.dart';

import '../../../core/terminal.dart';
import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import 'containers.dart';
import 'engine_controller.dart';
import 'net.dart';

class SessionsTab extends StatefulWidget {
  const SessionsTab({super.key, required this.c});
  final EngineController c;
  @override
  State<SessionsTab> createState() => _SessionsTabState();
}

class _SessionsTabState extends State<SessionsTab> with AutomaticKeepAliveClientMixin {
  EngineController get c => widget.c;

  @override
  bool get wantKeepAlive => true;

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) {
        final nx = Nx.of(context);
        final sessions = c.sessions;
        if (!sessions.any((s) => s['id'] == c.activeSession)) c.activeSession = sessions.isEmpty ? null : str(sessions.last['id']);
        final active = sessions.where((s) => s['id'] == c.activeSession).firstOrNull;
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Material(
            color: nx.surface,
            child: SizedBox(
              height: 52,
              child: Row(children: [
                Expanded(
                  child: ListView(scrollDirection: Axis.horizontal, padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 8), children: [
                    for (final s in sessions)
                      Padding(
                        padding: const EdgeInsets.only(right: 6),
                        child: InputChip(
                          selected: s['id'] == c.activeSession,
                          avatar: Icon(s['kind'] == 'logs' ? Icons.article_outlined : Icons.terminal, size: 16, color: s['state'] == 'running' ? nx.good : nx.muted),
                          label: Text('${s['containerName']}${s['kind'] == 'logs' ? ' logs' : ''}${s['hostId'] != c.hostId ? ' · ${c.hostOf(str(s['hostId'])).name}' : ''}',
                              overflow: TextOverflow.ellipsis),
                          onSelected: (_) {
                            c.activeSession = str(s['id']);
                            c.changed();
                          },
                          onDeleted: () => _close(context, s),
                          deleteButtonTooltipMessage: 'Close (ends the session)',
                        ),
                      ),
                  ]),
                ),
                IconButton(tooltip: 'New terminal or logs', icon: const Icon(Icons.add), onPressed: c.connected ? () => _openForm(context) : null),
              ]),
            ),
          ),
          if (active == null)
            Expanded(
              child: EmptyState(
                icon: Icons.terminal,
                title: 'No sessions',
                message: c.connected ? 'Open a terminal in a running container, or follow its logs.' : 'Connect to ${c.name} first.',
                action: c.connected ? FilledButton.icon(onPressed: () => _openForm(context), icon: const Icon(Icons.add), label: const Text('New')) : null,
              ),
            )
          else ...[
            _SessionBar(c: c, s: active),
            Expanded(child: _terminal(active, autofocus: false)),
          ],
        ]);
      },
    );
  }

  Widget _terminal(J s, {required bool autofocus}) => ServerTerminal(
        key: ValueKey('${s['id']}|${s['startedAt']}'),
        path: '/ws/${c.key}',
        query: {'id': str(s['id'])},
        autofocus: autofocus,
        keyBar: s['kind'] != 'logs',
      );

  Future<void> _close(BuildContext context, J s) async {
    await run(context, () => c.api!.delete('/api/${c.key}/sessions/${Uri.encodeComponent(str(s['id']))}'));
    c.live = {...c.live, 'sessions': c.sessions.where((x) => x['id'] != s['id']).toList()};
    c.changed();
  }

  Future<void> _openForm(BuildContext context) async {
    final running = c.containers.where((x) => x['state'] == 'running').toList();
    if (running.isEmpty) {
      toast(context, 'No running containers.', error: true);
      return;
    }
    var cid = str(running.first['id']);
    final cmd = TextEditingController();
    final user = TextEditingController();
    final r = await showForm<String>(context, title: 'Terminal or logs', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Pick<String>('Container', cid, [for (final x in running) (str(x['id']), str(x['name']))], (v) => set(() => cid = v)),
          Field('Command', cmd, hint: 'empty: bash, or sh', mono: true),
          Field('User', user, hint: 'empty: the image\'s user (root, 1000:1000…)', mono: true),
          OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
            TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
            OutlinedButton.icon(onPressed: () => Navigator.pop(ctx, 'logs'), icon: const Icon(Icons.article_outlined), label: const Text('Logs')),
            FilledButton.icon(onPressed: () => Navigator.pop(ctx, 'term'), icon: const Icon(Icons.terminal), label: const Text('Open terminal')),
          ]),
        ]);
      });
    });
    if (r == null || !context.mounted) return;
    if (r == 'logs') {
      await openLogs(context, c, cid);
    } else {
      await openTerminal(context, c, cid, command: cmd.text.trim(), user: user.text.trim());
    }
  }
}

class _SessionBar extends StatelessWidget {
  const _SessionBar({required this.c, required this.s});
  final EngineController c;
  final J s;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final id = str(s['id']);
    final state = str(s['state']);
    final running = state == 'running' || state == 'starting';
    final busy = c.pending.contains(id);
    final host = c.hostOf(str(s['hostId']));
    final what = s['kind'] == 'logs'
        ? 'logs --follow'
        : '${s['command']}${str(s['user']).isNotEmpty ? ' as ${s['user']}' : ''}';
    final exit = s['exitCode'] != null ? ' (exit ${s['exitCode']})' : '';
    return Material(
      color: nx.panel2,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 2, 4, 2),
        child: Row(children: [
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
              Text('${s['containerName']} on ${host.name}', style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
              Text('$what · $state$exit · ${ago(s['startedAt'])}', style: TextStyle(fontSize: 12, color: nx.muted), overflow: TextOverflow.ellipsis),
            ]),
          ),
          if (busy) const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)),
          IconButton(
            tooltip: running ? 'Stop' : 'Reopen',
            icon: Icon(running ? Icons.stop : Icons.replay),
            onPressed: busy ? null : () => c.busy(id, () => c.api!.post('/api/${c.key}/sessions/${Uri.encodeComponent(id)}/${running ? 'stop' : 'reopen'}')),
          ),
          IconButton(
            tooltip: 'Full screen',
            icon: const Icon(Icons.fullscreen),
            onPressed: () => pushPage(
              context,
              title: str(s['containerName']),
              subtitle: what,
              body: ServerTerminal(path: '/ws/${c.key}', query: {'id': id}, keyBar: s['kind'] != 'logs'),
            ),
          ),
        ]),
      ),
    );
  }
}
