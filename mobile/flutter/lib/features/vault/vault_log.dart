// Requests from agents (web/js/vault.js renderLog): the requests waiting for an answer, and the log of what agents
// asked for and the answers (this machine only; the values are never in it). Clear the log.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'vault_model.dart';
import 'vault_requests.dart';

class VaultLogPage extends StatefulWidget {
  const VaultLogPage({super.key});
  @override
  State<VaultLogPage> createState() => _VaultLogPageState();
}

class _VaultLogPageState extends State<VaultLogPage> {
  final _view = GlobalKey<AsyncViewState<List<M>>>();

  Future<void> _clear() async {
    if (!await confirm(context, 'Clear the log?', message: 'Every line of the log is deleted.', ok: 'Clear', danger: true) || !mounted) return;
    await run(context, () => apiOf(context).delete('/api/vault/log'), done: 'Log cleared');
    _view.currentState?.reload();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    return NxPage(
      title: 'Requests from agents',
      actions: [
        PageAction(Icons.refresh, 'Refresh', () => _view.currentState?.reload()),
        PageAction(Icons.delete_sweep_outlined, 'Clear the log', _clear),
      ],
      body: AsyncView<List<M>>(
        key: _view,
        load: () async => asList(await apiOf(context).get('/api/vault/log')),
        builder: (context, log, reload) {
          return ListView.builder(
            padding: const EdgeInsets.only(bottom: 24),
            itemCount: log.length + 1,
            itemBuilder: (context, i) {
              if (i == 0) {
                return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                  Padding(
                    padding: EdgeInsets.fromLTRB(pad, 12, pad, 6),
                    child: Text(
                      'In an agent\'s terminal, nx-vault get NAME (or --field FIELD) asks for a value; nx-vault list shows the names. You are asked on any screen of Neximus; no answer within 2 minutes is a refusal. The value goes to the command only: it is never written in this log.',
                      style: TextStyle(color: nx.text2, fontSize: 13),
                    ),
                  ),
                  ValueListenableBuilder<dynamic>(
                    valueListenable: vaultRequestsOf(context),
                    builder: (context, v, _) {
                      final pending = asList(v);
                      if (pending.isEmpty) return const SizedBox.shrink();
                      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                        Padding(
                          padding: EdgeInsets.fromLTRB(pad, 8, pad, 2),
                          child: Text('Waiting for you', style: TextStyle(fontWeight: FontWeight.w600, color: nx.warn)),
                        ),
                        for (final p in pending) VaultRequestCard(key: ValueKey(p['id']), request: p),
                      ]);
                    },
                  ),
                  Padding(
                    padding: EdgeInsets.fromLTRB(pad, 14, pad, 4),
                    child: const Text('Log (this machine only, not synced)', style: TextStyle(fontWeight: FontWeight.w600)),
                  ),
                  if (log.isEmpty) Padding(padding: EdgeInsets.symmetric(horizontal: pad, vertical: 8), child: Text('No agent asked for a value yet.', style: TextStyle(color: nx.muted))),
                ]);
              }
              final l = log[i - 1];
              final refused = RegExp('refused').hasMatch(str(l['result']));
              return Card(
                child: ListTile(
                  leading: Icon(refused ? Icons.block : Icons.check_circle_outline, color: refused ? nx.bad : nx.good),
                  title: Text('${l['agent']} → ${l['item']}', overflow: TextOverflow.ellipsis),
                  subtitle: Text('${l['field']} · ${when(l['at'])}', overflow: TextOverflow.ellipsis),
                  trailing: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: 120),
                    child: Text(str(l['result']), textAlign: TextAlign.end, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(color: refused ? nx.bad : nx.good, fontSize: 12.5)),
                  ),
                ),
              );
            },
          );
        },
      ),
    );
  }
}
