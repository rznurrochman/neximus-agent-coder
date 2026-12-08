// The machines of the Monitor (web/js/monitor.js overview): one card per machine from the `monitor` list of
// /ws/events (CPU, memory, disk, GPU, network, load, a CPU sparkline), monitoring on/off, the alerts firing, the
// recent alert events (cleared with Clear), and the alert rules. New alert events show as messages while shown.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../services/linux_api.dart';
import '../services/linux_host.dart';
import '../services/ui_bits.dart';
import 'mini_chart.dart';
import 'monitor_detail.dart';

class MonitorOverview extends StatefulWidget {
  const MonitorOverview({super.key});
  @override
  State<MonitorOverview> createState() => _MonitorOverviewState();
}

class _MonitorOverviewState extends State<MonitorOverview> {
  static int? seenEvent;
  Timer? _ping;
  ValueNotifier<dynamic>? _state;
  // the list read over HTTP when /ws/events has not brought it in a few seconds (WebSockets blocked by a proxy)
  Timer? _fallback;
  Map<String, dynamic>? _http;
  Object? _httpError;

  @override
  void initState() {
    super.initState();
    _doPing();
    _ping = Timer.periodic(const Duration(seconds: 5), (_) {
      if (mounted && AppState.instance.foreground && TickerMode.valuesOf(context).enabled) _doPing();
    });
    _state = AppState.instance.events.watch('monitor');
    _state!.addListener(_announce);
    _announce();
    // (one GET: harmless when the live list comes a moment later)
    _fallback = Timer(const Duration(milliseconds: 1500), _loadHttp);
  }

  Future<void> _loadHttp() async {
    final api = AppState.instance.api;
    if (!mounted || _state?.value != null || api == null) return;
    try {
      final r = asMap(await api.get('/api/monitor'));
      if (mounted) setState(() => (_http = r, _httpError = null));
    } catch (e) {
      if (mounted) setState(() => _httpError = e);
    }
    // (until the live list arrives, read again with the pings)
    if (mounted && _state?.value == null) _fallback = Timer(const Duration(seconds: 10), _loadHttp);
  }

  @override
  void dispose() {
    _ping?.cancel();
    _fallback?.cancel();
    _state?.removeListener(_announce);
    super.dispose();
  }

  void _doPing() => AppState.instance.api?.post('/api/monitor/ping').catchError((_) => null);

  // new alert events: a message while the page is shown
  void _announce() {
    final events = mapList(asMap(_state?.value)['events']);
    if (events.isEmpty) return;
    final newest = (events.first['id'] as num?)?.toInt() ?? 0;
    if (seenEvent == null) {
      seenEvent = newest;
      return;
    }
    final fresh = events.where((e) => ((e['id'] as num?)?.toInt() ?? 0) > seenEvent!).toList().reversed;
    seenEvent = newest > seenEvent! ? newest : seenEvent;
    if (!mounted) return;
    for (final e in fresh) {
      toast(context, '${e['message']}', error: e['kind'] == 'fire');
    }
  }

  Future<void> _setMonitored(String id, bool on) async {
    await run(context, () => apiOf(context).post('/api/monitor/${Uri.encodeComponent(id)}/monitored', {'on': on}), done: on ? 'Monitoring on: history and alerts' : 'Monitoring off');
  }

  void _open(Map<String, dynamic> m) =>
      Navigator.of(context).push(MaterialPageRoute(builder: (_) => MonitorDetailPage(id: '${m['id']}', name: '${m['name']}')));

  @override
  Widget build(BuildContext context) {
    final events = AppState.of(context).events;
    return ValueListenableBuilder<dynamic>(
      valueListenable: events.watch('monitor'),
      builder: (context, v, _) {
        final val = v ?? _http;
        if (val == null) {
          return _httpError != null
              ? ErrorView(
                  error: _httpError!,
                  onRetry: () {
                    setState(() => _httpError = null);
                    _loadHttp();
                  })
              : const LoadingView();
        }
        final state = asMap(val);
        final machines = mapList(state['machines']);
        final firing = mapList(state['firing']);
        final metrics = asMap(state['metrics']);
        final nx = Nx.of(context);
        if (machines.isEmpty) {
          return const EmptyState(icon: Icons.monitor_heart_outlined, title: 'No machines to watch yet', message: 'Add a Linux server in the SSH menu (+ Add server).');
        }
        final firingBy = <String, int>{};
        for (final f in firing) {
          firingBy['${f['host']}'] = (firingBy['${f['host']}'] ?? 0) + 1;
        }
        final evs = mapList(state['events']);
        return ListView(
          padding: const EdgeInsets.only(bottom: 32),
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
              child: Row(children: [
                Expanded(child: Text(plural(machines.length, 'machine'), style: TextStyle(color: nx.text2))),
                TextButton.icon(onPressed: () => AlertRulesPage.open(context), icon: const Icon(Icons.rule, size: 18), label: const Text('Alert rules')),
              ]),
            ),
            if (firing.isNotEmpty)
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 4, 12, 4),
                child: Wrap(spacing: 6, runSpacing: 6, children: [
                  for (final f in firing)
                    StatusChip(
                      '${f['hostName']}: ${asMap(metrics[f['metric']])['label'] ?? f['metric']}${f['metric'] == 'offline' ? '' : ' ${numOf(f['value']).round()}${asMap(metrics[f['metric']])['unit'] ?? ''}'}',
                      color: nx.bad,
                      icon: Icons.warning_amber,
                    ),
                ]),
              ),
            AdaptiveGrid(minItemWidth: 330, children: [for (final m in machines) _card(context, nx, m, firingBy['${m['id']}'] ?? 0, state)]),
            if (evs.isNotEmpty)
              Section(
                title: 'Recent alerts',
                trailing: TextButton(
                  onPressed: () => run(context, () => apiOf(context).delete('/api/monitor/events')),
                  child: const Text('Clear'),
                ),
                children: [
                  for (final e in evs.take(12))
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 4),
                      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Padding(padding: const EdgeInsets.only(top: 5), child: Icon(Icons.circle, size: 8, color: e['kind'] == 'fire' ? nx.bad : nx.good)),
                        const SizedBox(width: 8),
                        Expanded(
                          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                            Text('${e['message']}', style: const TextStyle(fontSize: 13)),
                            Text(stamp(e['at']), style: TextStyle(color: nx.muted, fontSize: 11.5)),
                          ]),
                        ),
                      ]),
                    ),
                ],
              ),
          ],
        );
      },
    );
  }

  Widget _card(BuildContext context, Nx nx, Map<String, dynamic> m, int firing, Map<String, dynamic> state) {
    final s = m['summary'] == null ? null : asMap(m['summary']);
    final at = (m['at'] as num?)?.toInt();
    final stale = at != null && DateTime.now().millisecondsSinceEpoch - at > 60000;
    final monitored = m['monitored'] == true;
    final (label, color) = m['error'] != null
        ? (m['hostKey'] == true ? 'host key not trusted' : 'unreachable', nx.bad)
        : !monitored
            ? ('monitoring off', nx.muted)
            : (s != null && !stale ? ('live', nx.good) : ('waiting…', nx.warn));
    final info = m['info'] != null
        ? '${asMap(m['info'])['distro'] ?? 'Linux'} · ${asMap(m['info'])['cores']} cores${s != null ? ' · up ${uptimeText(s['uptime'] as num?)}' : ''}'
        : (m['local'] == true ? 'The machine Neximus runs on' : '${m['target'] ?? ''}');
    final spark = mapList(m['spark']);
    return Card(
      margin: EdgeInsets.zero,
      shape: firing > 0 ? RoundedRectangleBorder(borderRadius: BorderRadius.circular(12), side: BorderSide(color: nx.bad, width: 1.5)) : null,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: () => _open(m),
        onLongPress: () => showActions(context, title: '${m['name']}', actions: [
          PageAction(Icons.open_in_new, 'Open the detail', () => _open(m)),
          PageAction(monitored ? Icons.notifications_off_outlined : Icons.notifications_active, monitored ? 'Monitoring off' : 'Monitoring on (history and alerts)', () => _setMonitored('${m['id']}', !monitored)),
          PageAction(Icons.rule, 'Alert rules…', () => AlertRulesPage.open(context)),
          if (m['target'] != null) PageAction(Icons.copy, 'Copy the address', () => copyText(context, '${m['target']}')),
        ]),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 6, 10),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              Icon(Icons.circle, size: 10, color: hexColor(m['color'], nx.muted)),
              const SizedBox(width: 8),
              Expanded(child: Text('${m['name']}', style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15), overflow: TextOverflow.ellipsis)),
              Flexible(child: StatusChip(label, color: color)),
              Switch(value: monitored, onChanged: (v) => _setMonitored('${m['id']}', v)),
            ]),
            Text(info, style: TextStyle(color: nx.muted, fontSize: 12), overflow: TextOverflow.ellipsis),
            const Gap(6),
            if (s != null) ...[
              MeterRow(label: 'CPU', labelWidth: 40, pct: numOf(s['cpu']), value: pctText(s['cpu'])),
              MeterRow(label: 'MEM', labelWidth: 40, pct: numOf(s['mem']), value: '${pctText(s['mem'])} · ${humanBytes(s['memUsed'] as num?)}'),
              MeterRow(label: 'DISK', labelWidth: 40, pct: numOf(s['disk']), value: pctText(s['disk'])),
              if (s['gpu'] != null) MeterRow(label: 'GPU', labelWidth: 40, pct: numOf(s['gpu']), value: pctText(s['gpu'])),
              const Gap(4),
              Wrap(spacing: 10, runSpacing: 2, children: [
                Text('▼ ${rateText(s['rx'])}', style: TextStyle(fontSize: 12, color: nx.text2)),
                Text('▲ ${rateText(s['tx'])}', style: TextStyle(fontSize: 12, color: nx.text2)),
                Text('load ${(s['load'] as List? ?? const []).map((l) => numOf(l).toStringAsFixed(2)).join(' ')}', style: TextStyle(fontSize: 12, color: nx.text2)),
                if (s['temp'] != null) Text('${numOf(s['temp']).round()}°C', style: TextStyle(fontSize: 12, color: nx.text2)),
              ]),
              if (spark.length > 1) ...[
                const Gap(6),
                MiniChart(series: [ChartSeries('CPU', MonColors.cpu, [for (var i = 0; i < spark.length; i++) (i, numOf(spark[i]['cpu']))])], max: 100, height: 34, legend: false, format: (_) => ''),
              ],
            ] else
              Padding(
                padding: const EdgeInsets.only(top: 4, right: 6),
                child: Text(
                  m['error'] != null ? '${m['error']}' : (monitored ? 'Connecting…' : 'Tap to look at it live, or turn monitoring on for history and alerts.'),
                  style: TextStyle(color: m['error'] != null ? nx.bad : nx.muted, fontSize: 12.5),
                ),
              ),
          ]),
        ),
      ),
    );
  }
}

/// The alert rules (PUT /api/monitor/config {alerts, retentionDays}): machine (or every monitored one), metric,
/// threshold, for how long, on/off; and how long the history is kept.
class AlertRulesPage extends StatefulWidget {
  const AlertRulesPage({super.key});
  static Future<void> open(BuildContext context) => Navigator.of(context).push(MaterialPageRoute(builder: (_) => const AlertRulesPage()));
  @override
  State<AlertRulesPage> createState() => _AlertRulesPageState();
}

class _AlertRulesPageState extends State<AlertRulesPage> {
  late List<Map<String, dynamic>> rules;
  late final TextEditingController retention;
  String? error;
  bool saving = false;
  late Map<String, dynamic> state;

  @override
  void initState() {
    super.initState();
    state = asMap(AppState.instance.events['monitor']);
    final config = asMap(state['config']);
    rules = mapList(config['alerts']).map((r) => Map<String, dynamic>.from(r)).toList();
    retention = TextEditingController(text: '${config['retentionDays'] ?? 7}');
  }

  Future<void> _save() async {
    setState(() {
      saving = true;
      error = null;
    });
    try {
      await apiOf(context).put('/api/monitor/config', {'alerts': rules, 'retentionDays': int.tryParse(retention.text.trim()) ?? retention.text.trim()});
      if (!mounted) return;
      toast(context, 'Alert rules saved');
      Navigator.pop(context);
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final metrics = asMap(state['metrics']);
    final machines = mapList(state['machines']);
    return NxPage(
      title: 'Alert rules',
      actions: [PageAction(Icons.save_outlined, 'Save', saving ? null : _save, primary: true)],
      fab: FloatingActionButton.extended(
        onPressed: () => setState(() => rules.add({'host': '*', 'metric': 'cpu', 'threshold': 90, 'forMinutes': 5, 'enabled': true})),
        icon: const Icon(Icons.add),
        label: const Text('Add rule'),
      ),
      body: ListView(
        padding: EdgeInsets.fromLTRB(0, 8, 0, 96 + MediaQuery.viewInsetsOf(context).bottom),
        children: [
          if (rules.isEmpty) const Padding(padding: EdgeInsets.all(24), child: Center(child: Text('No rules.'))),
          for (var i = 0; i < rules.length; i++) _rule(context, nx, i, metrics, machines),
          Padding(
            padding: EdgeInsets.symmetric(horizontal: pagePadding(context), vertical: 8),
            child: MaxWidth(
              max: 520,
              child: TextField(controller: retention, keyboardType: TextInputType.number, decoration: const InputDecoration(labelText: 'Keep the history (days, 1 to 90)')),
            ),
          ),
          Padding(
            padding: EdgeInsets.symmetric(horizontal: pagePadding(context)),
            child: Text('Alerts show in this app (and as notifications when allowed in Settings) for the machines with monitoring on.', style: TextStyle(color: nx.muted, fontSize: 12.5)),
          ),
          if (error != null) Padding(padding: const EdgeInsets.all(16), child: Text(error!, style: TextStyle(color: nx.bad))),
        ],
      ),
    );
  }

  Widget _rule(BuildContext context, Nx nx, int i, Map<String, dynamic> metrics, List<Map<String, dynamic>> machines) {
    final r = rules[i];
    final offline = r['metric'] == 'offline';
    return Section(
      key: ObjectKey(r),
      title: 'Rule ${i + 1}',
      trailing: Row(mainAxisSize: MainAxisSize.min, children: [
        Switch(value: r['enabled'] == true, onChanged: (v) => setState(() => r['enabled'] = v)),
        IconButton(icon: Icon(Icons.delete_outline, color: nx.bad), tooltip: 'Delete', onPressed: () => setState(() => rules.removeAt(i))),
      ]),
      children: [
        Pick<String>(
          label: 'Machine',
          value: '${r['host'] ?? '*'}',
          items: [('*', 'Every monitored machine'), for (final m in machines) ('${m['id']}', '${m['name']}')],
          onChanged: (v) => setState(() => r['host'] = v),
        ),
        const Gap(8),
        Pick<String>(
          label: 'Metric',
          value: '${r['metric']}',
          items: [for (final e in metrics.entries) (e.key, '${asMap(e.value)['label'] ?? e.key}')],
          onChanged: (v) => setState(() => r['metric'] = v),
        ),
        const Gap(8),
        Row(children: [
          if (!offline) ...[
            Expanded(
              child: TextFormField(
                initialValue: '${r['threshold'] ?? ''}',
                keyboardType: const TextInputType.numberWithOptions(decimal: true),
                decoration: InputDecoration(labelText: 'Above', suffixText: '${asMap(metrics[r['metric']])['unit'] ?? ''}'),
                onChanged: (v) => r['threshold'] = num.tryParse(v.replaceAll(',', '.')) ?? 0,
              ),
            ),
            const SizedBox(width: 8),
          ],
          Expanded(
            child: TextFormField(
              initialValue: '${r['forMinutes'] ?? 0}',
              keyboardType: TextInputType.number,
              decoration: const InputDecoration(labelText: 'For', suffixText: 'min'),
              onChanged: (v) => r['forMinutes'] = int.tryParse(v) ?? 0,
            ),
          ),
        ]),
      ],
    );
  }
}
