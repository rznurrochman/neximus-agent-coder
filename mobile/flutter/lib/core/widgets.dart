// The building blocks every menu uses, so that all screens look and behave alike.
import 'dart:async';
import 'dart:math' show max;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../offline/offline.dart';
import 'api.dart';
import 'app_state.dart';
import 'responsive.dart';
import 'theme.dart';

/// The API of the paired server (only used under the paired shell, where it exists).
Api apiOf(BuildContext context) => AppState.read(context).api!;

// ---------------------------------------------------------------- page

/// An action of a page's app bar: shown as an icon button while there is room, in the ⋮ menu otherwise.
class PageAction {
  const PageAction(this.icon, this.label, this.onPressed, {this.primary = false});
  final IconData icon;
  final String label;
  final VoidCallback? onPressed;
  /// kept visible first (the others go to the menu first)
  final bool primary;
}

/// The scaffold of a menu page: a title, actions that fold into a ⋮ menu on a narrow screen, optional tabs (scrollable
/// on a phone), an optional floating action, the body inside the safe area.
class NxPage extends StatelessWidget {
  const NxPage({
    super.key,
    required this.title,
    required this.body,
    this.actions = const [],
    this.tabs,
    this.fab,
    this.subtitle,
    this.bottom,
  });

  final String title;
  final String? subtitle;
  final Widget body;
  final List<PageAction> actions;
  /// with tabs, `body` should be a TabBarView (the page provides the DefaultTabController)
  final List<Tab>? tabs;
  final Widget? fab;
  final PreferredSizeWidget? bottom;

  @override
  Widget build(BuildContext context) {
    final width = MediaQuery.sizeOf(context).width;
    // room for icon buttons: about one per 56 dp beyond the title's 200
    final room = ((width - 200) / 52).floor().clamp(1, 8);
    final sorted = [...actions.where((a) => a.primary), ...actions.where((a) => !a.primary)];
    final shown = sorted.length <= room ? sorted : sorted.take(room - 1).toList();
    final folded = sorted.length <= room ? <PageAction>[] : sorted.skip(room - 1).toList();
    final canPop = Navigator.of(context).canPop();
    final scaffold = Scaffold(
      appBar: AppBar(
        automaticallyImplyLeading: canPop,
        title: subtitle == null
            ? Text(title, overflow: TextOverflow.ellipsis)
            : Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(title, overflow: TextOverflow.ellipsis),
                Text(subtitle!, style: TextStyle(fontSize: 12, color: Nx.of(context).muted, fontFamily: 'Inter'), overflow: TextOverflow.ellipsis),
              ]),
        actions: [
          for (final a in shown) IconButton(icon: Icon(a.icon), tooltip: a.label, onPressed: a.onPressed),
          if (folded.isNotEmpty)
            PopupMenuButton<int>(
              tooltip: 'More',
              onSelected: (i) => folded[i].onPressed?.call(),
              itemBuilder: (_) => [
                for (var i = 0; i < folded.length; i++)
                  PopupMenuItem(value: i, enabled: folded[i].onPressed != null, child: ListTile(leading: Icon(folded[i].icon), title: Text(folded[i].label), dense: true, contentPadding: EdgeInsets.zero)),
              ],
            ),
          const SizedBox(width: 4),
        ],
        bottom: tabs != null ? TabBar(tabs: tabs!, isScrollable: width < 600 || tabs!.length > 4, tabAlignment: (width < 600 || tabs!.length > 4) ? TabAlignment.start : null) : bottom,
      ),
      floatingActionButton: fab,
      body: SafeArea(
        top: false,
        // (with a floating button: scroll views keep room under their last item, so it is not covered)
        child: fab == null
            ? body
            : Builder(builder: (context) {
                final mq = MediaQuery.of(context);
                return MediaQuery(data: mq.copyWith(padding: mq.padding.copyWith(bottom: mq.padding.bottom + 76)), child: body);
              }),
      ),
    );
    return tabs == null ? scaffold : DefaultTabController(length: tabs!.length, child: scaffold);
  }
}

// ---------------------------------------------------------------- loading

/// Loads with [load] and shows [builder]'s view of the result; a spinner first, an error with Retry, pull to
/// refresh (when the child scrolls). `key` change or `reload()` loads again.
/// The name of the menu a page is in (the shell puts it around each menu), for "Loading Docker…".
class MenuName extends InheritedWidget {
  const MenuName({super.key, required this.name, required super.child});
  final String name;
  static String? of(BuildContext context) => context.getInheritedWidgetOfExactType<MenuName>()?.name;
  @override
  bool updateShouldNotify(MenuName old) => old.name != name;
}

/// Data not there yet: a spinner and what is loading ("Loading Docker…"); after a while, that the link is slow.
/// In a small box (a list row, a button) only the spinner.
class LoadingView extends StatefulWidget {
  const LoadingView({super.key, this.label});
  /// what is loading (default: the menu's name)
  final String? label;
  @override
  State<LoadingView> createState() => _LoadingViewState();
}

class _LoadingViewState extends State<LoadingView> {
  Timer? _slowTimer;
  bool _slow = false;

  @override
  void initState() {
    super.initState();
    _slowTimer = Timer(const Duration(seconds: 6), () {
      if (mounted) setState(() => _slow = true);
    });
  }

  @override
  void dispose() {
    _slowTimer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final what = widget.label ?? MenuName.of(context);
    return LayoutBuilder(builder: (context, c) {
      final small = c.maxHeight < 140 || c.maxWidth < 160;
      if (small) return const Center(child: SizedBox(width: 24, height: 24, child: CircularProgressIndicator(strokeWidth: 2.5)));
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            const SizedBox(width: 36, height: 36, child: CircularProgressIndicator(strokeWidth: 3)),
            const Gap(16),
            Text(what == null || what.isEmpty ? 'Loading…' : 'Loading $what…', textAlign: TextAlign.center, style: TextStyle(color: nx.text2)),
            AnimatedOpacity(
              opacity: _slow ? 1 : 0,
              duration: const Duration(milliseconds: 300),
              child: Padding(
                padding: const EdgeInsets.only(top: 6),
                child: Text('The server is taking a while (a slow link?)', textAlign: TextAlign.center, style: TextStyle(color: nx.muted, fontSize: 12.5)),
              ),
            ),
          ]),
        ),
      );
    });
  }
}

/// A thin bar along the top of [child] while [busy] (reloading data that is already shown).
class RefreshingBar extends StatelessWidget {
  const RefreshingBar({super.key, required this.busy, required this.child});
  final bool busy;
  final Widget child;
  @override
  Widget build(BuildContext context) => Stack(children: [
        child,
        if (busy) const Positioned(top: 0, left: 0, right: 0, child: LinearProgressIndicator(minHeight: 2)),
      ]);
}

class AsyncView<T> extends StatefulWidget {
  const AsyncView({super.key, required this.load, required this.builder, this.empty, this.isEmpty, this.poll});
  final Future<T> Function() load;
  final Widget Function(BuildContext context, T data, Future<void> Function() reload) builder;
  /// shown when isEmpty(data)
  final Widget? empty;
  final bool Function(T data)? isEmpty;
  /// load again every [poll] while shown and the app is in the foreground
  final Duration? poll;

  @override
  State<AsyncView<T>> createState() => AsyncViewState<T>();
}

class AsyncViewState<T> extends State<AsyncView<T>> {
  T? _data;
  Object? _error;
  bool _loading = true;
  // (a reload of data already shown: a thin bar at the top, the data stays)
  bool _refreshing = false;
  Timer? _timer;
  bool _wasOffline = Offline.instance.offline;

  @override
  void initState() {
    super.initState();
    reload();
    // back online: what was shown from the phone's copy is loaded again from the server
    Offline.instance.addListener(_onOffline);
    if (widget.poll != null) {
      _timer = Timer.periodic(widget.poll!, (_) {
        if (mounted && AppState.instance.foreground && TickerMode.valuesOf(context).enabled) reload(quiet: true);
      });
    }
  }

  @override
  void dispose() {
    _timer?.cancel();
    Offline.instance.removeListener(_onOffline);
    super.dispose();
  }

  void _onOffline() {
    final off = Offline.instance.offline;
    if (_wasOffline && !off && mounted) reload(quiet: true);
    _wasOffline = off;
  }

  Future<void> reload({bool quiet = false}) async {
    if (!quiet && mounted) {
      setState(() {
        _loading = _data == null;
        _refreshing = _data != null;
      });
    }
    try {
      final d = await widget.load();
      if (!mounted) return;
      setState(() {
        _data = d;
        _error = null;
        _loading = false;
        _refreshing = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        if (!quiet || _data == null) _error = e;
        _loading = false;
        _refreshing = false;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    if (_loading && _data == null) return const LoadingView();
    if (_error != null && _data == null) return ErrorView(error: _error!, onRetry: reload);
    final data = _data as T;
    if (widget.isEmpty?.call(data) == true && widget.empty != null) {
      return RefreshingBar(busy: _refreshing, child: RefreshIndicator(onRefresh: () => reload(quiet: true), child: ListView(children: [const Gap(60), widget.empty!])));
    }
    // (pull to refresh has its own spinner: no bar then)
    return RefreshingBar(busy: _refreshing, child: RefreshIndicator(onRefresh: () => reload(quiet: true), child: widget.builder(context, data, reload)));
  }
}

class ErrorView extends StatelessWidget {
  const ErrorView({super.key, required this.error, this.onRetry});
  final Object error;
  final VoidCallback? onRetry;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Column(mainAxisSize: MainAxisSize.min, children: [
          Icon(error is ApiError && (error as ApiError).offline ? Icons.cloud_off : Icons.error_outline, size: 40, color: nx.bad),
          const Gap(12),
          Text('$error', textAlign: TextAlign.center, style: TextStyle(color: nx.text2)),
          if (onRetry != null) ...[const Gap(16), FilledButton.tonal(onPressed: onRetry, child: const Text('Retry'))],
        ]),
      ),
    );
  }
}

class EmptyState extends StatelessWidget {
  const EmptyState({super.key, required this.icon, required this.title, this.message, this.action});
  final IconData icon;
  final String title;
  final String? message;
  final Widget? action;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Column(mainAxisSize: MainAxisSize.min, children: [
          Icon(icon, size: 44, color: nx.muted),
          const Gap(12),
          Text(title, style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w500), textAlign: TextAlign.center),
          if (message != null) ...[const Gap(6), Text(message!, textAlign: TextAlign.center, style: TextStyle(color: nx.text2))],
          if (action != null) ...[const Gap(16), action!],
        ]),
      ),
    );
  }
}

// ---------------------------------------------------------------- pieces

/// A small coloured label: state (running, stopped, error...).
class StatusChip extends StatelessWidget {
  const StatusChip(this.label, {super.key, this.color, this.icon});
  final String label;
  final Color? color;
  final IconData? icon;

  /// A colour for common state words.
  static Color colorFor(BuildContext context, String state) {
    final nx = Nx.of(context);
    final s = state.toLowerCase();
    if (RegExp(r'run|up|active|online|ok|healthy|connected|enabled|success|done|open').hasMatch(s)) return nx.good;
    if (RegExp(r'err|fail|dead|exit|bad|denied|crash|unhealthy|offline').hasMatch(s)) return nx.bad;
    if (RegExp(r'wait|pend|start|stop|paus|warn|restart|creat|busy|turn').hasMatch(s)) return nx.warn;
    return nx.muted;
  }

  @override
  Widget build(BuildContext context) {
    final c = color ?? colorFor(context, label);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(color: c.withValues(alpha: 0.14), borderRadius: BorderRadius.circular(20), border: Border.all(color: c.withValues(alpha: 0.4))),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        if (icon != null) ...[Icon(icon, size: 12, color: c), const SizedBox(width: 4)],
        Flexible(child: Text(label, style: TextStyle(fontSize: 11.5, color: c, fontWeight: FontWeight.w500), overflow: TextOverflow.ellipsis)),
      ]),
    );
  }
}

/// A titled card section.
class Section extends StatelessWidget {
  const Section({super.key, this.title, this.trailing, required this.children, this.padding = const EdgeInsets.fromLTRB(14, 12, 14, 14)});
  final String? title;
  final Widget? trailing;
  final List<Widget> children;
  final EdgeInsets padding;
  @override
  Widget build(BuildContext context) {
    return Card(
      child: Padding(
        padding: padding,
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          if (title != null || trailing != null)
            Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: Row(children: [
                if (title != null) Expanded(child: Text(title!, style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600))),
                ?trailing,
              ]),
            ),
          ...children,
        ]),
      ),
    );
  }
}

/// "Label   value" on one line when there is room, stacked otherwise; long values wrap, mono optional, copyable.
class KV extends StatelessWidget {
  const KV(this.label, this.value, {super.key, this.mono = false, this.copy = false});
  final String label, value;
  final bool mono, copy;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final v = SelectableText(value, style: TextStyle(fontFamily: mono ? 'JetBrainsMono' : null, fontSize: mono ? 12.5 : 14, color: nx.text));
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: LayoutBuilder(builder: (context, c) {
        final label0 = Text(label, style: TextStyle(color: nx.muted, fontSize: 13));
        final copyBtn = copy
            ? IconButton(icon: const Icon(Icons.copy, size: 16), visualDensity: VisualDensity.compact, tooltip: 'Copy', onPressed: () => copyText(context, value))
            : null;
        if (c.maxWidth < 360) {
          return Column(crossAxisAlignment: CrossAxisAlignment.start, children: [label0, Row(children: [Expanded(child: v), ?copyBtn])]);
        }
        return Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          SizedBox(width: 130, child: label0),
          Expanded(child: v),
          ?copyBtn,
        ]);
      }),
    );
  }
}

/// A search box for the top of lists.
class SearchField extends StatelessWidget {
  const SearchField({super.key, required this.onChanged, this.hint = 'Search', this.controller});
  final ValueChanged<String> onChanged;
  final String hint;
  final TextEditingController? controller;
  @override
  Widget build(BuildContext context) => TextField(
        controller: controller,
        onChanged: onChanged,
        decoration: InputDecoration(prefixIcon: const Icon(Icons.search, size: 20), hintText: hint),
      );
}

/// Monospace text block (logs, output), scrollable both ways, selectable.
class MonoBlock extends StatelessWidget {
  const MonoBlock(this.text, {super.key, this.maxHeight});
  final String text;
  final double? maxHeight;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final body = SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      child: SelectableText(text, style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 12, color: nx.text, height: 1.35)),
    );
    return Container(
      constraints: maxHeight == null ? null : BoxConstraints(maxHeight: maxHeight!),
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
      child: maxHeight == null ? body : SingleChildScrollView(child: body),
    );
  }
}

// ---------------------------------------------------------------- feedback

void toast(BuildContext context, String text, {bool error = false}) {
  final m = ScaffoldMessenger.maybeOf(context);
  m?.hideCurrentSnackBar();
  m?.showSnackBar(SnackBar(content: Text(text), backgroundColor: error ? Nx.of(context).bad : null));
}

void copyText(BuildContext context, String text) {
  Clipboard.setData(ClipboardData(text: text));
  toast(context, 'Copied');
}

/// Runs [action] (a server call), shows its error as a message, and [done] (a toast) when it worked. Returns the result.
Future<T?> run<T>(BuildContext context, Future<T> Function() action, {String? done}) async {
  try {
    final r = await action();
    if (done != null && context.mounted) toast(context, done);
    return r;
  } catch (e) {
    if (context.mounted) toast(context, '$e', error: true);
    return null;
  }
}

Future<bool> confirm(BuildContext context, String title, {String? message, String ok = 'OK', bool danger = false}) async {
  final r = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(title),
      content: message == null ? null : Text(message),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
        FilledButton(
          style: danger ? FilledButton.styleFrom(backgroundColor: Nx.of(ctx).bad) : null,
          onPressed: () => Navigator.pop(ctx, true),
          child: Text(ok),
        ),
      ],
    ),
  );
  return r == true;
}

/// Asks for one line of text.
Future<String?> prompt(BuildContext context, String title, {String initial = '', String? hint, String ok = 'OK', bool obscure = false, bool multiline = false}) {
  final c = TextEditingController(text: initial);
  return showDialog<String>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(title),
      content: TextField(
        controller: c,
        autofocus: true,
        obscureText: obscure,
        maxLines: multiline ? 6 : 1,
        minLines: 1,
        decoration: InputDecoration(hintText: hint),
        onSubmitted: multiline ? null : (v) => Navigator.pop(ctx, v),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
        FilledButton(onPressed: () => Navigator.pop(ctx, c.text), child: Text(ok)),
      ],
    ),
  );
}

/// A form in a bottom sheet on a phone, a dialog on a wide screen; scrolls, keeps above the keyboard.
Future<T?> showForm<T>(BuildContext context, {required String title, required Widget Function(BuildContext ctx) builder}) {
  if (Breakpoint.of(context).isWide) {
    return showDialog<T>(
      context: context,
      builder: (ctx) => Dialog(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 560, maxHeight: 720),
          child: Padding(
            padding: const EdgeInsets.all(20),
            child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Text(title, style: Theme.of(ctx).textTheme.titleLarge),
              const Gap(12),
              Flexible(child: SingleChildScrollView(child: builder(ctx))),
            ]),
          ),
        ),
      ),
    );
  }
  return showModalBottomSheet<T>(
    context: context,
    isScrollControlled: true,
    useSafeArea: true,
    showDragHandle: true,
    builder: (ctx) => Padding(
      // (above the keyboard, else above Android's navigation bar: useSafeArea keeps only the top clear)
      padding: EdgeInsets.fromLTRB(16, 0, 16, 16 + max(MediaQuery.viewInsetsOf(ctx).bottom, MediaQuery.viewPaddingOf(ctx).bottom)),
      child: SingleChildScrollView(
        child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text(title, style: Theme.of(ctx).textTheme.titleLarge),
          const Gap(12),
          builder(ctx),
        ]),
      ),
    ),
  );
}

/// Actions of an item (long press / ⋮): a bottom sheet of choices.
Future<void> showActions(BuildContext context, {String? title, required List<PageAction> actions}) {
  return showModalBottomSheet(
    context: context,
    useSafeArea: true,
    showDragHandle: true,
    builder: (ctx) => SafeArea(
      child: ListView(shrinkWrap: true, children: [
        ?(title == null ? null : Padding(padding: const EdgeInsets.fromLTRB(20, 0, 20, 8), child: Text(title, style: Theme.of(ctx).textTheme.titleMedium, overflow: TextOverflow.ellipsis))),
        for (final a in actions)
          ListTile(
            leading: Icon(a.icon, color: a.primary ? Nx.of(ctx).bad : null),
            title: Text(a.label, style: a.primary ? TextStyle(color: Nx.of(ctx).bad) : null),
            enabled: a.onPressed != null,
            onTap: () {
              Navigator.pop(ctx);
              a.onPressed?.call();
            },
          ),
      ]),
    ),
  );
}

/// Bytes as "1.2 MB".
String humanBytes(num? n) {
  if (n == null) return '';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  var v = n.toDouble();
  var i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return i == 0 ? '${v.toInt()} B' : '${v.toStringAsFixed(v < 10 ? 1 : 0)} ${units[i]}';
}

/// A time (ms or s since 1970, or ISO text) as "3 min ago".
String ago(Object? t) {
  DateTime? d;
  if (t is num) {
    d = DateTime.fromMillisecondsSinceEpoch(t > 1e12 ? t.toInt() : (t * 1000).toInt());
  } else if (t is String && t.isNotEmpty) {
    d = DateTime.tryParse(t);
  }
  if (d == null) return '';
  final s = DateTime.now().difference(d).inSeconds;
  if (s < 0) return 'just now';
  if (s < 60) return '${s}s ago';
  if (s < 3600) return '${s ~/ 60} min ago';
  if (s < 86400) return '${s ~/ 3600} h ago';
  return '${s ~/ 86400} d ago';
}
