// One machine of the Monitor (web/js/monitor.js detail): polls /api/monitor/ID/live while shown (stopped in the
// background); CPU (cores, load, temperatures), memory, network, disks, GPUs, Docker containers with live graphs (a
// short ring buffer) or the history of 1h / 6h / 24h / 7d; processes (sort, filter, tree, signals, renice, bulk
// terminate / kill with sudo when needed).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../services/bulk.dart';
import '../services/linux_api.dart';
import '../services/linux_host.dart';
import '../services/ui_bits.dart';
import 'mini_chart.dart';

const _livePoints = 160;
const _pollMs = 2000;

/// A call that may answer 403 needsSudo: the sudo password of the machine is asked and the call sent again.
Future<dynamic> monRequest(BuildContext context, String id, String method, String path, {Object? body, String? user}) async {
  final api = AppState.instance.api!;
  for (var attempt = 0;; attempt++) {
    final r = await rawCall(api, method, path, body: body ?? {});
    if (r.status == 403 && r.map['needsSudo'] == true && attempt < 2) {
      if (!context.mounted || !await monAskSudo(context, id, r.error, user: user)) throw ApiError('Cancelled: this needs root.');
      continue;
    }
    if (!r.ok) throw ApiError(r.error, status: r.status);
    return r.data;
  }
}

/// The sudo password of a machine (this one: /api/local/sudo; a server: /api/linux/ID/sudo).
Future<bool> monAskSudo(BuildContext context, String id, String message, {String? user}) async {
  final api = AppState.instance.api!;
  final local = id == localId;
  final v = await askSecret(
    context,
    title: 'sudo password',
    message: '$message\n\nThe Neximus server keeps it in memory ${local ? 'only, until you make it forget (Settings) or it stops' : 'until you disconnect'}. It is never saved.',
    label: local ? 'Password of ${user ?? 'your user'} on this machine' : 'Password of ${user ?? 'the SSH user'}',
    check: (pw) async {
      final r = await rawCall(api, 'POST', local ? '/api/local/sudo' : '/api/linux/${Uri.encodeComponent(id)}/sudo', body: {'password': pw});
      return r.ok ? null : r.error;
    },
  );
  return v != null;
}

class MonitorDetailPage extends StatefulWidget {
  const MonitorDetailPage({super.key, required this.id, required this.name});
  final String id, name;
  @override
  State<MonitorDetailPage> createState() => _MonitorDetailPageState();
}

class _MonitorDetailPageState extends State<MonitorDetailPage> {
  // remembered (Prefs 'monitor.range', 'monitor.procSort', 'monitor.procDesc', 'monitor.tree')
  static String get range => Prefs.str('monitor.range') ?? 'live';
  static set range(String v) => Prefs.setStr('monitor.range', v);
  static String get procSort => Prefs.str('monitor.procSort') ?? 'cpu';
  static set procSort(String v) => Prefs.setStr('monitor.procSort', v);
  static bool get procDesc => Prefs.flag('monitor.procDesc') ?? true;
  static set procDesc(bool v) => Prefs.setFlag('monitor.procDesc', v);
  static bool get tree => Prefs.flag('monitor.tree') ?? false;
  static set tree(bool v) => Prefs.setFlag('monitor.tree', v);
  Map<String, dynamic>? data;
  String? error;
  final buffer = <Map<String, dynamic>>[];
  Map<String, dynamic>? history;
  int historyAt = 0;
  String procFilter = '';
  bool fetching = false;
  bool selecting = false;
  final selected = <String>{};
  Timer? _timer;

  String get id => widget.id;
  String get base => '/api/monitor/${Uri.encodeComponent(id)}';

  @override
  void initState() {
    super.initState();
    _poll();
    _timer = Timer.periodic(const Duration(milliseconds: _pollMs), (_) {
      if (mounted && AppState.instance.foreground && TickerMode.valuesOf(context).enabled) _poll();
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _poll() async {
    if (fetching) return;
    fetching = true;
    try {
      final d = asMap(await apiOf(context).get('$base/live', timeout: const Duration(seconds: 20)));
      if (!mounted) return;
      final s = asMap(d['sample']);
      if (s.isNotEmpty && s['first'] != true && (buffer.isEmpty || buffer.last['at'] != s['at'])) {
        final gpus = mapList(s['gpus']);
        buffer.add({
          'at': s['at'],
          'cpu': asMap(s['cpu'])['total'],
          'mem': asMap(s['mem'])['pct'],
          'swap': asMap(s['swap'])['pct'],
          'rx': asMap(s['net'])['rx'],
          'tx': asMap(s['net'])['tx'],
          'read': asMap(s['disk'])['read'],
          'write': asMap(s['disk'])['write'],
          'gpu': gpus.isEmpty ? null : gpus.map((g) => numOf(g['util'])).reduce((a, b) => a > b ? a : b),
        });
        if (buffer.length > _livePoints) buffer.removeAt(0);
      }
      data = d;
      error = null;
      if (range != 'live' && DateTime.now().millisecondsSinceEpoch - historyAt > 30000) _loadHistory();
      setState(() {});
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      fetching = false;
    }
  }

  Future<void> _loadHistory() async {
    if (range == 'live') return;
    historyAt = DateTime.now().millisecondsSinceEpoch;
    try {
      final h = asMap(await apiOf(context).get('$base/history', query: {'range': range}));
      if (mounted) setState(() => history = h);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _connect({String? trust}) async {
    final api = apiOf(context);
    try {
      final r = await rawCall(api, 'POST', '/api/linux/${Uri.encodeComponent(id)}/connect', body: {'trustHostKey': ?trust});
      if (r.status == 409 && r.map['hostKey'] is Map) {
        if (!mounted) return;
        final fp = await confirmHostKey(context, {'name': widget.name}, asMap(r.map['hostKey']));
        if (fp != null) await _connect(trust: fp);
        return;
      }
      if (!r.ok) throw ApiError(r.error);
      _poll();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _setMonitored(bool on) async {
    await run(context, () => apiOf(context).post('$base/monitored', {'on': on}), done: on ? 'Monitoring on: history and alerts' : 'Monitoring off');
    _poll();
  }

  // ---------- processes ----------

  List<Map<String, dynamic>> get procs => mapList(asMap(data?['procs'])['list']);
  Map<String, dynamic>? procOf(String pid) => procs.where((p) => '${p['pid']}' == pid).firstOrNull;
  String? get login => asMap(data?['status'])['user']?.toString();

  Future<void> _signal(Map<String, dynamic> p, String sig) async {
    if (sig == 'TERM' || sig == 'KILL') {
      final ok = await confirm(context, '${sig == 'KILL' ? 'Kill' : 'Terminate'} ${p['name']}?', message: 'Send $sig to process ${p['pid']} (${p['user']}) on ${widget.name}?', ok: sig == 'KILL' ? 'Kill' : 'Terminate', danger: true);
      if (!ok) return;
    }
    if (!mounted) return;
    final r = await run(context, () => monRequest(context, id, 'POST', '$base/process/${p['pid']}/signal', body: {'signal': sig}, user: login), done: 'Sent $sig to ${p['name']} (${p['pid']})');
    if (r != null) _poll();
  }

  Future<void> _procDialog(Map<String, dynamic> p) async {
    final nice = TextEditingController(text: '${p['nice']}');
    final paused = p['state'] == 'T';
    final r = await choose(
      context,
      title: 'Process ${p['pid']}: ${p['name']}',
      content: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('${p['cmd']}', style: const TextStyle(fontFamily: mono, fontSize: 12)),
        const Gap(8),
        Text('User ${p['user']} · CPU ${p['cpu']}% · ${humanBytes(p['rss'] as num?)} · nice ${p['nice']}. Another user\'s process (or a lower nice) needs sudo.', style: TextStyle(color: Nx.of(context).text2, fontSize: 13)),
        const Gap(10),
        TextField(controller: nice, keyboardType: const TextInputType.numberWithOptions(signed: true), decoration: const InputDecoration(labelText: 'New nice value, for Renice', helperText: '-20 = highest priority, 19 = lowest')),
      ]),
      buttons: [
        ('renice', 'Renice', false),
        ('HUP', 'Hang up (HUP)', false),
        (paused ? 'CONT' : 'STOP', paused ? 'Continue (CONT)' : 'Pause (STOP)', false),
        ('TERM', 'Terminate (TERM)', true),
        ('KILL', 'Kill (KILL)', true),
      ],
    );
    if (r == null || !mounted) return;
    if (r == 'renice') {
      final n = int.tryParse(nice.text.trim());
      if (n == null) return toast(context, 'The nice value is a whole number from -20 to 19.', error: true);
      final ok = await run(context, () => monRequest(context, id, 'POST', '$base/process/${p['pid']}/renice', body: {'nice': n}, user: login), done: 'Nice of ${p['name']} (${p['pid']}) is now $n');
      if (ok != null) _poll();
    } else {
      await _signal(p, r);
    }
  }

  List<PageAction> _procActions(Map<String, dynamic> p) {
    final paused = p['state'] == 'T';
    return [
      PageAction(Icons.tune, 'Signals & renice…', () => _procDialog(p)),
      PageAction(Icons.stop_circle_outlined, 'Terminate (TERM)…', () => _signal(p, 'TERM')),
      PageAction(paused ? Icons.play_arrow : Icons.pause, paused ? 'Continue (CONT)' : 'Pause (STOP)', () => _signal(p, paused ? 'CONT' : 'STOP')),
      PageAction(Icons.copy, 'Copy the PID', () => copyText(context, '${p['pid']}')),
      PageAction(Icons.content_copy, 'Copy the command', () => copyText(context, '${p['cmd']}')),
      PageAction(Icons.dangerous_outlined, 'Kill (KILL)…', () => _signal(p, 'KILL'), primary: true),
    ];
  }

  String? _procWarn(String pid) {
    final p = procOf(pid);
    if (p == null) return null;
    if (p['pid'] == 1) return 'PID 1 (init): signalling it can take the whole machine down';
    if (data?['selfPid'] != null && p['pid'] == data!['selfPid']) return 'this is the Neximus server itself: it quits';
    final u = login;
    return p['user'] != null && u != null && p['user'] != u ? '${p['user']}\'s process: needs sudo' : null;
  }

  List<BulkAction> get _bulkActions {
    var noSudo = false;
    BulkAction a(String name, String label, String verb, String subtitle) => BulkAction(
          name: name,
          label: label,
          icon: name == 'kill' ? Icons.dangerous_outlined : Icons.stop_circle_outlined,
          verb: verb,
          subtitle: subtitle,
          danger: true,
          applies: (pid) => procOf(pid) == null ? 'gone' : null,
          warn: _procWarn,
          detail: (pid) {
            final p = procOf(pid);
            return p == null ? null : '${p['user']} · CPU ${numOf(p['cpu']).toStringAsFixed(1)}% · ${humanBytes(p['rss'] as num?)}';
          },
          runOne: (pid) async {
            if (noSudo) throw ApiError('Cancelled: this needs root.');
            try {
              final r = asMap(await monRequest(context, id, 'POST', '$base/process/bulk', body: {'action': name, 'ids': [pid]}, user: login));
              final x = BulkResult.fromJson(r['results']).firstOrNull;
              if (x == null || !x.ok) throw ApiError(x?.error ?? 'failed');
              return x.detail;
            } catch (e) {
              if ('$e'.startsWith('Cancelled: this needs root')) noSudo = true;
              rethrow;
            }
          },
        );
    return [
      a('term', 'Terminate', 'Terminating', 'SIGTERM: each is asked to quit (it may clean up first).'),
      a('kill', 'Kill', 'Killing', 'SIGKILL: each stops at once, without saving anything.'),
    ];
  }

  List<Map<String, dynamic>> _procRows() {
    final q = procFilter.toLowerCase();
    final list = procs;
    int cmp(Map<String, dynamic> a, Map<String, dynamic> b) {
      final x = a[procSort], y = b[procSort];
      int r;
      if (x is String || y is String) {
        r = '${x ?? ''}'.compareTo('${y ?? ''}');
      } else {
        r = numOf(x).compareTo(numOf(y));
      }
      if (procDesc) r = -r;
      return r != 0 ? r : numOf(a['pid']).compareTo(numOf(b['pid']));
    }

    bool match(Map<String, dynamic> p) =>
        q.isEmpty || '${p['pid']}' == q || '${p['name']}'.toLowerCase().contains(q) || '${p['cmd']}'.toLowerCase().contains(q) || '${p['user']}'.toLowerCase().contains(q);
    if (!tree) return (list.where(match).toList()..sort(cmp)).take(300).toList();
    final pids = {for (final p in list) p['pid']};
    final byParent = <dynamic, List<Map<String, dynamic>>>{};
    for (final p in list) {
      final parent = pids.contains(p['ppid']) && p['ppid'] != p['pid'] ? p['ppid'] : 0;
      byParent.putIfAbsent(parent, () => []).add(p);
    }
    final keep = <dynamic>{};
    if (q.isNotEmpty) {
      final byPid = {for (final p in list) p['pid']: p};
      for (final p in list.where(match)) {
        Map<String, dynamic>? c = p;
        while (c != null && !keep.contains(c['pid'])) {
          keep.add(c['pid']);
          c = byPid[c['ppid']];
        }
      }
    }
    final rows = <Map<String, dynamic>>[];
    void walk(dynamic parent, int depth) {
      for (final p in (byParent[parent] ?? <Map<String, dynamic>>[])..sort(cmp)) {
        if (q.isNotEmpty && !keep.contains(p['pid'])) continue;
        rows.add({...p, 'depth': depth});
        if (depth < 40) walk(p['pid'], depth + 1);
      }
    }

    walk(0, 0);
    return rows;
  }

  // ---------- view ----------

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final d = data;
    final st = asMap(d?['status']);
    final monitored = d?['monitored'] == true;
    final showSudo = st['connected'] == true && st['root'] != true && st['hasSudo'] == true;
    final rows = _procRows();
    return NxPage(
      title: widget.name,
      subtitle: monitored ? 'monitoring on' : 'monitoring off: no history or alerts',
      actions: [
        PageAction(monitored ? Icons.notifications_active : Icons.notifications_off_outlined, monitored ? 'Monitoring off' : 'Monitoring on (history and alerts)', d == null ? null : () => _setMonitored(!monitored), primary: true),
        if (showSudo)
          PageAction(st['sudoTyped'] == true ? Icons.verified_user : Icons.admin_panel_settings_outlined, st['sudoTyped'] == true ? 'sudo ✓' : 'sudo', () async {
            await monAskSudo(context, id, 'Reading other users\' Docker containers and changing their processes needs root. Type the sudo password.', user: '${st['user'] ?? ''}');
            _poll();
          }),
        PageAction(selecting ? Icons.checklist_rtl : Icons.checklist, selecting ? 'Stop selecting processes' : 'Select processes', () => setState(() {
              selecting = !selecting;
              selected.clear();
            })),
      ],
      body: Scaffold(
        backgroundColor: Colors.transparent,
        bottomNavigationBar: selecting
            ? BulkBar(
                count: selected.length,
                total: rows.length,
                onAll: () => setState(() => selected.addAll(rows.map((p) => '${p['pid']}'))),
                onNone: () => setState(selected.clear),
                onClose: () => setState(() {
                  selecting = false;
                  selected.clear();
                }),
                actions: _bulkActions,
                onAction: (a) async {
                  final ran = await runBulk(context, a, selected.toList(), label: (pid) => '${procOf(pid)?['name'] ?? '?'} ($pid)', one: 'process', many: 'processes');
                  if (ran) {
                    selected.clear();
                    _poll();
                  }
                },
              )
            : null,
        body: CustomScrollView(slivers: [
          SliverToBoxAdapter(child: _top(context, nx)),
          if (d?['sample'] != null) SliverToBoxAdapter(child: _panels(context, nx)),
          if (d?['sample'] != null) SliverToBoxAdapter(child: _procHead(context, nx, rows.length)),
          if (d?['sample'] != null)
            SliverPadding(
              padding: const EdgeInsets.only(bottom: 40),
              sliver: SliverList.builder(itemCount: rows.length, itemBuilder: (context, i) => _procRow(context, nx, rows[i])),
            ),
        ]),
      ),
    );
  }

  Widget _top(BuildContext context, Nx nx) {
    final d = data;
    final s = asMap(d?['sample']);
    final i = asMap(d?['info']);
    Widget body;
    if (d == null && error == null) {
      body = const Padding(padding: EdgeInsets.all(30), child: LoadingView());
    } else if ((d?['error'] != null) || (d == null && error != null)) {
      final hostKey = d?['hostKey'] == true;
      body = Section(children: [
        Text(hostKey ? 'The host key of this server is not trusted yet.' : 'Cannot read this machine.', style: const TextStyle(fontWeight: FontWeight.w600)),
        const Gap(4),
        Text('${d?['error'] ?? error}', style: TextStyle(color: nx.bad)),
        const Gap(10),
        Align(alignment: Alignment.centerLeft, child: FilledButton(onPressed: () => hostKey ? _connect() : (d?['connected'] == true ? _poll() : _connect()), child: Text(hostKey ? 'Check the host key and connect' : 'Try again'))),
      ]);
    } else if (s.isEmpty) {
      body = const Padding(padding: EdgeInsets.all(24), child: Center(child: Text('Connecting…')));
    } else {
      final tasks = asMap(s['tasks']);
      body = Padding(
        padding: const EdgeInsets.fromLTRB(14, 8, 14, 0),
        child: Wrap(spacing: 10, runSpacing: 4, children: [
          Text('${i['hostname'] ?? ''}', style: const TextStyle(fontWeight: FontWeight.w600)),
          Text('${i['distro'] ?? ''} · kernel ${i['kernel'] ?? ''} · ${i['arch'] ?? ''}', style: TextStyle(color: nx.text2, fontSize: 12.5)),
          Text('up ${uptimeText(s['uptime'] as num?)}', style: TextStyle(color: nx.text2, fontSize: 12.5)),
          Text('${tasks['total']} threads, ${tasks['running']} running', style: TextStyle(color: nx.text2, fontSize: 12.5)),
        ]),
      );
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
        child: ChipsRow(padding: EdgeInsets.zero, children: [
          for (final r in ['live', '1h', '6h', '24h', '7d'])
            ChoiceChip(
              label: Text(r == 'live' ? 'Live' : r),
              selected: range == r,
              onSelected: (_) => setState(() {
                range = r;
                history = null;
                historyAt = 0;
                _loadHistory();
              }),
            ),
        ]),
      ),
      body,
      if (range != 'live' && history != null && mapList(history!['rows']).isEmpty)
        const NoteBox('No history for this range yet: turn monitoring on to keep it.', icon: Icons.history),
    ]);
  }

  ({List<Map<String, dynamic>> rows, int from, int to}) _graphRows() {
    final live = range == 'live';
    final rows = live
        ? buffer
        : mapList(history?['rows']).map((r) => {'at': r['at'], 'cpu': r['cpu'], 'mem': r['mem'], 'swap': r['swap'], 'rx': r['rx'], 'tx': r['tx'], 'read': r['dr'], 'write': r['dw'], 'gpu': r['gpu']}).toList();
    const spans = {'live': 4 * 60000, '1h': 3600000, '6h': 6 * 3600000, '24h': 24 * 3600000, '7d': 7 * 24 * 3600000};
    final to = DateTime.now().millisecondsSinceEpoch;
    return (rows: rows, from: to - spans[range]!, to: to);
  }

  Widget _panels(BuildContext context, Nx nx) {
    final d = data!;
    final s = asMap(d['sample']);
    final i = asMap(d['info']);
    final g = _graphRows();
    ChartSeries series(String key, String label, Color color) =>
        ChartSeries(label, color, [for (final r in g.rows) ((r['at'] as num?)?.toInt() ?? 0, r[key] is num ? (r[key] as num).toDouble() : null)]);
    String pct(double v) => '${v.round()}%';
    final cpu = asMap(s['cpu']);
    final cores = (cpu['cores'] as List? ?? const []).map((c) => numOf(c)).toList();
    final temps = mapList(s['temps']).where((t) => !RegExp(r'^(acpitz|nvme|drivetemp)$').hasMatch('${t['chip']}')).take(6).toList();
    final mem = asMap(s['mem']), swap = asMap(s['swap']), net = asMap(s['net']), disk = asMap(s['disk']);
    final gpus = mapList(s['gpus']);
    final hasGpu = g.rows.any((r) => r['gpu'] != null);
    final load = (s['load'] as List? ?? const []).map((l) => numOf(l).toStringAsFixed(2)).join('  ');
    int virt(Map<String, dynamic> n) => n['virtual'] == true ? 1 : 0;
    final ifaces = mapList(net['ifaces'])
      ..sort((a, b) {
        final v = virt(a).compareTo(virt(b));
        return v != 0 ? v : (numOf(b['rx']) + numOf(b['tx'])).compareTo(numOf(a['rx']) + numOf(a['tx']));
      });
    final dk = d['docker'] == null ? null : asMap(d['docker']);

    final panels = <Widget>[
      Section(
        title: 'CPU ${pctText(cpu['total'])}',
        trailing: Flexible(child: Text('${i['model'] ?? ''} · ${cores.length} threads', style: TextStyle(color: nx.muted, fontSize: 12), overflow: TextOverflow.ellipsis, textAlign: TextAlign.right)),
        children: [
          MiniChart(series: [series('cpu', 'CPU', MonColors.cpu), if (hasGpu) series('gpu', 'GPU', MonColors.gpu)], max: 100, from: g.from, to: g.to, format: pct),
          const Gap(8),
          LayoutBuilder(builder: (context, c) {
            final cols = (c.maxWidth / 110).floor().clamp(2, 8);
            final w = (c.maxWidth - (cols - 1) * 8) / cols;
            return Wrap(spacing: 8, runSpacing: 2, children: [
              for (var n = 0; n < cores.length; n++) SizedBox(width: w, child: MeterRow(label: '$n', labelWidth: 22, pct: cores[n], value: '${cores[n].round()}')),
            ]);
          }),
          const Gap(6),
          KV('load', load),
          if (cpu['temp'] != null) KV('temp', '${numOf(cpu['temp']).round()}°C'),
          if (temps.length > 1) KV('sensors', temps.map((t) => '${'${t['label'] ?? ''}'.isNotEmpty ? t['label'] : t['chip']} ${numOf(t['c']).round()}°').join(' · ')),
        ],
      ),
      Section(title: 'Memory ${pctText(mem['pct'])}', children: [
        MiniChart(series: [series('mem', 'RAM', MonColors.mem), series('swap', 'Swap', MonColors.swap)], max: 100, from: g.from, to: g.to, format: pct, height: 90),
        const Gap(6),
        MeterRow(label: 'RAM', pct: numOf(mem['pct']), value: '${humanBytes(mem['used'] as num?)} / ${humanBytes(mem['total'] as num?)}'),
        MeterRow(label: 'cache', pct: numOf(mem['total']) > 0 ? numOf(mem['cached']) / numOf(mem['total']) * 100 : 0, value: humanBytes(mem['cached'] as num?), color: nx.accent2),
        MeterRow(label: 'avail', pct: numOf(mem['total']) > 0 ? numOf(mem['available']) / numOf(mem['total']) * 100 : 0, value: humanBytes(mem['available'] as num?), color: nx.good),
        MeterRow(label: 'swap', pct: numOf(swap['pct']), value: numOf(swap['total']) > 0 ? '${humanBytes(swap['used'] as num?)} / ${humanBytes(swap['total'] as num?)}' : 'none'),
      ]),
      Section(title: 'Network', children: [
        MiniChart(series: [series('rx', 'in', MonColors.rx), series('tx', 'out', MonColors.tx)], from: g.from, to: g.to, format: rateText, height: 90),
        const Gap(6),
        for (final n in ifaces.take(8))
          Opacity(
            opacity: n['virtual'] == true ? 0.6 : 1,
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 3),
              child: Row(children: [
                Expanded(child: Text('${n['name']}', style: const TextStyle(fontSize: 12.5, fontFamily: mono), overflow: TextOverflow.ellipsis)),
                Text('▼ ${rateText(n['rx'])}  ▲ ${rateText(n['tx'])}', style: TextStyle(fontSize: 12, color: nx.text2)),
              ]),
            ),
          ),
      ]),
      Section(title: 'Disks', children: [
        MiniChart(series: [series('read', 'read', MonColors.read), series('write', 'write', MonColors.write)], from: g.from, to: g.to, format: rateText, height: 90),
        const Gap(6),
        for (final x in mapList(disk['mounts'])) MeterRow(label: '${x['mount']}', labelWidth: 80, pct: numOf(x['pct']), value: '${humanBytes(x['used'] as num?)} / ${humanBytes(x['size'] as num?)} · ${pctText(x['pct'])}'),
        const Gap(4),
        Wrap(spacing: 12, runSpacing: 2, children: [
          for (final x in mapList(disk['devices'])) Text('${x['name']}  R ${rateText(x['read'])} · W ${rateText(x['write'])}', style: TextStyle(fontSize: 12, color: nx.text2)),
        ]),
      ]),
      if (gpus.isNotEmpty)
        Section(title: 'GPU', children: [
          for (final gp in gpus) ...[
            Text('${gp['index']}: ${gp['name']}', style: const TextStyle(fontWeight: FontWeight.w500)),
            MeterRow(label: 'util', pct: numOf(gp['util']), value: pctText(gp['util'])),
            MeterRow(label: 'mem', pct: numOf(gp['memPct']), value: gp['memUsed'] != null ? '${humanBytes(gp['memUsed'] as num?)} / ${humanBytes(gp['memTotal'] as num?)}' : '–'),
            MeterRow(
              label: 'power',
              pct: gp['power'] != null && numOf(gp['powerLimit']) > 0 ? numOf(gp['power']) / numOf(gp['powerLimit']) * 100 : 0,
              value: '${gp['power'] != null ? '${numOf(gp['power']).round()} W${gp['powerLimit'] != null ? ' / ${numOf(gp['powerLimit']).round()} W' : ''}' : '–'}${gp['temp'] != null ? ' · ${gp['temp']}°C' : ''}',
            ),
            const Gap(6),
          ],
        ]),
      if (i['docker'] == true)
        Section(
          title: 'Docker containers',
          trailing: Text(dk == null ? 'reading…' : (dk['error'] != null ? '${dk['error']}' : '${mapList(dk['containers']).length} running'), style: TextStyle(color: nx.muted, fontSize: 12)),
          children: [
            for (final ct in mapList(dk?['containers'])) ...[
              Text('${ct['name']}', style: const TextStyle(fontWeight: FontWeight.w500), overflow: TextOverflow.ellipsis),
              MeterRow(label: 'CPU', pct: numOf(ct['cpu']).clamp(0, 100).toDouble(), value: '${numOf(ct['cpu']).toStringAsFixed(1)}%'),
              MeterRow(label: 'MEM', pct: numOf(ct['memPct']), value: '${humanBytes(ct['memUsed'] as num?)}${ct['memLimit'] != null && numOf(ct['memLimit']) > 0 ? ' / ${humanBytes(ct['memLimit'] as num?)}' : ''}'),
              Text('net ${humanBytes(ct['netRx'] as num?)} / ${humanBytes(ct['netTx'] as num?)} · block ${humanBytes(ct['blockRead'] as num?)} / ${humanBytes(ct['blockWrite'] as num?)} · ${ct['pids']} PIDs',
                  style: TextStyle(fontSize: 12, color: nx.text2)),
              const Gap(8),
            ],
          ],
        ),
    ];
    return AdaptiveGrid(minItemWidth: 360, padding: const EdgeInsets.fromLTRB(0, 8, 0, 0), spacing: 0, children: panels);
  }

  Widget _procHead(BuildContext context, Nx nx, int shown) {
    final procsMap = asMap(data?['procs']);
    const cols = [('pid', 'PID'), ('user', 'User'), ('name', 'Command'), ('cpu', 'CPU%'), ('mem', 'MEM%'), ('rss', 'RSS'), ('threads', 'Threads'), ('nice', 'Nice'), ('state', 'State')];
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 14, 12, 4),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('Processes  ${procs.length}${procFilter.isNotEmpty ? ', $shown shown' : ''}${procsMap['first'] == true ? ' · measuring CPU…' : ''}', style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15)),
        const Gap(6),
        SearchField(hint: 'Filter name, command, user, pid…', onChanged: (v) => setState(() => procFilter = v.trim())),
        const Gap(6),
        Row(children: [
          Expanded(
            child: Pick<String>(
              label: 'Sort by',
              value: procSort,
              items: cols,
              onChanged: (v) => setState(() {
                if (procSort == v) {
                  procDesc = !procDesc;
                } else {
                  procSort = v;
                  procDesc = !['pid', 'user', 'name', 'state'].contains(v);
                }
              }),
            ),
          ),
          IconButton(tooltip: procDesc ? 'Descending' : 'Ascending', icon: Icon(procDesc ? Icons.arrow_downward : Icons.arrow_upward), onPressed: () => setState(() => procDesc = !procDesc)),
          FilterChip(label: const Text('Tree'), selected: tree, onSelected: (v) => setState(() => tree = v)),
        ]),
      ]),
    );
  }

  Widget _procRow(BuildContext context, Nx nx, Map<String, dynamic> p) {
    final pid = '${p['pid']}';
    final sel = selected.contains(pid);
    final depth = (p['depth'] as int?) ?? 0;
    final hot = numOf(p['cpu']) >= 50;
    return InkWell(
      onTap: selecting ? () => setState(() => sel ? selected.remove(pid) : selected.add(pid)) : () => showActions(context, title: '${p['name']} ($pid)', actions: _procActions(p)),
      onLongPress: selecting ? null : () => _procDialog(p),
      child: Padding(
        padding: EdgeInsets.fromLTRB(selecting ? 0 : 12, 5, 8, 5),
        child: Row(children: [
          if (selecting) SelectBox(value: sel, onChanged: (v) => setState(() => v ? selected.add(pid) : selected.remove(pid))),
          if (tree && depth > 0) SizedBox(width: (depth * 10.0).clamp(0, 120)),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text.rich(
                TextSpan(children: [
                  if (tree && depth > 0) TextSpan(text: '└ ', style: TextStyle(color: nx.muted)),
                  TextSpan(text: '${p['name']}', style: const TextStyle(fontWeight: FontWeight.w600)),
                  TextSpan(text: '  $pid · ${p['user']}', style: TextStyle(color: nx.muted, fontSize: 12)),
                ]),
                overflow: TextOverflow.ellipsis,
              ),
              Text('${p['cmd']}', maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 11, color: nx.text2)),
            ]),
          ),
          const SizedBox(width: 6),
          Column(crossAxisAlignment: CrossAxisAlignment.end, children: [
            Text('${numOf(p['cpu']).toStringAsFixed(1)}%', style: TextStyle(fontFamily: mono, fontSize: 12.5, color: hot ? nx.bad : nx.text, fontWeight: hot ? FontWeight.w700 : null)),
            Text('${humanBytes(p['rss'] as num?)} · ${numOf(p['mem']).toStringAsFixed(1)}%', style: TextStyle(fontSize: 11, color: nx.muted)),
            Text('${p['threads']}t · ni ${p['nice']} · ${p['state']}', style: TextStyle(fontSize: 11, color: nx.muted)),
          ]),
        ]),
      ),
    );
  }
}
