// What the app's frame shows of the offline mode: a banner over the menus while the server cannot be reached
// ("Offline · showing data from 10:42", the changes waiting, Retry), a message when the changes made offline were
// synced, and the conflicts the sync met (both versions kept) behind a banner until cleared.
import 'dart:async';

import 'package:flutter/material.dart';

import '../core/theme.dart';
import 'common.dart';
import 'offline.dart';
import 'sync.dart';

/// [child] (the menus) with the offline banner above it. The tree keeps its shape whether the banner shows or not,
/// so the menus keep their state; the banner takes the status bar's space, the menus below then do not.
class OfflineFrame extends StatefulWidget {
  const OfflineFrame({super.key, required this.child});
  final Widget child;
  @override
  State<OfflineFrame> createState() => _OfflineFrameState();
}

class _OfflineFrameState extends State<OfflineFrame> {
  final _listen = Listenable.merge([Offline.instance, OfflineSync.instance]);

  @override
  void initState() {
    super.initState();
    OfflineSync.instance.lastRun.addListener(_synced);
  }

  @override
  void dispose() {
    OfflineSync.instance.lastRun.removeListener(_synced);
    super.dispose();
  }

  // the changes made offline went to the server: say so (and about the conflicts)
  void _synced() {
    final r = OfflineSync.instance.lastRun.value;
    if (r == null || !mounted) return;
    final m = ScaffoldMessenger.maybeOf(context);
    if (m == null) return;
    final text = r.conflicts == 0
        ? 'Back online: ${r.synced} change${r.synced == 1 ? '' : 's'} made offline synced.'
        : 'Back online: ${r.conflicts} conflict${r.conflicts == 1 ? '' : 's'} — both versions kept.';
    m.hideCurrentSnackBar();
    m.showSnackBar(SnackBar(
      content: Text(text),
      duration: const Duration(seconds: 6),
      action: r.conflicts == 0 ? null : SnackBarAction(label: 'Show', onPressed: () => showConflicts(context)),
    ));
  }

  static bool shown() => Offline.instance.offline || OfflineSync.instance.conflicts.isNotEmpty || OfflineSync.instance.running;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: _listen,
      builder: (context, child) {
        final on = shown();
        final mq = MediaQuery.of(context);
        return Column(children: [
          if (on) const OfflineBanner(),
          Expanded(key: const ValueKey('menus'), child: MediaQuery(data: on ? mq.removePadding(removeTop: true) : mq, child: child!)),
        ]);
      },
      child: widget.child,
    );
  }
}

/// The banner: offline (since when the data are, the changes waiting, Retry), syncing, or the conflicts met.
class OfflineBanner extends StatelessWidget {
  const OfflineBanner({super.key});

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final off = Offline.instance;
    final sync = OfflineSync.instance;
    final IconData icon;
    final Color color;
    final String title;
    String? sub;
    Widget? action;
    if (off.offline) {
      icon = Icons.cloud_off;
      color = nx.warn;
      final at = off.lastContact;
      title = at == null ? 'Offline · the server cannot be reached' : 'Offline · showing data from ${shortTime(at)}';
      final n = sync.pending;
      sub = n > 0 ? '$n change${n == 1 ? '' : 's'} wait${n == 1 ? 's' : ''} for the server' : 'Notes and the Vault can be changed; the rest is read-only';
      action = off.probing
          ? const Padding(padding: EdgeInsets.all(12), child: SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)))
          : TextButton(onPressed: () => unawaited(off.probe()), child: const Text('Retry'));
    } else if (sync.running) {
      icon = Icons.sync;
      color = nx.accent2;
      title = 'Back online · syncing the changes made offline…';
    } else {
      icon = Icons.call_split;
      color = nx.warn;
      final n = sync.conflicts.length;
      title = '$n sync conflict${n == 1 ? '' : 's'} · both versions kept';
      action = TextButton(onPressed: () => showConflicts(context), child: const Text('Show'));
    }
    return Material(
      key: const ValueKey('offline-banner'),
      color: Color.alphaBlend(color.withValues(alpha: 0.14), nx.surface),
      child: SafeArea(
        bottom: false,
        child: Container(
          decoration: BoxDecoration(border: Border(bottom: BorderSide(color: color.withValues(alpha: 0.45)))),
          padding: const EdgeInsets.fromLTRB(12, 4, 4, 4),
          constraints: const BoxConstraints(minHeight: 44),
          child: Row(children: [
            Icon(icon, size: 20, color: color),
            const SizedBox(width: 10),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
                Text(title, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.text, fontWeight: FontWeight.w600, fontSize: 13.5)),
                if (sub != null) Text(sub, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.text2, fontSize: 12)),
              ]),
            ),
            ?action,
          ]),
        ),
      ),
    );
  }
}

/// The conflicts the sync met, each with what was kept; Clear forgets them.
Future<void> showConflicts(BuildContext context) => showDialog<void>(
      context: context,
      builder: (ctx) {
        final nx = Nx.of(ctx);
        final list = OfflineSync.instance.conflicts;
        return AlertDialog(
          title: const Text('Sync conflicts'),
          content: SizedBox(
            width: 480,
            child: list.isEmpty
                ? Text('None.', style: TextStyle(color: nx.text2))
                : ListView.separated(
                    shrinkWrap: true,
                    itemCount: list.length,
                    separatorBuilder: (_, _) => Divider(height: 1, color: nx.line),
                    itemBuilder: (_, i) {
                      final c = list[i];
                      final at = c['at'] is num ? DateTime.fromMillisecondsSinceEpoch((c['at'] as num).toInt()) : null;
                      return ListTile(
                        contentPadding: EdgeInsets.zero,
                        leading: Icon(c['kind'] == 'vault' ? Icons.lock_outline : Icons.sticky_note_2_outlined, color: nx.warn),
                        title: Text('${c['kind'] == 'vault' ? 'Vault' : 'Note'}: ${strOf(c['name'])}', overflow: TextOverflow.ellipsis),
                        subtitle: Text([
                          strOf(c['reason']),
                          if (strOf(c['copy']).isNotEmpty) 'The phone\'s version: "${strOf(c['copy'])}".',
                          if (at != null) shortTime(at),
                        ].join('\n')),
                      );
                    },
                  ),
          ),
          actions: [
            if (list.isNotEmpty)
              TextButton(
                onPressed: () {
                  OfflineSync.instance.clearConflicts();
                  Navigator.pop(ctx);
                },
                child: const Text('Clear'),
              ),
            FilledButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close')),
          ],
        );
      },
    );
