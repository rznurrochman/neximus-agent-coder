// One account: its login, usage, rotation, quota reset, the agents on it, and every action (the detail pane on
// tablets, a pushed page on phones). Follows the live view of the store.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'accounts_actions.dart';
import 'accounts_model.dart';
import 'accounts_widgets.dart';

class AccountDetail extends StatelessWidget {
  const AccountDetail({super.key, required this.store, required this.id});
  final AccountsStore store;
  final String id;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final a = store.account(id);
        if (a == null) {
          return const EmptyState(icon: Icons.person_off_outlined, title: 'This account is gone', message: 'It was deleted.');
        }
        return _body(context, a);
      },
    );
  }

  Widget _body(BuildContext context, Map<String, dynamic> a) {
    final nx = Nx.of(context);
    final ops = AccountOps(context, store, a);
    final cli = store.cli(ops.cliKey);
    final s = asMap(a['status']);
    final i = ops.index;
    final n = ops.siblings.length;
    final pad = pagePadding(context);
    final methods = asList(cli['loginMethods']);

    Widget btn(IconData icon, String label, VoidCallback? onPressed, {bool filled = false, Color? color}) {
      final style = (filled ? FilledButton.styleFrom(backgroundColor: color) : OutlinedButton.styleFrom(foregroundColor: color))
          .copyWith(minimumSize: const WidgetStatePropertyAll(Size(0, 44)));
      return filled
          ? FilledButton.icon(style: style, onPressed: onPressed, icon: Icon(icon, size: 18), label: Text(label))
          : OutlinedButton.icon(style: style, onPressed: onPressed, icon: Icon(icon, size: 18), label: Text(label));
    }

    return ListView(
      padding: EdgeInsets.fromLTRB(pad - 12, 8, pad - 12, 24),
      children: [
        MaxWidth(
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 4, 12, 8),
              child: Row(children: [
                Container(width: 10, height: 10, decoration: BoxDecoration(color: store.colorOf(ops.cliKey, nx.muted), shape: BoxShape.circle)),
                const Gap.h(8),
                Expanded(
                  child: Text('${str(cli['label'])} · ${str(a['name'])}',
                      style: const TextStyle(fontSize: 18, fontWeight: FontWeight.w600, fontFamily: display), overflow: TextOverflow.ellipsis),
                ),
                IconButton(icon: const Icon(Icons.edit_outlined), tooltip: 'Rename', onPressed: ops.rename),
              ]),
            ),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12),
              child: Wrap(spacing: 6, runSpacing: 6, children: accountChips(context, a)),
            ),
            const Gap(6),
            Section(title: 'Login', children: [
              if (str(s['email']).isNotEmpty) KV('Email', str(s['email'])),
              if (str(s['plan']).isNotEmpty) KV('Plan', str(s['plan'])),
              KV('Signed in', s['loggedIn'] == true ? 'Yes' : s['loggedIn'] == false ? 'No' : 'Not known (this CLI keeps no readable sign of the login)'),
              if (str(a['dir']).isNotEmpty) KV('Profile folder', str(a['dir']), mono: true, copy: true),
              if (str(a['shell']).isNotEmpty) KV('Command', str(a['shell']), mono: true, copy: true),
              if (methods.isNotEmpty) KV('Login methods', methods.map((m) => str(asList(m).length > 1 ? asList(m)[1] : asList(m).first)).join(', ')),
              const Gap(8),
              Wrap(spacing: 8, runSpacing: 8, children: [
                if (ops.termLive) ...[
                  btn(Icons.terminal, 'Show terminal', ops.openTerminal, filled: true),
                  btn(Icons.stop, 'Stop', ops.stop, color: nx.bad),
                ] else ...[
                  btn(Icons.login, ops.loggedIn ? 'Log in again' : 'Log in', ops.login, filled: !ops.loggedIn),
                  btn(Icons.logout, 'Log out', ops.loggedOut ? null : ops.logout),
                ],
                btn(Icons.content_copy, 'Copy command', ops.copyCommand),
              ]),
            ]),
            Section(
              title: 'Usage',
              trailing: a['canFetchUsage'] == true
                  ? TextButton.icon(
                      style: TextButton.styleFrom(minimumSize: const Size(0, 40)),
                      icon: const Icon(Icons.query_stats, size: 18),
                      label: Text(a['fetching'] == true ? 'Reading…' : 'Get usage'),
                      onPressed: a['fetching'] == true ? null : ops.fetchUsage,
                    )
                  : null,
              children: [
                if (store.usageOf(id) == null && asList(asMap(s['limits'])['list']).isEmpty)
                  Text(store.usage == null ? 'Reading the usage…' : 'No usage recorded for this account yet.', style: TextStyle(color: nx.muted))
                else
                  UsageView(store: store, a: a, full: true),
                if (a['canFetchUsage'] != true) ...[
                  const Gap(8),
                  Text('This CLI has no command that tells an account\'s usage without spending some of it: the numbers come from what it logged while it ran.',
                      style: TextStyle(fontSize: 12, color: nx.muted)),
                ],
              ],
            ),
            Section(title: 'Usage limit', children: [
              if (a['limited'] == true) ...[
                Text(a['limitedUntil'] != null ? 'Limited until ${longWhen(a['limitedUntil'])}' : 'Limited until its reset',
                    style: TextStyle(color: nx.bad, fontWeight: FontWeight.w600)),
                if (str(a['limitNote']).isNotEmpty) ...[const Gap(4), Text(str(a['limitNote']), style: TextStyle(color: nx.text2))],
                if (a['limitedUntil'] != null) ...[
                  const Gap(8),
                  Align(alignment: Alignment.centerLeft, child: btn(Icons.lock_open, 'Clear: use it again now', ops.clearLimit)),
                ],
              ] else
                Text('Not at its limit.', style: TextStyle(color: nx.text2)),
              const Gap(12),
              Text('Quota reset', style: TextStyle(fontSize: 13, color: nx.muted)),
              const Gap(4),
              Text(str(a['resetText']).isEmpty ? 'No schedule' : 'Resets ${a['resetText']}${a['nextReset'] != null ? '\nNext: ${longWhen(a['nextReset'])}' : ''}'),
              const Gap(8),
              Align(alignment: Alignment.centerLeft, child: btn(Icons.schedule, 'Reset time', ops.editReset)),
            ]),
            Section(title: 'Rotation', children: [
              Text('When an agent of this CLI hits its usage limit, Neximus starts it again with the next account in the rotation and resumes the chat.',
                  style: TextStyle(fontSize: 12.5, color: nx.text2)),
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                title: const Text('In rotation'),
                subtitle: Text('Place ${i + 1} of $n'),
                value: a['rotate'] == true,
                onChanged: ops.setRotate,
              ),
              Wrap(spacing: 8, runSpacing: 8, children: [
                btn(Icons.arrow_upward, 'Earlier', i > 0 ? () => ops.move(-1) : null),
                btn(Icons.arrow_downward, 'Later', i >= 0 && i < n - 1 ? () => ops.move(1) : null),
                if (a['default'] != true) btn(Icons.star_outline, 'Set as default', ops.setDefault),
              ]),
              if (a['default'] == true) ...[
                const Gap(8),
                Text('The default account of this CLI: its agents use it unless tied to another, and come back to it after a usage limit.',
                    style: TextStyle(fontSize: 12.5, color: nx.text2)),
              ],
            ]),
            Section(title: 'Agents', children: [
              if (store.usersOf(id).isEmpty)
                Text('No agent uses this account. An agent picks its account in Edit agent, or from its card in Workspace.', style: TextStyle(color: nx.muted))
              else
                UsedBy(store: store, id: id),
            ]),
            if (!ops.builtin)
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
                child: Align(alignment: Alignment.centerLeft, child: btn(Icons.delete_outline, 'Delete account', a['inUse'] == true ? null : ops.delete, color: nx.bad)),
              ),
          ]),
        ),
      ],
    );
  }
}
