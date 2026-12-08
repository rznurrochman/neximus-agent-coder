// A cheap live line chart (fl_chart): a few series over a time window, no animation, no touch, the top value as a
// label; repainted only when its data changes and it is on screen (RepaintBoundary).
import 'package:fl_chart/fl_chart.dart';
import 'package:flutter/material.dart';

import '../../core/theme.dart';

class ChartSeries {
  const ChartSeries(this.label, this.color, this.points);
  final String label;
  final Color color;
  /// (ms since 1970, value or null for a gap)
  final List<(int, double?)> points;
}

class MiniChart extends StatelessWidget {
  const MiniChart({super.key, required this.series, this.max, this.from, this.to, this.height = 110, this.format, this.legend = true});
  final List<ChartSeries> series;
  /// a fixed top (null: from the data)
  final double? max;
  final int? from, to;
  final double height;
  final String Function(double v)? format;
  final bool legend;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final all = series.expand((s) => s.points).toList();
    final now = DateTime.now().millisecondsSinceEpoch;
    final t1 = (to ?? (all.isEmpty ? now : all.map((p) => p.$1).reduce((a, b) => a > b ? a : b))).toDouble();
    final t0 = (from ?? (all.isEmpty ? now - 60000 : all.map((p) => p.$1).reduce((a, b) => a < b ? a : b))).toDouble();
    var top = max;
    if (top == null) {
      var m = 1.0;
      for (final p in all) {
        if (p.$2 != null && p.$2! > m) m = p.$2!;
      }
      top = m * 1.15;
    }
    final bars = [
      for (final s in series)
        LineChartBarData(
          spots: [for (final p in s.points) if (p.$1 >= t0) p.$2 == null ? FlSpot.nullSpot : FlSpot(p.$1.toDouble(), p.$2!.clamp(0, top))],
          color: s.color,
          barWidth: 1.6,
          isCurved: false,
          dotData: const FlDotData(show: false),
          belowBarData: BarAreaData(
            show: true,
            gradient: LinearGradient(begin: Alignment.topCenter, end: Alignment.bottomCenter, colors: [s.color.withValues(alpha: 0.30), s.color.withValues(alpha: 0.02)]),
          ),
        ),
    ];
    final chart = LineChart(
      LineChartData(
        lineBarsData: bars.where((b) => b.spots.length >= 2).toList(),
        minX: t0,
        maxX: t1 <= t0 ? t0 + 1 : t1,
        minY: 0,
        maxY: top <= 0 ? 1 : top,
        titlesData: const FlTitlesData(show: false),
        borderData: FlBorderData(show: false),
        lineTouchData: const LineTouchData(enabled: false),
        clipData: const FlClipData.all(),
        gridData: FlGridData(
          show: true,
          drawVerticalLine: false,
          horizontalInterval: (top <= 0 ? 1 : top) / 4,
          getDrawingHorizontalLine: (_) => FlLine(color: nx.line, strokeWidth: 1),
        ),
      ),
      duration: Duration.zero,
    );
    return RepaintBoundary(
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        SizedBox(
          height: height,
          child: Stack(children: [
            Positioned.fill(child: chart),
            Positioned(left: 4, top: 2, child: Text(format?.call(top) ?? top.round().toString(), style: TextStyle(fontSize: 10, color: nx.muted, fontFamily: mono))),
          ]),
        ),
        if (legend && series.length > 1)
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Wrap(spacing: 12, runSpacing: 2, children: [
              for (final s in series)
                Row(mainAxisSize: MainAxisSize.min, children: [
                  Container(width: 10, height: 3, color: s.color),
                  const SizedBox(width: 4),
                  Text(s.label, style: TextStyle(fontSize: 11.5, color: nx.text2)),
                ]),
            ]),
          ),
      ]),
    );
  }
}

/// The series colours of the Monitor (web/js/monitor.js COLORS), readable on light and dark.
class MonColors {
  static const cpu = Color(0xFF6EA2FF);
  static const mem = Color(0xFFA78BFA);
  static const swap = Color(0xFFF472B6);
  static const rx = Color(0xFF34D399);
  static const tx = Color(0xFFF59E0B);
  static const read = Color(0xFF38BDF8);
  static const write = Color(0xFFFB923C);
  static const gpu = Color(0xFF4ADE80);
  static const full = Color(0xFFF87171);
}
