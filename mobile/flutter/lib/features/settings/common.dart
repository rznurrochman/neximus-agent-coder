// Pieces the Settings tabs share.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';

/// A tab's scrolling column: sections one under the other, never wider than readable, the page padding of the width.
class SettingsList extends StatelessWidget {
  const SettingsList({super.key, required this.children, this.controller});
  final List<Widget> children;
  final ScrollController? controller;
  @override
  Widget build(BuildContext context) {
    final pad = pagePadding(context);
    return ListView(
      controller: controller,
      // (pull to refresh works even when the content is short)
      physics: const AlwaysScrollableScrollPhysics(),
      padding: EdgeInsets.fromLTRB(pad, pad, pad, pad + 24),
      children: [
        for (var i = 0; i < children.length; i++) ...[
          if (i > 0) const Gap(12),
          MaxWidth(max: 820, child: children[i]),
        ],
      ],
    );
  }
}

/// A muted explanation under a section's title.
class Hint extends StatelessWidget {
  const Hint(this.text, {super.key, this.color});
  final String text;
  final Color? color;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(bottom: 6),
        child: Text(text, style: TextStyle(color: color ?? Nx.of(context).text2, fontSize: 13)),
      );
}

/// A row of buttons that wraps on a narrow screen.
class Buttons extends StatelessWidget {
  const Buttons(this.children, {super.key, this.end = false});
  final List<Widget> children;
  final bool end;
  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(top: 8),
        child: Wrap(alignment: end ? WrapAlignment.end : WrapAlignment.start, spacing: 8, runSpacing: 8, children: children),
      );
}

/// A small inline message (an error, a warning) with an icon.
class Notice extends StatelessWidget {
  const Notice(this.text, {super.key, this.warn = false, this.icon});
  final String text;
  final bool warn;
  final IconData? icon;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = warn ? nx.warn : nx.bad;
    return Container(
      margin: const EdgeInsets.symmetric(vertical: 6),
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(color: c.withValues(alpha: 0.10), borderRadius: BorderRadius.circular(8), border: Border.all(color: c.withValues(alpha: 0.35))),
      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Icon(icon ?? (warn ? Icons.warning_amber_rounded : Icons.error_outline), size: 18, color: c),
        const SizedBox(width: 8),
        Expanded(child: Text(text, style: TextStyle(color: nx.text, fontSize: 13))),
      ]),
    );
  }
}

/// A date (ms or s since 1970, or ISO text) as "2026-12-01 10:24".
String when(Object? v) {
  DateTime? d;
  if (v is num && v > 0) d = DateTime.fromMillisecondsSinceEpoch(v > 1e12 ? v.toInt() : (v * 1000).toInt());
  if (v is String && v.isNotEmpty) d = DateTime.tryParse(v)?.toLocal();
  if (d == null) return '';
  String two(int n) => n.toString().padLeft(2, '0');
  return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
}

/// "1 agent", "2 agents".
String plural(num n, String word) => '$n $word${n == 1 ? '' : 's'}';

/// A JSON map (or an empty one).
Map<String, dynamic> asMap(Object? v) => v is Map ? v.map((k, v) => MapEntry('$k', v)) : <String, dynamic>{};

/// A JSON list (or an empty one).
List<dynamic> asList(Object? v) => v is List ? v : const [];
