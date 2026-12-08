// A running container's live stats (GET …/stats, read every 4 s by the controller while the menu is shown): one
// line on its card / row, and meters on its page.
import 'package:flutter/material.dart';

import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import '../../services/ui_bits.dart';
import 'engine_controller.dart';

double _num(Object? v) => v is num ? v.toDouble() : 0;

/// "CPU 12.5 %" as `docker stats` shows it: 100 % is one core.
String cpuText(J s) => 'CPU ${_num(s['cpu']).toStringAsFixed(_num(s['cpu']) < 10 ? 1 : 0)} %';

/// "120 MB / 2 GB" (no limit set: the machine's memory, still shown).
String memText(J s) => '${humanBytes(_num(s['mem']))}${_num(s['memLimit']) > 0 ? ' / ${humanBytes(_num(s['memLimit']))}' : ''}';

/// The line under a running container: CPU, memory, network in / out.
class StatsLine extends StatelessWidget {
  const StatsLine(this.s, {super.key});
  final J s;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final cpu = _num(s['cpu']);
    // (busy: 80 % of all its cores)
    final hot = cpu >= 80 * (_num(s['cpus']) > 0 ? _num(s['cpus']) : 1);
    final style = TextStyle(fontSize: 11.5, fontFamily: mono, color: nx.text2);
    return Text.rich(
      TextSpan(children: [
        TextSpan(text: cpuText(s), style: hot ? style.copyWith(color: nx.warn) : style),
        TextSpan(text: '  ·  ${memText(s)}', style: style),
        TextSpan(text: '  ·  ↓${humanBytes(_num(s['netRx']))} ↑${humanBytes(_num(s['netTx']))}', style: style.copyWith(color: nx.muted)),
      ]),
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
    );
  }
}

/// The meters of a running container's page: CPU of its cores, memory of its limit, network, disk, processes.
class StatsCard extends StatelessWidget {
  const StatsCard({super.key, required this.c, required this.id});
  final EngineController c;
  final String id;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final s = c.statsOf(id);
    if (s == null) {
      return Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Text(c.statsMissing ? 'Live stats need Neximus 0.5.3 on the server.' : 'Reading the stats…', style: TextStyle(color: nx.muted, fontSize: 12.5)),
      );
    }
    final cpus = _num(s['cpus']) > 0 ? _num(s['cpus']) : 1;
    final cpu = _num(s['cpu']);
    final limit = _num(s['memLimit']);
    final mem = _num(s['mem']);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      MeterRow(label: 'CPU', pct: (cpu / cpus).clamp(0, 100).toDouble(), value: '${cpu.toStringAsFixed(1)} % of ${cpus.toStringAsFixed(0)} core${cpus == 1 ? '' : 's'}', labelWidth: 80),
      MeterRow(label: 'Memory', pct: limit > 0 ? (mem / limit * 100).clamp(0, 100).toDouble() : 0, value: memText(s), labelWidth: 80),
      _kv(context, 'Network', '↓ ${humanBytes(_num(s['netRx']))}   ↑ ${humanBytes(_num(s['netTx']))}'),
      _kv(context, 'Disk', 'read ${humanBytes(_num(s['blockRead']))}   written ${humanBytes(_num(s['blockWrite']))}'),
      _kv(context, 'Processes', '${s['pids'] ?? 0}'),
      Text('Every 4 seconds; network and disk since the container started.', style: TextStyle(color: nx.muted, fontSize: 11.5)),
    ]);
  }

  Widget _kv(BuildContext context, String k, String v) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Row(children: [
        SizedBox(width: 80, child: Text(k, style: TextStyle(fontSize: 12, color: nx.muted))),
        Expanded(child: Text(v, style: TextStyle(fontSize: 12, fontFamily: mono, color: nx.text), overflow: TextOverflow.ellipsis)),
      ]),
    );
  }
}
