// The pieces of an account: its card in the list (state, usage, quick actions, swipe / long-press), the usage
// cells and limit bars, the chips of its state.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'accounts_actions.dart';
import 'accounts_model.dart';

/// Signed in / not signed in / not known, with the email and plan.
Widget loginChip(BuildContext context, Map<String, dynamic> a) {
  final nx = Nx.of(context);
  final s = asMap(a['status']);
  if (s['loggedIn'] == true) return StatusChip('Signed in', color: nx.good, icon: Icons.check_circle_outline);
  if (s['loggedIn'] == false) return StatusChip('Not signed in', color: nx.muted, icon: Icons.radio_button_unchecked);
  return StatusChip('Sign-in not known', color: nx.warn, icon: Icons.help_outline);
}

/// The chips of an account's state: default, CLI login, in use, rotation, login, limit, terminal.
List<Widget> accountChips(BuildContext context, Map<String, dynamic> a) {
  final nx = Nx.of(context);
  final term = str(asMap(a['terminal'])['state']);
  return [
    if (a['default'] == true) StatusChip('default', color: nx.accent2, icon: Icons.star),
    if (a['builtin'] == true) StatusChip('CLI login', color: nx.text2),
    if (a['inUse'] == true) StatusChip('in use', color: nx.good, icon: Icons.bolt),
    if (a['rotate'] != true) StatusChip('not in rotation', color: nx.muted),
    loginChip(context, a),
    if (a['limited'] == true)
      StatusChip(a['limitedUntil'] != null ? 'Limited until ${shortWhen(a['limitedUntil'])}' : 'Limited until its reset', color: nx.bad, icon: Icons.block),
    if (term == 'running' || term == 'stopping') StatusChip('login $term', color: nx.warn, icon: Icons.terminal),
    if (a['fetching'] == true) StatusChip('reading usage…', color: nx.warn),
  ];
}

/// The tokens of the last 5 hours / today / 7 days and the plan's limit bars (Claude Code).
class UsageView extends StatelessWidget {
  const UsageView({super.key, required this.store, required this.a, this.full = false});
  final AccountsStore store;
  final Map<String, dynamic> a;
  /// every bar (the detail) instead of the first three
  final bool full;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final u = store.usageOf(str(a['id']));
    final limitsMap = asMap(asMap(a['status'])['limits']);
    final limits = asList(limitsMap['list']);
    final shown = full ? limits : limits.take(3).toList();
    if (u == null && shown.isEmpty) return const SizedBox.shrink();
    final windows = [('5h', 'h5'), ('today', 'today'), ('7 days', 'd7'), if (full) ('30 days', 'd30')];
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      if (u != null)
        Wrap(spacing: 6, runSpacing: 6, children: [
          for (final (label, key) in windows)
            if (u[key] is Map)
              Tooltip(
                message: '$label: ${grouped(asMap(u[key])['total'])} tokens in ${asMap(u[key])['requests'] ?? 0} responses',
                child: Container(
                  padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                  decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
                  child: Text.rich(TextSpan(children: [
                    TextSpan(text: '$label ', style: TextStyle(fontSize: 11.5, color: nx.muted)),
                    TextSpan(text: fmtTokens(asMap(u[key])['total']), style: TextStyle(fontSize: 12.5, fontWeight: FontWeight.w600, color: nx.text)),
                  ])),
                ),
              ),
        ]),
      for (final l in shown) ...[const Gap(8), _LimitBar(limit: asMap(l))],
      if (shown.isNotEmpty && limitsMap['at'] != null)
        Padding(
          padding: const EdgeInsets.only(top: 4),
          child: Text('as of ${ago(limitsMap['at'])}', style: TextStyle(fontSize: 11.5, color: nx.muted)),
        ),
    ]);
  }
}

class _LimitBar extends StatelessWidget {
  const _LimitBar({required this.limit});
  final Map<String, dynamic> limit;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final pct = ((limit['percent'] as num?)?.toDouble() ?? 0).clamp(0, 100).toDouble();
    final hot = pct >= 90;
    final reset = limit['resetsAt'] != null ? ' · resets ${shortWhen(limit['resetsAt'])}' : '';
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Row(children: [
        Expanded(
          child: Text('${str(limit['kind']).replaceAll('_', ' ')}$reset',
              style: TextStyle(fontSize: 12, color: nx.text2), overflow: TextOverflow.ellipsis),
        ),
        Text('${pct.round()}%', style: TextStyle(fontSize: 12, fontWeight: FontWeight.w600, color: hot ? nx.bad : nx.text)),
      ]),
      const Gap(3),
      ClipRRect(
        borderRadius: BorderRadius.circular(4),
        child: LinearProgressIndicator(value: pct / 100, minHeight: 6, backgroundColor: nx.panel2, color: hot ? nx.bad : nx.accent),
      ),
    ]);
  }
}

/// The agents that run with / start with an account.
class UsedBy extends StatelessWidget {
  const UsedBy({super.key, required this.store, required this.id});
  final AccountsStore store;
  final String id;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final users = store.usersOf(id);
    if (users.isEmpty) return const SizedBox.shrink();
    return Wrap(spacing: 6, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
      Text('Agents:', style: TextStyle(fontSize: 12, color: nx.muted)),
      for (final u in users)
        Tooltip(
          message: u.running ? 'Running with this account' : 'Starts with this account',
          child: StatusChip(u.name, color: u.running ? nx.good : nx.text2, icon: u.running ? Icons.play_arrow : Icons.smart_toy_outlined),
        ),
    ]);
  }
}

/// An account in the list: tap opens it, long-press / ⋮ for every action, swipe right to log in (or show the
/// login terminal), swipe left to delete.
class AccountCard extends StatelessWidget {
  const AccountCard({
    super.key,
    required this.store,
    required this.a,
    required this.index,
    required this.onOpen,
    this.selected = false,
    this.selecting = false,
    this.checked = false,
    this.onCheck,
  });
  final AccountsStore store;
  final Map<String, dynamic> a;
  final int index;
  final VoidCallback onOpen;
  /// shown in the detail pane (tablets)
  final bool selected;
  final bool selecting, checked;
  final ValueChanged<bool>? onCheck;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final ops = AccountOps(context, store, a);
    final builtin = a['builtin'] == true;
    final s = asMap(a['status']);
    final who = [str(s['email']), str(s['plan'])].where((x) => x.isNotEmpty).join(' · ');
    final canCheck = selecting && !builtin;

    final card = Card(
      color: selected ? nx.accentSoft : (a['limited'] == true ? Color.alphaBlend(nx.bad.withValues(alpha: 0.05), nx.panel) : null),
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(12), side: BorderSide(color: selected ? nx.accent : nx.line)),
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: canCheck ? () => onCheck?.call(!checked) : (selecting ? null : onOpen),
        onLongPress: selecting ? null : () => showActions(context, title: str(a['name']), actions: ops.actions()),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 4, 10),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              if (selecting)
                Checkbox(value: builtin ? false : checked, onChanged: builtin ? null : (v) => onCheck?.call(v == true))
              else
                Tooltip(
                  message: 'Place in the rotation',
                  child: CircleAvatar(
                    radius: 13,
                    backgroundColor: a['rotate'] == true ? nx.accentSoft : nx.panel2,
                    child: Text('${index + 1}', style: TextStyle(fontSize: 12, fontWeight: FontWeight.w600, color: a['rotate'] == true ? nx.accent2 : nx.muted)),
                  ),
                ),
              const Gap.h(10),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(str(a['name']), style: const TextStyle(fontSize: 15.5, fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
                  if (who.isNotEmpty) Text(who, style: TextStyle(fontSize: 12.5, color: nx.text2), overflow: TextOverflow.ellipsis),
                ]),
              ),
              if (!selecting)
                IconButton(
                  icon: const Icon(Icons.more_vert),
                  tooltip: 'Actions',
                  onPressed: () => showActions(context, title: str(a['name']), actions: ops.actions()),
                ),
            ]),
            Padding(
              padding: const EdgeInsets.only(right: 8, top: 8),
              child: Wrap(spacing: 6, runSpacing: 6, children: accountChips(context, a)),
            ),
            Padding(padding: const EdgeInsets.only(right: 8), child: _extra(context)),
            if (!selecting)
              Padding(
                padding: const EdgeInsets.only(top: 6, right: 4),
                child: Wrap(spacing: 4, runSpacing: 0, children: _quick(context, ops)),
              ),
          ]),
        ),
      ),
    );

    if (selecting) return card;
    return Dismissible(
      key: ValueKey('acc-${a['id']}'),
      direction: builtin ? DismissDirection.startToEnd : DismissDirection.horizontal,
      background: _swipeBg(context, ops.termLive ? Icons.terminal : Icons.login, ops.termLive ? 'Terminal' : 'Log in', nx.accent, Alignment.centerLeft),
      secondaryBackground: _swipeBg(context, Icons.delete_outline, 'Delete', nx.bad, Alignment.centerRight),
      confirmDismiss: (dir) async {
        if (dir == DismissDirection.startToEnd) {
          ops.termLive ? ops.openTerminal() : ops.login();
        } else {
          await ops.delete();
        }
        return false;
      },
      child: card,
    );
  }

  Widget _extra(BuildContext context) {
    final nx = Nx.of(context);
    final users = store.usersOf(str(a['id']));
    final hasUsage = store.usageOf(str(a['id'])) != null || asList(asMap(asMap(a['status'])['limits'])['list']).isNotEmpty;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      if (hasUsage) ...[const Gap(10), UsageView(store: store, a: a)],
      if (str(a['resetText']).isNotEmpty) ...[
        const Gap(8),
        Row(children: [
          Icon(Icons.schedule, size: 14, color: nx.muted),
          const Gap.h(6),
          Expanded(
            child: Text('Quota resets ${a['resetText']}${a['nextReset'] != null ? ' · next ${longWhen(a['nextReset'])}' : ''}',
                style: TextStyle(fontSize: 12, color: nx.text2)),
          ),
        ]),
      ],
      if (users.isNotEmpty) ...[const Gap(8), UsedBy(store: store, id: str(a['id']))],
    ]);
  }

  List<Widget> _quick(BuildContext context, AccountOps ops) {
    final nx = Nx.of(context);
    ButtonStyle st = TextButton.styleFrom(minimumSize: const Size(0, 44), padding: const EdgeInsets.symmetric(horizontal: 10));
    return [
      if (ops.termLive) ...[
        TextButton.icon(style: st, icon: const Icon(Icons.terminal, size: 18), label: const Text('Terminal'), onPressed: ops.openTerminal),
        TextButton.icon(style: st.copyWith(foregroundColor: WidgetStatePropertyAll(nx.bad)), icon: const Icon(Icons.stop, size: 18), label: const Text('Stop'), onPressed: ops.stop),
      ] else
        TextButton.icon(style: st, icon: const Icon(Icons.login, size: 18), label: Text(ops.loggedIn ? 'Log in again' : 'Log in'), onPressed: ops.login),
      if (a['canFetchUsage'] == true)
        TextButton.icon(
          style: st,
          icon: const Icon(Icons.query_stats, size: 18),
          label: Text(a['fetching'] == true ? 'Reading…' : 'Get usage'),
          onPressed: a['fetching'] == true ? null : ops.fetchUsage,
        ),
      if (a['limited'] == true && a['limitedUntil'] != null)
        TextButton.icon(style: st, icon: const Icon(Icons.lock_open, size: 18), label: const Text('Clear limit'), onPressed: ops.clearLimit),
    ];
  }

  Widget _swipeBg(BuildContext context, IconData icon, String label, Color color, Alignment align) => Container(
        margin: const EdgeInsets.symmetric(horizontal: 12, vertical: 5),
        padding: const EdgeInsets.symmetric(horizontal: 20),
        decoration: BoxDecoration(color: color.withValues(alpha: 0.18), borderRadius: BorderRadius.circular(12)),
        alignment: align,
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          Icon(icon, color: color),
          const Gap.h(8),
          Text(label, style: TextStyle(color: color, fontWeight: FontWeight.w600)),
        ]),
      );
}
