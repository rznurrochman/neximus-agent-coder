// The Details tab of an agent (web/js/app.js renderInfo): what it is, how it runs, its account, its todos and notes,
// and the token usage of its folder (web/js/usage.js agentUsageRows).
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'agent_form.dart';
import 'agent_shells.dart';
import 'ws_data.dart';
import 'ws_extra.dart';

class AgentInfoTab extends StatelessWidget {
  const AgentInfoTab({super.key, required this.id, required this.onTab});
  final String id;
  final void Function(String tab) onTab;

  @override
  Widget build(BuildContext context) {
    final ws = Ws.instance;
    return ListenableBuilder(
      listenable: ws,
      builder: (context, _) {
        final a = ws.agent(id);
        if (a == null) return const SizedBox.shrink();
        final nx = Nx.of(context);
        final busy = ws.pending.contains(a.id) || a.state == 'stopping';
        final todos = ws.todosOf(a.id);
        final acc = a.accountView;
        final accounts = acc == null ? <Json>[] : ws.accountsOf(str(acc['cli']));
        final u = ws.usageOf(a.id);
        final t = asMap(asMap(ws.usage?['tools'])[a.type]);
        String w(Object? x) {
          final m = asMap(x);
          return '${fmtTokens(m['total'])} tokens · ${m['requests'] ?? 0} responses (in ${fmtTokens(m['input'])}, out ${fmtTokens(m['output'])}, cache ${fmtTokens(m['cache'])})';
        }

        return ListView(padding: EdgeInsets.symmetric(vertical: 8, horizontal: pagePadding(context) - 12), children: [
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
            child: Wrap(spacing: 8, runSpacing: 8, children: [
              a.live
                  ? OutlinedButton.icon(
                      style: OutlinedButton.styleFrom(foregroundColor: nx.bad),
                      onPressed: busy ? null : () => setRunning(context, a, false),
                      icon: const Icon(Icons.stop, size: 18),
                      label: const Text('Stop'),
                    )
                  : FilledButton.icon(onPressed: busy ? null : () => setRunning(context, a, true), icon: const Icon(Icons.play_arrow, size: 18), label: const Text('Start')),
              if (a.live) OutlinedButton.icon(onPressed: busy ? null : () => restartAgent(context, a), icon: const Icon(Icons.restart_alt, size: 18), label: const Text('Restart')),
              OutlinedButton.icon(onPressed: () => onTab('cli'), icon: const Icon(Icons.terminal, size: 18), label: const Text('CLI')),
              if (ws.vscode) OutlinedButton.icon(onPressed: () => openVsCode(context, a), icon: const Icon(Icons.code, size: 18), label: const Text('VS Code')),
              OutlinedButton.icon(
                onPressed: () async {
                  final r = await run(context, () => apiOf(context).post('/api/agents/${enc(a.id)}/open-terminal', {'dir': ''}));
                  if (r != null) {
                    AgentShellsTab.focus[a.id] = str(asMap(r)['id']);
                    onTab('shells');
                  }
                },
                icon: const Icon(Icons.tab, size: 18),
                label: const Text('Terminal'),
              ),
              if (ws.gitAvailable) OutlinedButton.icon(onPressed: () => onTab('git'), icon: const Icon(Icons.merge_type, size: 18), label: const Text('Git')),
              OutlinedButton.icon(onPressed: () => openAgentForm(context, agent: a), icon: const Icon(Icons.edit_outlined, size: 18), label: const Text('Edit')),
            ]),
          ),
          Section(title: 'Agent', children: [
            KV('Type', ws.typeLabel(a)),
            KV('Status', a.statusLabel),
            KV('Folder', a.folder, mono: true, copy: true),
            KV('Command', ws.commandLine(a), mono: true, copy: true),
            if (a.runAs.isNotEmpty) KV('Runs as', a.runAs, mono: true),
            if (a.live && a.status['pid'] != null) KV('Process', 'pid ${a.status['pid']}'),
            if (a.live && a.startedAt != null) KV('Started', ago(a.startedAt)),
            if (a.worktreeOf.isNotEmpty) KV('Parallel of', '${ws.agent(a.worktreeOf)?.name ?? a.worktreeOf}${a.branch.isNotEmpty ? ' · branch ${a.branch}' : ''}'),
            KV('Starts with Neximus', a.autoStart ? 'yes' : 'no'),
            KV('Resumes its chat', a.resume ? 'yes' : 'no'),
            KV('Todos', '${todos.where((t) => t['status'] != 'done').length} open · ${todos.where((t) => t['status'] == 'done').length} done'),
            KV('Notes', '${ws.notesOf(a.id).length}'),
          ]),
          if (acc != null)
            Section(title: 'Account', children: [
              if (accounts.length > 1)
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  leading: const Icon(Icons.person_outline),
                  title: Text(str(acc['name'])),
                  subtitle: Text(a.account.isEmpty ? 'Follows the default account of its CLI' : 'Tied to this account'),
                  trailing: const Icon(Icons.swap_horiz),
                  onTap: () => showAccountMenu(context, a),
                )
              else
                KV('Account', str(acc['name'])),
              if (acc['limited'] == true) Text('At its usage limit', style: TextStyle(color: nx.warn)),
              KV('At the usage limit', a.autoSwitch ? 'switches to the next account' : 'stops'),
            ]),
          Section(
            title: 'Usage of its folder',
            trailing: ws.usageLoading
                ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2))
                : IconButton(tooltip: 'Read again', icon: const Icon(Icons.refresh), onPressed: ws.refreshUsage),
            children: [
              if (u == null)
                Text(t['available'] == false && str(t['note']).isNotEmpty ? str(t['note']) : (ws.usage == null ? 'Reading usage…' : 'Nothing in the last 30 days.'),
                    style: TextStyle(color: nx.muted))
              else ...[
                KV('Last 5 hours', w(u['h5'])),
                KV('Today', w(u['today'])),
                KV('7 days', w(u['d7'])),
                KV('30 days', w(u['d30'])),
                KV('Last used', u['lastAt'] == null ? 'not in the last 30 days' : ago(u['lastAt'])),
                if (asList(u['topModels']).isNotEmpty) KV('Models', asList(u['topModels']).map((m) => '${m['model']} ${fmtTokens(m['total'])}').join(' · ')),
              ],
            ],
          ),
          const Gap(24),
        ]);
      },
    );
  }
}
