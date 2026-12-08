// The agents' requests to the Vault (`nx-vault get NAME` in an agent's terminal), live from /ws/events
// "vaultRequests": [{id, agentId, agent, itemId, item, field, at}]. Each waits for Allow once / Always allow this
// agent / Refuse (POST /api/vault/requests/:id {decision: once|always|deny}); no answer within 2 minutes is a refusal.
//
// Any screen can show them:
//   const VaultRequestsBanner()            nothing when none waits; a tappable strip otherwise
//   showVaultRequestsSheet(context)        the sheet of the waiting requests, with the answer buttons
//   showVaultRequest(context, id)          that request first (a tapped notification)
import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'vault_model.dart';

/// The waiting requests (live).
ValueNotifier<dynamic> vaultRequestsOf(BuildContext context) => AppState.read(context).events.watch('vaultRequests');

/// Sends the answer to one request.
Future<void> decideVaultRequest(BuildContext context, String id, String decision) async {
  await run(context, () => apiOf(context).post('/api/vault/requests/${enc(id)}', {'decision': decision}),
      done: decision == 'deny' ? 'Refused.' : decision == 'always' ? 'Allowed, and from now on without asking.' : 'Allowed once.');
}

/// A strip "N requests from agents wait for you" (nothing when none waits); tap: the answer sheet.
class VaultRequestsBanner extends StatelessWidget {
  const VaultRequestsBanner({super.key, this.margin});
  final EdgeInsets? margin;

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder<dynamic>(
      valueListenable: vaultRequestsOf(context),
      builder: (context, v, _) {
        final list = asList(v);
        if (list.isEmpty) return const SizedBox.shrink();
        final nx = Nx.of(context);
        final first = list.first;
        return Padding(
          padding: margin ?? EdgeInsets.fromLTRB(pagePadding(context), 8, pagePadding(context), 4),
          child: Material(
            color: nx.warn.withValues(alpha: 0.12),
            shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(12), side: BorderSide(color: nx.warn.withValues(alpha: 0.5))),
            child: InkWell(
              borderRadius: BorderRadius.circular(12),
              onTap: () => showVaultRequestsSheet(context),
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 10, 8, 10),
                child: Row(children: [
                  Badge(label: Text('${list.length}'), child: Icon(Icons.key_outlined, color: nx.warn)),
                  const Gap.h(12),
                  Expanded(
                    child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      Text(list.length == 1 ? 'An agent asks the Vault' : '${list.length} agents ask the Vault', style: const TextStyle(fontWeight: FontWeight.w600)),
                      Text('${first['agent']} asks for ${first['field']} of ${first['item']}', maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.text2, fontSize: 13)),
                    ]),
                  ),
                  const Gap.h(6),
                  FilledButton.tonal(onPressed: () => showVaultRequestsSheet(context), child: const Text('Answer')),
                ]),
              ),
            ),
          ),
        );
      },
    );
  }
}

/// One request with its three answers.
class VaultRequestCard extends StatefulWidget {
  const VaultRequestCard({super.key, required this.request});
  final M request;
  @override
  State<VaultRequestCard> createState() => _VaultRequestCardState();
}

class _VaultRequestCardState extends State<VaultRequestCard> {
  bool _busy = false;

  Future<void> _decide(String d) async {
    setState(() => _busy = true);
    await decideVaultRequest(context, str(widget.request['id']), d);
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final p = widget.request;
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text.rich(TextSpan(children: [
            TextSpan(text: str(p['agent']), style: const TextStyle(fontWeight: FontWeight.w700)),
            const TextSpan(text: ' asks for '),
            TextSpan(text: str(p['field']), style: const TextStyle(fontWeight: FontWeight.w700)),
            const TextSpan(text: ' of '),
            TextSpan(text: str(p['item']), style: const TextStyle(fontWeight: FontWeight.w700)),
          ])),
          const Gap(4),
          Text('Asked ${when(p['at'])} with nx-vault in its terminal. The value goes to that command only.', style: TextStyle(color: nx.muted, fontSize: 12.5)),
          const Gap(10),
          Wrap(spacing: 8, runSpacing: 6, alignment: WrapAlignment.end, children: [
            FilledButton(onPressed: _busy ? null : () => _decide('once'), child: const Text('Allow once')),
            OutlinedButton(onPressed: _busy ? null : () => _decide('always'), child: const Text('Always allow this agent')),
            OutlinedButton(
              style: OutlinedButton.styleFrom(foregroundColor: nx.bad, side: BorderSide(color: nx.bad.withValues(alpha: 0.6))),
              onPressed: _busy ? null : () => _decide('deny'),
              child: const Text('Refuse'),
            ),
          ]),
        ]),
      ),
    );
  }
}

/// The sheet of the waiting requests (live: answered ones leave it; it closes when none is left). [firstId] first.
Future<void> showVaultRequestsSheet(BuildContext context, {String? firstId}) {
  final notifier = vaultRequestsOf(context);
  return showModalBottomSheet<void>(
    context: context,
    isScrollControlled: true,
    useSafeArea: true,
    showDragHandle: true,
    builder: (ctx) => ValueListenableBuilder<dynamic>(
      valueListenable: notifier,
      builder: (ctx, v, _) {
        var list = asList(v);
        if (firstId != null) {
          final i = list.indexWhere((p) => p['id'] == firstId);
          if (i > 0) list = [list[i], ...list.where((p) => p['id'] != firstId)];
        }
        if (list.isEmpty) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (ctx.mounted && (ModalRoute.of(ctx)?.isCurrent ?? false)) Navigator.of(ctx).pop();
          });
        }
        return ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.8),
          child: MaxWidth(
            max: 640,
            child: ListView(shrinkWrap: true, padding: const EdgeInsets.fromLTRB(4, 0, 4, 16), children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 0, 12, 4),
                child: Text(list.length == 1 ? 'An agent asks the Vault' : '${list.length} requests from agents', style: Theme.of(ctx).textTheme.titleLarge),
              ),
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 0, 12, 8),
                child: Text('No answer within 2 minutes is a refusal.', style: TextStyle(color: Nx.of(ctx).muted, fontSize: 13)),
              ),
              for (final p in list) VaultRequestCard(key: ValueKey(p['id']), request: p),
            ]),
          ),
        );
      },
    ),
  );
}

/// A tapped Vault notification: that request first (asked for when /ws/events has not sent it yet).
Future<void> showVaultRequest(BuildContext context, String id) async {
  final notifier = vaultRequestsOf(context);
  if (!asList(notifier.value).any((p) => p['id'] == id)) {
    try {
      final list = await apiOf(context).get('/api/vault/requests');
      if (list is List) notifier.value = list;
    } catch (_) {}
  }
  if (!context.mounted) return;
  if (!asList(notifier.value).any((p) => p['id'] == id)) {
    toast(context, 'That request was answered already, or timed out.');
    return;
  }
  await showVaultRequestsSheet(context, firstId: id);
}
