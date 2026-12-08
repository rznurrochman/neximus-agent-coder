// Every screen fits every size: small phones (320 dp), phones, foldables, tablets, landscape. Use these instead of
// fixed widths:
// - `Breakpoint.of(context)`: compact (< 600 dp), medium (600–1023), expanded (≥ 1024): from the space the widget
//   has (its LayoutBuilder), not only the screen.
// - `ListDetail`: a list that opens a detail; side by side from medium, a pushed page on compact.
// - `AdaptiveGrid`: cards in as many columns as fit (min width per card).
// - `MaxWidth`: content centred, never wider than readable (forms, text).
// - `Gap`, `Pad`: the spacing scale (bigger on wide screens).
// Never: a fixed width over 320, a Row that cannot wrap (use Wrap / OverflowBar), text without overflow handling.
import 'package:flutter/material.dart';

enum Breakpoint {
  compact,
  medium,
  expanded;

  static Breakpoint forWidth(double w) => w < 600 ? compact : (w < 1024 ? medium : expanded);
  static Breakpoint of(BuildContext context) => forWidth(MediaQuery.sizeOf(context).width);

  bool get isCompact => this == compact;
  bool get isWide => this != compact;
}

/// Builds with the breakpoint of the space given to it.
class Responsive extends StatelessWidget {
  const Responsive({super.key, required this.builder});
  final Widget Function(BuildContext context, Breakpoint bp, BoxConstraints c) builder;
  @override
  Widget build(BuildContext context) =>
      LayoutBuilder(builder: (context, c) => builder(context, Breakpoint.forWidth(c.maxWidth), c));
}

/// The page padding for a width: 12 on phones, 20 on tablets, 28 on large screens.
double pagePadding(BuildContext context) => switch (Breakpoint.of(context)) {
      Breakpoint.compact => 12,
      Breakpoint.medium => 20,
      Breakpoint.expanded => 28,
    };

/// Content no wider than [max], centred.
class MaxWidth extends StatelessWidget {
  const MaxWidth({super.key, this.max = 860, required this.child});
  final double max;
  final Widget child;
  @override
  Widget build(BuildContext context) =>
      Align(alignment: Alignment.topCenter, child: ConstrainedBox(constraints: BoxConstraints(maxWidth: max), child: child));
}

/// Cards in columns: as many as fit with at least [minItemWidth] each (1 on a small phone).
class AdaptiveGrid extends StatelessWidget {
  const AdaptiveGrid({super.key, required this.children, this.minItemWidth = 340, this.spacing = 10, this.padding});
  final List<Widget> children;
  final double minItemWidth, spacing;
  final EdgeInsets? padding;

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(builder: (context, c) {
      final pad = padding ?? EdgeInsets.all(pagePadding(context));
      final width = c.maxWidth - pad.horizontal;
      final cols = (width / minItemWidth).floor().clamp(1, 6);
      final itemWidth = (width - spacing * (cols - 1)) / cols;
      return Padding(
        padding: pad,
        child: Wrap(
          spacing: spacing,
          runSpacing: spacing,
          children: [for (final ch in children) SizedBox(width: itemWidth, child: ch)],
        ),
      );
    });
  }
}

/// A sliver version of AdaptiveGrid for long lists (lazily built).
SliverGrid adaptiveSliverGrid(BuildContext context,
    {required int count, required IndexedWidgetBuilder builder, double minItemWidth = 340, double mainAxisExtent = 150}) {
  return SliverGrid(
    gridDelegate: SliverGridDelegateWithMaxCrossAxisExtent(
      maxCrossAxisExtent: minItemWidth * 1.6,
      mainAxisExtent: mainAxisExtent,
      crossAxisSpacing: 10,
      mainAxisSpacing: 10,
    ),
    delegate: SliverChildBuilderDelegate(builder, childCount: count),
  );
}

/// A list and the detail of the selected item: two panes from medium width (the list [listWidth] wide), on a phone
/// the list alone and the detail pushed as a page (Back returns to the list).
class ListDetail<T> extends StatefulWidget {
  const ListDetail({
    super.key,
    required this.list,
    required this.detail,
    required this.selected,
    this.empty,
    this.listWidth = 360,
    this.detailTitle,
  });

  /// the list; it calls `ListDetail.open(context, item)` (or the `open` it is given) when an item is tapped
  final Widget Function(BuildContext context, void Function(T item) open) list;
  final Widget Function(BuildContext context, T item) detail;
  /// the item shown at the start (wide screens), may be null
  final T? selected;
  final Widget? empty;
  final double listWidth;
  /// the title of the pushed detail page on a phone
  final String Function(T item)? detailTitle;

  @override
  State<ListDetail<T>> createState() => _ListDetailState<T>();
}

class _ListDetailState<T> extends State<ListDetail<T>> {
  T? _item;

  @override
  void initState() {
    super.initState();
    _item = widget.selected;
  }

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(builder: (context, c) {
      final wide = c.maxWidth >= 720;
      void open(T item) {
        if (wide) {
          setState(() => _item = item);
        } else {
          Navigator.of(context).push(MaterialPageRoute(
            builder: (ctx) => Scaffold(
              appBar: AppBar(title: Text(widget.detailTitle?.call(item) ?? '')),
              body: SafeArea(top: false, child: widget.detail(ctx, item)),
            ),
          ));
        }
      }

      final list = widget.list(context, open);
      if (!wide) return list;
      final item = _item;
      return Row(children: [
        SizedBox(width: c.maxWidth >= 1100 ? widget.listWidth + 60 : widget.listWidth, child: list),
        const VerticalDivider(width: 1),
        Expanded(
          child: item == null
              ? (widget.empty ?? const Center(child: Text('Select an item')))
              : KeyedSubtree(key: ValueKey(item), child: widget.detail(context, item)),
        ),
      ]);
    });
  }
}

/// Spacing.
class Gap extends StatelessWidget {
  const Gap([this.size = 10, this.horizontal = false]) : super(key: null);
  const Gap.h([this.size = 10]) : horizontal = true, super(key: null);
  final double size;
  final bool horizontal;
  @override
  Widget build(BuildContext context) => SizedBox(width: horizontal ? size : 0, height: horizontal ? 0 : size);
}
