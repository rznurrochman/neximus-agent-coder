// Small pieces shared by the Quality and Tools menus: times, the state marks of runs, a filter bar that stacks on a
// phone, a small pill.
import 'package:flutter/material.dart';

import '../../core/theme.dart';

/// Milliseconds since 1970 as "2026-12-01 14:05".
String fmtTime(Object? ms) {
  if (ms is! num || ms <= 0) return '';
  final d = DateTime.fromMillisecondsSinceEpoch(ms.toInt()).toLocal();
  String two(int n) => n.toString().padLeft(2, '0');
  return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
}

/// The icon and colour of a run / job / step state of GitHub Actions (success, failure, in_progress…).
(IconData, Color) runStateMark(BuildContext context, String state) {
  final nx = Nx.of(context);
  switch (state) {
    case 'success':
      return (Icons.check_circle, nx.good);
    case 'failure':
    case 'timed_out':
    case 'startup_failure':
      return (Icons.cancel, nx.bad);
    case 'cancelled':
      return (Icons.block, nx.muted);
    case 'skipped':
    case 'neutral':
      return (Icons.remove_circle_outline, nx.muted);
    case 'in_progress':
      return (Icons.autorenew, nx.warn);
    case 'queued':
    case 'waiting':
    case 'pending':
      return (Icons.schedule, nx.muted);
    default:
      return (Icons.circle_outlined, nx.muted);
  }
}

/// A coloured pill (a severity, a kind, a mark).
class Pill extends StatelessWidget {
  const Pill(this.label, {super.key, required this.color, this.icon});
  final String label;
  final Color color;
  final IconData? icon;
  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(color: color.withValues(alpha: 0.14), borderRadius: BorderRadius.circular(20), border: Border.all(color: color.withValues(alpha: 0.45))),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        if (icon != null) ...[Icon(icon, size: 12, color: color), const SizedBox(width: 4)],
        Flexible(child: Text(label, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 11.5, color: color, fontWeight: FontWeight.w500))),
      ]),
    );
  }
}

/// Two or more filter fields: side by side when there is room, stacked on a narrow phone.
class FilterRow extends StatelessWidget {
  const FilterRow({super.key, required this.children, this.breakAt = 520, this.padding = const EdgeInsets.fromLTRB(12, 6, 12, 6)});
  final List<Widget> children;
  final double breakAt;
  final EdgeInsets padding;
  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: padding,
      child: LayoutBuilder(builder: (context, c) {
        if (c.maxWidth < breakAt) {
          return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            for (var i = 0; i < children.length; i++) ...[if (i > 0) const SizedBox(height: 8), children[i]],
          ]);
        }
        return Row(crossAxisAlignment: CrossAxisAlignment.center, children: [
          for (var i = 0; i < children.length; i++) ...[if (i > 0) const SizedBox(width: 10), Expanded(child: children[i])],
        ]);
      }),
    );
  }
}

/// A small bold heading inside a list.
class ListHeading extends StatelessWidget {
  const ListHeading(this.text, {super.key, this.trailing});
  final String text;
  final Widget? trailing;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 14, 8, 4),
      child: Row(children: [
        Expanded(child: Text(text, style: TextStyle(fontWeight: FontWeight.w600, color: nx.text2, fontSize: 13.5))),
        ?trailing,
      ]),
    );
  }
}
