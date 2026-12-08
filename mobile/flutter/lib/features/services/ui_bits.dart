// Small widgets and dialogs the System menus share (Services, Cron Jobs, Firewall, Monitor).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';

/// A labelled drop-down that fills its width (no overflow on a narrow screen).
class Pick<T> extends StatelessWidget {
  const Pick({super.key, required this.value, required this.items, required this.onChanged, this.label, this.dense = true});
  final T? value;
  final List<(T, String)> items;
  final ValueChanged<T>? onChanged;
  final String? label;
  final bool dense;

  @override
  Widget build(BuildContext context) {
    // one item per value (a drop-down refuses two)
    final seen = <T>{};
    final list = [for (final i in items) if (seen.add(i.$1)) i];
    final has = seen.contains(value);
    return InputDecorator(
      decoration: InputDecoration(labelText: label, isDense: dense, contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4)),
      child: DropdownButtonHideUnderline(
        child: DropdownButton<T>(
          isExpanded: true,
          isDense: dense,
          value: has ? value : null,
          items: [for (final i in list) DropdownMenuItem<T>(value: i.$1, child: Text(i.$2, overflow: TextOverflow.ellipsis))],
          onChanged: onChanged == null ? null : (v) => v == null ? null : onChanged!(v),
        ),
      ),
    );
  }
}

/// A horizontal row of chips that scrolls on a narrow screen.
class ChipsRow extends StatelessWidget {
  const ChipsRow({super.key, required this.children, this.padding = const EdgeInsets.symmetric(horizontal: 12)});
  final List<Widget> children;
  final EdgeInsets padding;
  @override
  Widget build(BuildContext context) => SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        padding: padding,
        child: Row(children: [for (final c in children) Padding(padding: const EdgeInsets.only(right: 6), child: c)]),
      );
}

/// A short note (muted, with an icon), for the hints the web pages show above their tables.
class NoteBox extends StatelessWidget {
  const NoteBox(this.text, {super.key, this.icon = Icons.info_outline, this.color});
  final String text;
  final IconData icon;
  final Color? color;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = color ?? nx.text2;
    return Container(
      margin: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(10), border: Border.all(color: nx.line)),
      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Icon(icon, size: 16, color: c),
        const SizedBox(width: 8),
        Expanded(child: Text(text, style: TextStyle(fontSize: 12.5, color: c))),
      ]),
    );
  }
}

/// A coloured percentage bar (green, amber over 70, red over 90 unless [color] is given).
class MeterBar extends StatelessWidget {
  const MeterBar(this.pct, {super.key, this.color, this.height = 7});
  final double pct;
  final Color? color;
  final double height;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final v = pct.isNaN ? 0.0 : pct.clamp(0, 100) / 100;
    final c = color ?? (pct >= 90 ? nx.bad : pct >= 70 ? nx.warn : nx.good);
    return ClipRRect(
      borderRadius: BorderRadius.circular(height),
      child: SizedBox(
        height: height,
        child: Stack(fit: StackFit.expand, children: [
          ColoredBox(color: nx.line),
          FractionallySizedBox(alignment: Alignment.centerLeft, widthFactor: v.toDouble(), child: ColoredBox(color: c)),
        ]),
      ),
    );
  }
}

/// "label  [bar]  value" in one line; the label and value never push the bar off a small screen.
class MeterRow extends StatelessWidget {
  const MeterRow({super.key, required this.label, required this.pct, required this.value, this.labelWidth = 56, this.color});
  final String label, value;
  final double pct;
  final double labelWidth;
  final Color? color;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Row(children: [
        SizedBox(width: labelWidth, child: Text(label, style: TextStyle(fontSize: 12, color: nx.muted), overflow: TextOverflow.ellipsis)),
        Expanded(flex: 3, child: MeterBar(pct, color: color)),
        const SizedBox(width: 8),
        Flexible(flex: 4, child: Text(value, style: TextStyle(fontSize: 12, fontFamily: mono, color: nx.text), overflow: TextOverflow.ellipsis, textAlign: TextAlign.right)),
      ]),
    );
  }
}

/// Asks for a password (or any secret), with a message above; [check] may answer an error to show and ask again.
Future<String?> askSecret(BuildContext context, {required String title, String? message, String label = 'Password', Future<String?> Function(String value)? check}) {
  final c = TextEditingController();
  String? error;
  var busy = false;
  return showDialog<String>(
    context: context,
    builder: (ctx) => StatefulBuilder(builder: (ctx, set) {
      Future<void> ok() async {
        if (check == null) return Navigator.pop(ctx, c.text);
        set(() => busy = true);
        final e = await check(c.text);
        if (!ctx.mounted) return;
        if (e == null) {
          Navigator.pop(ctx, c.text);
        } else {
          set(() {
            error = e;
            busy = false;
          });
        }
      }

      return AlertDialog(
        title: Text(title),
        content: SingleChildScrollView(
          child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            if (message != null) ...[Text(message), const Gap(10)],
            TextField(controller: c, autofocus: true, obscureText: true, decoration: InputDecoration(labelText: label, errorText: error, errorMaxLines: 4), onSubmitted: (_) => ok()),
          ]),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          FilledButton(onPressed: busy ? null : ok, child: busy ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Text('OK')),
        ],
      );
    }),
  );
}

/// A dialog with buttons of its own: answers the value of the pressed one (null: cancelled).
Future<String?> choose(BuildContext context, {required String title, String? message, Widget? content, required List<(String value, String label, bool danger)> buttons}) {
  return showDialog<String>(
    context: context,
    builder: (ctx) {
      final nx = Nx.of(ctx);
      return AlertDialog(
        title: Text(title),
        content: SingleChildScrollView(child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [if (message != null) Text(message), ?content])),
        actionsOverflowDirection: VerticalDirection.down,
        actionsOverflowButtonSpacing: 4,
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
          for (final b in buttons)
            b.$3
                ? FilledButton(style: FilledButton.styleFrom(backgroundColor: nx.bad), onPressed: () => Navigator.pop(ctx, b.$1), child: Text(b.$2))
                : FilledButton.tonal(onPressed: () => Navigator.pop(ctx, b.$1), child: Text(b.$2)),
        ],
      );
    },
  );
}

/// A page of long texts (status, logs, command output), with Refresh when [load] is given.
class TextPage extends StatefulWidget {
  const TextPage({super.key, required this.title, required this.load, this.refresh = true});
  final String title;
  /// (heading, text) blocks
  final Future<List<(String, String)>> Function() load;
  final bool refresh;

  static Future<void> open(BuildContext context, String title, Future<List<(String, String)>> Function() load, {bool refresh = true}) =>
      Navigator.of(context).push(MaterialPageRoute(builder: (_) => TextPage(title: title, load: load, refresh: refresh)));

  /// Shows fixed text (no refresh).
  static Future<void> show(BuildContext context, String title, String text) => open(context, title, () async => [('', text)], refresh: false);

  @override
  State<TextPage> createState() => _TextPageState();
}

class _TextPageState extends State<TextPage> {
  final _key = GlobalKey<AsyncViewState<List<(String, String)>>>();
  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: widget.title,
      actions: [
        if (widget.refresh) PageAction(Icons.refresh, 'Refresh', () => _key.currentState?.reload(), primary: true),
      ],
      body: AsyncView<List<(String, String)>>(
        key: _key,
        load: widget.load,
        builder: (context, blocks, _) => ListView(
          padding: EdgeInsets.all(pagePadding(context)),
          children: [
            for (final b in blocks) ...[
              if (b.$1.isNotEmpty) Padding(padding: const EdgeInsets.fromLTRB(2, 6, 2, 6), child: Text(b.$1, style: const TextStyle(fontWeight: FontWeight.w600))),
              Row(children: [
                const Spacer(),
                TextButton.icon(onPressed: () => copyText(context, b.$2), icon: const Icon(Icons.copy, size: 16), label: const Text('Copy')),
              ]),
              MonoBlock(b.$2.isEmpty ? '(empty)' : b.$2),
              const Gap(12),
            ],
          ],
        ),
      ),
    );
  }
}

/// A timer that runs [tick] every [every] while [context]'s page is shown and the app is in the foreground.
class VisibleTicker {
  VisibleTicker(this.every, this.tick);
  final Duration every;
  final void Function() tick;
  Timer? _t;

  void start(BuildContext Function() context, bool Function() mounted) {
    _t?.cancel();
    _t = Timer.periodic(every, (_) {
      if (!mounted()) return;
      final c = context();
      if (AppState.instance.foreground && TickerMode.valuesOf(c).enabled) tick();
    });
  }

  void stop() {
    _t?.cancel();
    _t = null;
  }
}

/// A list header with a count ("12 services").
String plural(int n, String one, [String? many]) => '$n ${n == 1 ? one : (many ?? '${one}s')}';

/// Seconds as "3d 4h", "2h 5m", "7m".
String uptimeText(num? s) {
  if (s == null || s <= 0) return '–';
  final d = s ~/ 86400, h = (s % 86400) ~/ 3600, m = (s % 3600) ~/ 60;
  return d > 0 ? '${d}d ${h}h' : (h > 0 ? '${h}h ${m}m' : '${m}m');
}

String pctText(dynamic v) => v is num ? '${v.round()}%' : '–';

/// Bytes per second.
String rateText(dynamic v) => '${humanBytes(v is num ? (v < 0 ? 0 : v) : 0)}/s';

/// A time in ms as "2026-12-01 14:05" (the phone's clock).
String stamp(dynamic ms) {
  if (ms is! num) return '';
  final d = DateTime.fromMillisecondsSinceEpoch(ms.toInt());
  String p(int n) => n.toString().padLeft(2, '0');
  return '${d.year}-${p(d.month)}-${p(d.day)} ${p(d.hour)}:${p(d.minute)}';
}
