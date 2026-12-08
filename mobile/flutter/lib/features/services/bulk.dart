// Bulk actions on selected rows (web/js/bulk.js): each action says which rows it applies to (and why not), warns
// about risky ones, asks once with the list, runs (one call per row, or the rows in chunks), and lists what failed.
// Shared by Services, Cron Jobs, Firewall, Monitor and Kubernetes.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';

/// The answer for one row of a bulk run.
class BulkResult {
  BulkResult(this.id, this.ok, {this.error, this.detail});
  final String id;
  final bool ok;
  final String? error, detail;

  static List<BulkResult> fromJson(dynamic results) => results is List
      ? results.whereType<Map>().map((r) => BulkResult('${r['id']}', r['ok'] == true, error: r['error']?.toString(), detail: r['detail']?.toString())).toList()
      : <BulkResult>[];
}

class BulkAction {
  BulkAction({
    required this.name,
    required this.label,
    required this.icon,
    this.verb,
    this.danger = false,
    this.subtitle,
    this.applies,
    this.warn,
    this.detail,
    this.notes,
    this.before,
    this.runOne,
    this.runMany,
    this.chunk = 1,
  }) : assert(runOne != null || runMany != null);

  final String name, label;
  final IconData icon;
  final String? verb;
  final bool danger;
  final String? subtitle;
  /// null: it applies; else why the row is skipped
  final String? Function(String id)? applies;
  /// a risk worth a word in the confirmation
  final String? Function(String id)? warn;
  /// what changes for this row (shown in the list)
  final String? Function(String id)? detail;
  final List<String> Function(List<String> ids)? notes;
  /// asked before the confirmation (a number of replicas...); false: cancelled
  final Future<bool> Function(BuildContext context, List<String> ids)? before;
  /// one row; answers a short detail
  final Future<String?> Function(String id)? runOne;
  /// several rows in one call
  final Future<List<BulkResult>> Function(List<String> ids)? runMany;
  final int chunk;
}

/// Runs [action] on [ids] after one confirmation; [label] names a row. Returns true when something ran.
Future<bool> runBulk(BuildContext context, BulkAction action, List<String> ids, {required String Function(String id) label, String one = 'item', String many = 'items'}) async {
  if (ids.isEmpty) return false;
  if (action.before != null) {
    try {
      if (!await action.before!(context, ids)) return false;
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
      return false;
    }
  }
  if (!context.mounted) return false;
  final run = <String>[];
  final skipped = <(String, String)>[];
  for (final id in ids) {
    final why = action.applies?.call(id);
    if (why == null) {
      run.add(id);
    } else {
      skipped.add((id, why));
    }
  }
  final warns = [for (final id in run) if (action.warn?.call(id) case final w?) (id, w)];
  final notes = action.notes?.call(run) ?? const <String>[];
  final nx = Nx.of(context);
  final ok = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text('${action.label} ${run.length} ${run.length == 1 ? one : many}?'),
      content: SizedBox(
        width: 480,
        child: SingleChildScrollView(
          child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            if (action.subtitle != null) ...[Text(action.subtitle!), const Gap(8)],
            for (final n in notes) Padding(padding: const EdgeInsets.only(bottom: 6), child: Text(n, style: TextStyle(color: nx.text2, fontSize: 13))),
            if (run.isEmpty) Text('None of them applies.', style: TextStyle(color: nx.warn)),
            for (final id in run.take(60))
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 2),
                child: Text.rich(TextSpan(children: [
                  TextSpan(text: label(id), style: const TextStyle(fontWeight: FontWeight.w500)),
                  if (action.detail?.call(id) case final d?) TextSpan(text: '  $d', style: TextStyle(color: nx.muted, fontSize: 12)),
                ])),
              ),
            if (run.length > 60) Text('… and ${run.length - 60} more', style: TextStyle(color: nx.muted)),
            if (warns.isNotEmpty) ...[
              const Gap(8),
              for (final w in warns) Text('⚠ ${label(w.$1)}: ${w.$2}', style: TextStyle(color: nx.warn, fontSize: 13)),
            ],
            if (skipped.isNotEmpty) ...[
              const Gap(8),
              Text('Skipped (${skipped.length}):', style: TextStyle(color: nx.muted, fontWeight: FontWeight.w500)),
              for (final s in skipped.take(30)) Text('${label(s.$1)}: ${s.$2}', style: TextStyle(color: nx.muted, fontSize: 12.5)),
            ],
          ]),
        ),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
        FilledButton(
          style: action.danger ? FilledButton.styleFrom(backgroundColor: nx.bad) : null,
          onPressed: run.isEmpty ? null : () => Navigator.pop(ctx, true),
          child: Text(action.label),
        ),
      ],
    ),
  );
  if (ok != true || !context.mounted) return false;
  final progress = ValueNotifier<int>(0);
  final results = <BulkResult>[];
  showDialog<void>(
    context: context,
    barrierDismissible: false,
    builder: (ctx) => PopScope(
      canPop: false,
      child: AlertDialog(
        content: ValueListenableBuilder<int>(
          valueListenable: progress,
          builder: (_, n, _) => Row(children: [
            const SizedBox(width: 22, height: 22, child: CircularProgressIndicator(strokeWidth: 2.5)),
            const SizedBox(width: 16),
            Expanded(child: Text('${action.verb ?? action.label} $n of ${run.length}…')),
          ]),
        ),
      ),
    ),
  );
  try {
    if (action.runMany != null) {
      final size = action.chunk < 1 ? run.length : action.chunk;
      for (var i = 0; i < run.length; i += size) {
        final part = run.sublist(i, (i + size).clamp(0, run.length));
        try {
          results.addAll(await action.runMany!(part));
        } catch (e) {
          results.addAll(part.map((id) => BulkResult(id, false, error: '$e')));
        }
        progress.value = (i + size).clamp(0, run.length);
      }
    } else {
      for (final id in run) {
        try {
          final d = await action.runOne!(id);
          results.add(BulkResult(id, true, detail: d));
        } catch (e) {
          results.add(BulkResult(id, false, error: '$e'));
        }
        progress.value++;
      }
    }
  } finally {
    if (context.mounted) Navigator.of(context, rootNavigator: true).pop();
  }
  if (!context.mounted) return true;
  final failed = results.where((r) => !r.ok).toList();
  if (failed.isEmpty) {
    toast(context, '${action.label}: ${results.length} done');
  } else {
    await showDialog<void>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('${action.label}: ${results.length - failed.length} done, ${failed.length} failed'),
        content: SizedBox(
          width: 480,
          child: SingleChildScrollView(
            child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              for (final f in failed) Padding(padding: const EdgeInsets.symmetric(vertical: 3), child: Text('${label(f.id)}: ${f.error ?? 'failed'}', style: TextStyle(color: Nx.of(ctx).bad, fontSize: 13))),
            ]),
          ),
        ),
        actions: [FilledButton(onPressed: () => Navigator.pop(ctx), child: const Text('OK'))],
      ),
    );
  }
  return true;
}

/// The bar shown while rows are selected: the count, all / none, the actions, close.
class BulkBar extends StatelessWidget {
  const BulkBar({super.key, required this.count, required this.total, required this.onAll, required this.onNone, required this.onClose, required this.actions, this.onAction});
  final int count, total;
  final VoidCallback onAll, onNone, onClose;
  final List<BulkAction> actions;
  final void Function(BulkAction a)? onAction;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Material(
      color: nx.panel2,
      child: SafeArea(
        top: false,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(4, 4, 8, 4),
          child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 4, runSpacing: 2, children: [
            IconButton(icon: const Icon(Icons.close), tooltip: 'Stop selecting', onPressed: onClose),
            Text('$count of $total', style: const TextStyle(fontWeight: FontWeight.w600)),
            TextButton(onPressed: count == total ? onNone : onAll, child: Text(count == total ? 'None' : 'All')),
            for (final a in actions)
              TextButton.icon(
                onPressed: count == 0 ? null : () => onAction?.call(a),
                icon: Icon(a.icon, size: 18, color: a.danger && count > 0 ? nx.bad : null),
                label: Text(a.label, style: a.danger && count > 0 ? TextStyle(color: nx.bad) : null),
              ),
          ]),
        ),
      ),
    );
  }
}

/// A row's check box in selection mode (44 dp to touch).
class SelectBox extends StatelessWidget {
  const SelectBox({super.key, required this.value, required this.onChanged});
  final bool value;
  final ValueChanged<bool> onChanged;
  @override
  Widget build(BuildContext context) => SizedBox(width: 44, height: 44, child: Checkbox(value: value, onChanged: (v) => onChanged(v ?? false)));
}
