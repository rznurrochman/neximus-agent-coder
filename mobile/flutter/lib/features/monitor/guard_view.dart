// The Guard tab of the Monitor (web/js/guard.js): it keeps the Neximus server, its terminals and Neximus alive while
// agents run heavy builds. /api/guard/status every two seconds while shown: gauges, live graphs, the top consumers
// (pause, resume, lower, kill), what is paused, limits per agent (cgroups), the automatic priority rules,
// thresholds, protected apps and the root helper (installed with sudo in /ws/guard/term), what new sessions are
// told, and the history. The guard's events show as messages.
import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../services/linux_api.dart';
import '../services/ui_bits.dart';
import 'mini_chart.dart';

const _live = 360; // the last 12 minutes (one sample every 2 s)
const _thresholdKeys = [
  ('warnRam', 'Warn: RAM %'),
  ('warnSwap', 'Warn: swap %'),
  ('pauseRam', 'Pause: RAM %'),
  ('pauseSwap', 'Pause: swap %'),
  ('pausePsi', 'Pause: memory PSI full'),
  ('resumeRam', 'Resume: RAM %'),
  ('resumeSwap', 'Resume: swap %'),
  ('interval', 'Sample every (s)'),
];

String _num(dynamic v) => v is num ? (v == v.roundToDouble() ? '${v.toInt()}' : '$v') : '${v ?? ''}';

class GuardView extends StatefulWidget {
  const GuardView({super.key});
  @override
  State<GuardView> createState() => _GuardViewState();
}

class _GuardViewState extends State<GuardView> {
  Map<String, dynamic>? data;
  String? error;
  int lastAt = 0;
  // [at, cpu, ram, swap, iowait, psiCpu, psiMem, psiMemFull, psiIo]
  final hist = <List<double>>[];
  final seen = <dynamic>{};
  bool seeded = false, fetching = false;
  List<Map<String, dynamic>>? rules;
  bool rulesDirty = false;
  String? filledFor;
  final tCtl = {for (final k in _thresholdKeys) k.$1: TextEditingController()};
  final pextra = TextEditingController(), pvalue = TextEditingController(), retention = TextEditingController();
  final limitCtl = <String, Map<String, TextEditingController>>{};
  String? tError;
  Map<String, dynamic>? history;
  int historyAt = 0;
  late final VisibleTicker _t = VisibleTicker(const Duration(seconds: 2), _poll);

  Map<String, dynamic> get cfg => asMap(data?['config']);
  Map<String, dynamic> get st => asMap(data?['status']);

  @override
  void initState() {
    super.initState();
    _poll();
    _t.start(() => context, () => mounted);
  }

  @override
  void dispose() {
    _t.stop();
    for (final c in [...tCtl.values, pextra, pvalue, retention, for (final m in limitCtl.values) ...m.values]) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _poll() async {
    if (fetching) return;
    fetching = true;
    try {
      final d = asMap(await apiOf(context).get('/api/guard/status', query: {'since': lastAt}));
      if (!mounted) return;
      data = d;
      error = null;
      for (final p in mapList(asMap(d['status'])['history'])) {
        final at = numOf(p['at']).toInt();
        if (at <= lastAt) continue;
        hist.add([at.toDouble(), numOf(p['cpu']), numOf(p['ram']), numOf(p['swap']), numOf(p['iowait']), numOf(p['psiCpu']), numOf(p['psiMem']), numOf(p['psiMemFull']), numOf(p['psiIo'])]);
        lastAt = at;
      }
      if (hist.length > _live) hist.removeRange(0, hist.length - _live);
      _events(mapList(asMap(d['status'])['events']));
      _fill();
      if (DateTime.now().millisecondsSinceEpoch - historyAt > 15000) _loadHistory();
      setState(() {});
    } catch (e) {
      if (mounted) setState(() => error = '$e');
    } finally {
      fetching = false;
    }
  }

  void _events(List<Map<String, dynamic>> list) {
    for (final e in list.reversed) {
      if (!seen.add(e['id'])) continue;
      if (!seeded) continue;
      final k = e['kind'];
      if (['pause', 'resume', 'kill', 'lower', 'critical', 'warn', 'error'].contains(k)) {
        toast(context, 'Guard: ${e['message']}', error: k == 'critical' || k == 'error');
      }
    }
    seeded = true;
  }

  // the inputs are filled when the settings changed (not while typed in)
  void _fill() {
    final c = cfg;
    final sig = '${c['thresholds']}|${c['interval']}|${c['protectExtra']}|${c['protectValue']}|${c['retentionDays']}';
    if (sig != filledFor) {
      filledFor = sig;
      _fillThresholds(asMap(c['thresholds']), c['interval']);
      pextra.text = strList(c['protectExtra']).join(', ');
      pvalue.text = '${c['protectValue'] ?? ''}';
      retention.text = '${c['retentionDays'] ?? ''}';
    }
    if (rules == null || !rulesDirty) rules = mapList(c['rules']).map((r) => Map<String, dynamic>.from(r)).toList();
    final limits = asMap(c['limits']);
    for (final a in mapList(data?['agents'])) {
      final id = '${a['id']}';
      if (limitCtl.containsKey(id)) continue;
      final l = asMap(limits[id]);
      String v(dynamic x) => x == null || x == 0 ? '' : '$x';
      limitCtl[id] = {
        'cpu': TextEditingController(text: v(l['cpu'])),
        'high': TextEditingController(text: v(l['memHigh'])),
        'max': TextEditingController(text: v(l['memMax'])),
        'io': TextEditingController(text: v(l['io'])),
      };
    }
  }

  void _fillThresholds(Map<String, dynamic> t, dynamic interval) {
    for (final k in _thresholdKeys) {
      tCtl[k.$1]!.text = _num(k.$1 == 'interval' ? interval : t[k.$1]);
    }
    tError = null;
  }

  Future<void> _loadHistory() async {
    historyAt = DateTime.now().millisecondsSinceEpoch;
    try {
      final h = asMap(await apiOf(context).get('/api/guard/history'));
      if (mounted) setState(() => history = h);
    } catch (_) {}
  }

  Future<bool> _save(Map<String, dynamic> body, [String? ok]) async {
    try {
      final r = asMap(await apiOf(context).put('/api/guard/config', body));
      data?['config'] = r['config'];
      if (mounted) toast(context, ok ?? '${r['message'] ?? 'Saved.'}');
      _fill();
      if (mounted) setState(() {});
      return true;
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
      return false;
    }
  }

  Future<void> _send(String cmd, [Map<String, dynamic> extra = const {}]) async {
    final r = await run(context, () => apiOf(context).post('/api/guard/cmd', {'cmd': cmd, ...extra}));
    if (r != null && mounted && '${asMap(r)['message'] ?? ''}'.isNotEmpty) toast(context, '${asMap(r)['message']}');
    _poll();
  }

  Future<void> _switch(String k, bool v) async {
    if (k == 'login') {
      final r = await run(context, () => apiOf(context).post('/api/guard/login', {'on': v}));
      if (r != null && mounted) toast(context, '${asMap(r)['message'] ?? ''}');
      return _poll();
    }
    final ok = await _save({k: v}, k == 'enabled' && v ? 'Starting the guard…' : 'Saved.');
    if (ok && k == 'enabled') Future.delayed(const Duration(milliseconds: 1500), () => mounted ? _poll() : null);
  }

  String _agentName(dynamic unit) =>
      '${mapList(st['agents']).where((a) => a['unit'] == unit).firstOrNull?['name'] ?? mapList(data?['agents']).where((a) => a['unit'] == unit).firstOrNull?['name'] ?? unit}';

  Future<void> _processDialog(Map<String, dynamic> p) async {
    final running = asMap(st['engine'])['observer'] == false;
    if (!running) return toast(context, 'The guard is not running: start it first.', error: true);
    if (p['own'] != true) return toast(context, 'That is another user\'s process: the guard leaves it alone.', error: true);
    if (p['cli'] == true || p['protected'] == true) return toast(context, '${p['name']} is an agent\'s CLI or a protected app: the guard never touches it.');
    final r = await choose(
      context,
      title: 'Process ${p['pid']}: ${p['name']}',
      content: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('${p['cmd'] ?? ''}', style: const TextStyle(fontFamily: mono, fontSize: 12)),
        const Gap(8),
        Text(
          'CPU ${numOf(p['cpu']).round()}% · ${humanBytes(p['rss'] as num?)} · nice ${p['nice']} · oom_score_adj ${p['oom']}${p['agentName'] != null ? ' · agent ${p['agentName']}' : ''}. Pause stops it and everything it started (a whole build) until you resume it.',
          style: TextStyle(color: Nx.of(context).text2, fontSize: 13),
        ),
      ]),
      buttons: [
        (p['paused'] == true ? 'resume' : 'pause', p['paused'] == true ? 'Resume' : 'Pause', false),
        ('lower', 'Lower priority', false),
        ('kill', 'Kill…', true),
      ],
    );
    if (r == null || !mounted) return;
    if (r == 'kill' && !await confirm(context, 'Kill this process?', message: '${p['name']} (pid ${p['pid']}) and every process it started get SIGTERM, then SIGKILL after 5 s. Unsaved work in them is lost.', ok: 'Kill', danger: true)) return;
    _send(r, {'pid': p['pid'], 'start': p['start']});
  }

  Future<void> _helper(String op) async {
    final install = op == 'install';
    final ok = await confirm(
      context,
      install ? 'Install the root helper?' : 'Uninstall the root helper?',
      message: install
          ? 'With sudo, in a terminal: the helper is copied to /usr/local/libexec (root:root, 0755) and a polkit policy is written (root:root, 0644; your active local session may run the helper without a password). The helper only sets oom_score_adj of one of your own processes, from -900 to 1000. Uninstall removes both files.'
          : 'With sudo, in a terminal: the helper and its polkit policy are removed. The protected apps keep their oom_score_adj until they restart.',
      ok: install ? 'Install' : 'Uninstall',
      danger: !install,
    );
    if (!ok || !mounted) return;
    final r = await run(context, () => apiOf(context).post('/api/guard/helper', {'op': op}));
    if (r == null || !mounted) return;
    await Navigator.of(context).push(MaterialPageRoute(
      builder: (_) => NxPage(title: '${asMap(r)['title'] ?? 'Root helper'}', body: const ServerTerminal(path: '/ws/guard/term')),
    ));
    _poll();
  }

  Future<void> _clearHistory() async {
    final r = await run(context, () => apiOf(context).delete('/api/guard/history'));
    if (r == null || !mounted) return;
    final removed = asMap(r)['removed'] as List? ?? const [];
    if (removed.isEmpty) return toast(context, 'The history is empty.');
    _loadHistory();
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(
      content: Text('History cleared (${plural(removed.length, 'event')})'),
      action: SnackBarAction(
        label: 'Undo',
        onPressed: () async {
          await AppState.instance.api?.post('/api/guard/history/restore', {'events': removed}).catchError((_) => null);
          _loadHistory();
        },
      ),
    ));
  }

  // ---------- view ----------

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    if (data == null) {
      return error != null ? ErrorView(error: error!, onRetry: _poll) : const LoadingView();
    }
    return RefreshIndicator(
      onRefresh: _poll,
      child: ListView(
        padding: EdgeInsets.only(bottom: 40 + MediaQuery.viewInsetsOf(context).bottom),
        children: [
          _head(context, nx),
          _gauges(context, nx),
          _graphs(context, nx),
          _top(context, nx),
          _agents(context, nx),
          _rules(context, nx),
          _thresholds(context, nx),
          _protect(context, nx),
          _tell(context, nx),
          _history(context, nx),
        ],
      ),
    );
  }

  Widget _switchTile(String key, String label, {String? subtitle}) => SwitchListTile(
        contentPadding: EdgeInsets.zero,
        dense: true,
        title: Text(label),
        subtitle: subtitle == null ? null : Text(subtitle),
        value: key == 'login' ? asMap(data)['login'] == true : cfg[key] == true,
        onChanged: (v) => _switch(key, v),
      );

  Widget _head(BuildContext context, Nx nx) {
    final e = asMap(st['engine']);
    final running = e['observer'] == false;
    final enabled = (e['enabled'] ?? true) == true && cfg['enabled'] == true;
    final level = '${st['level'] ?? ''}';
    final color = !(running && enabled) ? nx.muted : (level == 'critical' ? nx.bad : (level == 'warn' ? nx.warn : nx.good));
    final headline = !enabled
        ? 'The guard is off'
        : !running
            ? 'The guard is not running'
            : level == 'critical'
                ? 'Memory is critical'
                : level == 'warn'
                    ? 'Memory is running out'
                    : 'All good: the server has room';
    final engine = running
        ? 'Running ${e['host'] == 'daemon' ? 'in the terminal daemon (keeps watching with no page open)' : 'in the Neximus server (the terminal daemon could not run it)'} · pid ${e['pid']} · every ${_num(e['interval'])} s · its own use ${numOf(e['cpu']).toStringAsFixed(1)}% CPU, ${humanBytes(e['rss'] as num? ?? 0)} · ${e['procs']} processes, ${e['heavy']} of them builds${e['sandbox'] != null ? ' · sandbox: only below pid ${e['sandbox']}' : ''}'
        : enabled
            ? 'Shown from this page only: nothing is lowered, protected or paused until the guard runs.'
            : 'Turn it on to lower builds, protect the server and pause builds when memory is critical.';
    final paused = mapList(st['paused']);
    final t = asMap(cfg['thresholds']);
    return Section(children: [
      Row(children: [
        Icon(Icons.shield_outlined, color: color),
        const SizedBox(width: 8),
        Expanded(child: Text(headline, style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600))),
        Switch(value: cfg['enabled'] == true, onChanged: (v) => _switch('enabled', v)),
      ]),
      const Gap(4),
      Text(error ?? engine, style: TextStyle(color: error != null ? nx.bad : nx.muted, fontSize: 12.5)),
      if (!running || paused.isNotEmpty) ...[
        const Gap(8),
        Wrap(spacing: 8, runSpacing: 8, children: [
          if (!running)
            FilledButton.icon(
              onPressed: () async {
                final r = await run(context, () => apiOf(context).post('/api/guard/start'));
                if (r != null && context.mounted) toast(context, '${asMap(r)['message'] ?? ''}');
                Future.delayed(const Duration(seconds: 2), () => mounted ? _poll() : null);
              },
              icon: const Icon(Icons.play_arrow),
              label: const Text('Start the guard'),
            ),
          if (paused.isNotEmpty) OutlinedButton.icon(onPressed: () => _send('resumeAll'), icon: const Icon(Icons.play_arrow), label: const Text('Resume all')),
        ]),
      ],
      if (paused.isNotEmpty) ...[
        const Gap(8),
        NoteBox(
          'Paused: ${paused.map((p) => '${p['name'] ?? '?'} (pid ${p['pid']}${p['agent'] != null ? ', agent ${_agentName(p['agent'])}' : ''})').join(', ')}. They continue by themselves, oldest first, when RAM is below ${numOf(t['resumeRam']).round()}% and swap below ${numOf(t['resumeSwap']).round()}%.',
          icon: Icons.pause_circle_outline,
          color: nx.warn,
        ),
        for (final p in paused)
          ListTile(
            contentPadding: EdgeInsets.zero,
            leading: Icon(Icons.pause, color: nx.bad),
            title: Text('${p['name'] ?? '?'} (pid ${p['pid']})${p['agent'] != null ? ' · agent ${_agentName(p['agent'])}' : ''}'),
            subtitle: Text('${(p['members'] as List? ?? const []).length} processes ${p['cgroup'] is String ? 'cgroup frozen' : 'stopped'} ${stamp(p['at'])} · ${humanBytes(p['rss'] as num? ?? 0)} · ${p['auto'] == true ? 'by the guard' : 'by hand'}'),
            trailing: TextButton(onPressed: () => _send('resume', {'pid': p['pid']}), child: const Text('Resume')),
          ),
      ],
    ]);
  }

  Widget _gauges(BuildContext context, Nx nx) {
    final n = asMap(st['now']);
    final t = asMap(cfg['thresholds']);
    double f(String k) => numOf(n[k]);
    int grade(double v, double yellow, double red) => v >= red ? 2 : (v >= yellow ? 1 : 0);
    final levels = [nx.good, nx.warn, nx.bad];
    final io = f('psiIo') > f('iowait') ? f('psiIo') : f('iowait');
    Widget g(String label, double value, String text, String sub, int level) => Container(
          padding: const EdgeInsets.all(10),
          decoration: BoxDecoration(color: nx.panel, borderRadius: BorderRadius.circular(10), border: Border.all(color: levels[level].withValues(alpha: 0.5))),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              Expanded(child: Text(label, style: TextStyle(color: nx.text2, fontSize: 12.5), overflow: TextOverflow.ellipsis)),
              Text(text, style: TextStyle(fontWeight: FontWeight.w700, color: levels[level])),
            ]),
            const Gap(6),
            MeterBar(value, color: levels[level]),
            const Gap(4),
            Text(sub, style: TextStyle(color: nx.muted, fontSize: 11.5), overflow: TextOverflow.ellipsis),
          ]),
        );
    return AdaptiveGrid(minItemWidth: 165, spacing: 8, padding: const EdgeInsets.fromLTRB(12, 4, 12, 4), children: [
      g('CPU', f('cpu'), '${f('cpu').round()}%', '${st['cores'] ?? 1} cores · IO wait ${f('iowait').round()}%', grade(f('cpu'), 75, 95)),
      g('Memory', f('ram'), '${f('ram').round()}%', '${humanBytes(f('ramUsed'))} of ${humanBytes(f('ramTotal'))}', grade(f('ram'), numOf(t['resumeRam'], 70), numOf(t['warnRam'], 85))),
      g('Swap', f('swap'), '${f('swap').round()}%', f('swapTotal') > 0 ? '${humanBytes(f('swapUsed'))} of ${humanBytes(f('swapTotal'))}' : 'no swap', grade(f('swap'), numOf(t['resumeSwap'], 50), numOf(t['warnSwap'], 80))),
      g('Disk IO', io, '${io.round()}%', '▼ ${rateText(f('diskR'))}  ▲ ${rateText(f('diskW'))}', grade(io, 10, 40)),
      g('CPU pressure', f('psiCpu'), '${f('psiCpu').toStringAsFixed(1)}%', 'some, avg10', grade(f('psiCpu'), 20, 60)),
      g('Memory pressure', f('psiMem'), '${f('psiMem').toStringAsFixed(1)}%', 'full ${f('psiMemFull').toStringAsFixed(1)}% · pause > ${_num(t['pausePsi'])}', grade(f('psiMemFull'), numOf(t['pausePsi'], 20) / 2, numOf(t['pausePsi'], 20))),
      g('IO pressure', f('psiIo'), '${f('psiIo').toStringAsFixed(1)}%', 'full ${f('psiIoFull').toStringAsFixed(1)}%', grade(f('psiIo'), 10, 40)),
    ]);
  }

  Widget _graphs(BuildContext context, Nx nx) {
    ChartSeries s(String label, Color c, int i) => ChartSeries(label, c, [for (final h in hist) (h[0].toInt(), h[i])]);
    var psiMax = 5.0;
    for (final h in hist) {
      for (final v in h.skip(5)) {
        if (v > psiMax) psiMax = v;
      }
    }
    return Section(title: 'Live', trailing: Text('the last 12 minutes', style: TextStyle(color: nx.muted, fontSize: 12)), children: [
      MiniChart(series: [s('CPU', MonColors.cpu, 1), s('RAM', MonColors.mem, 2), s('Swap', MonColors.swap, 3), s('IO wait', MonColors.write, 4)], max: 100, format: (v) => '${v.round()}%'),
      const Gap(10),
      MiniChart(
        series: [s('CPU some', MonColors.cpu, 5), s('Memory some', MonColors.mem, 6), s('Memory full', MonColors.full, 7), s('IO some', MonColors.tx, 8)],
        max: (psiMax * 1.15).ceilToDouble().clamp(5, 100),
        format: (v) => '${v.toStringAsFixed(0)}% PSI',
      ),
    ]);
  }

  Widget _top(BuildContext context, Nx nx) {
    final top = mapList(st['top'])..sort((a, b) => (numOf(b['cpu']) * 1e9 + numOf(b['rss']) / 1e3).compareTo(numOf(a['cpu']) * 1e9 + numOf(a['rss']) / 1e3));
    String who(Map<String, dynamic> p) {
      final a = '${p['agentName'] ?? ''}', pr = '${p['project'] ?? ''}';
      if (a.isNotEmpty && pr.isNotEmpty) return '$a · $pr';
      if (a.isNotEmpty || pr.isNotEmpty) return a.isNotEmpty ? a : pr;
      return p['own'] == true ? '–' : '(other user)';
    }

    String state(Map<String, dynamic> p) => p['paused'] == true
        ? 'paused'
        : p['cli'] == true
            ? 'agent CLI'
            : p['protected'] == true
                ? 'protected'
                : p['rule'] != null
                    ? 'rule ${p['rule']}'
                    : '${p['state'] ?? ''}';
    return Section(
      title: 'Top consumers',
      children: [
        Text('By CPU and by memory, with their agent or project. Tap a process to pause or resume its build, lower its priority, or kill it (asks first).', style: TextStyle(color: nx.muted, fontSize: 12.5)),
        const Gap(6),
        for (final p in top)
          InkWell(
            onTap: () => _processDialog(p),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 6),
              child: Row(children: [
                Expanded(
                  child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                    Text.rich(TextSpan(children: [
                      TextSpan(text: '${p['name']}', style: TextStyle(fontWeight: FontWeight.w600, color: p['own'] == true && p['cli'] != true && p['protected'] != true ? nx.text : nx.text2)),
                      TextSpan(text: '  ${p['pid']} · ${who(p)}', style: TextStyle(color: nx.muted, fontSize: 12)),
                    ]), overflow: TextOverflow.ellipsis),
                    Text(
                      '${p['own'] == true ? 'disk ${rateText(p['ioR'])} / ${rateText(p['ioW'])} · ' : ''}ni ${p['nice'] ?? ''} · oom ${p['oom'] ?? '–'}${state(p).isNotEmpty ? ' · ${state(p)}' : ''}',
                      style: TextStyle(fontSize: 11.5, color: p['paused'] == true ? nx.bad : (p['cli'] == true || p['protected'] == true ? nx.good : nx.muted)),
                      overflow: TextOverflow.ellipsis,
                    ),
                  ]),
                ),
                const SizedBox(width: 8),
                Column(crossAxisAlignment: CrossAxisAlignment.end, children: [
                  Text('${numOf(p['cpu']).round()}%', style: TextStyle(fontFamily: mono, fontWeight: FontWeight.w600, color: numOf(p['cpu']) >= 90 ? nx.warn : nx.text)),
                  Text(humanBytes(p['rss'] as num? ?? 0), style: TextStyle(fontSize: 11.5, color: nx.muted)),
                ]),
              ]),
            ),
          ),
      ],
    );
  }

  Widget _agents(BuildContext context, Nx nx) {
    final support = asMap(st['cgroups']);
    final agents = mapList(data?['agents']);
    return Section(
      title: 'Limits per agent',
      children: [
        _switchTile('cgroups', 'Run agents in their own cgroup'),
        Text('${support['note'] ?? ''}${cfg['cgroups'] == true ? '' : ' Off: new terminals start as before.'}', style: TextStyle(color: nx.muted, fontSize: 12.5)),
        const Gap(4),
        Text('CPU: percent of the whole machine. RAM high: above it the agent is slowed and pushed to swap; RAM max: it is not given more. IO weight: 1 to 10000 (100 is normal). Empty or 0: no limit. Applied live to the agent\'s terminals and the next ones.',
            style: TextStyle(color: nx.muted, fontSize: 12.5)),
        const Gap(8),
        if (agents.isEmpty) Text('No agents yet (Workspace: + Add agent).', style: TextStyle(color: nx.muted)),
        for (final a in agents) _agentLimits(context, nx, a, support),
      ],
    );
  }

  Widget _agentLimits(BuildContext context, Nx nx, Map<String, dynamic> a, Map<String, dynamic> support) {
    final id = '${a['id']}';
    final ctl = limitCtl[id]!;
    final u = mapList(st['agents']).where((x) => x['unit'] == a['unit']).firstOrNull;
    final use = u?['running'] == true
        ? '${numOf(u!['cpu']).toStringAsFixed(1)}% CPU · ${humanBytes(u['mem'] as num? ?? 0)} · disk ▼ ${rateText(u['ioR'])} ▲ ${rateText(u['ioW'])}'
        : (support['ok'] == true ? 'not running in its cgroup' : 'no cgroup on this machine');
    Widget f(String k, String label) => TextField(controller: ctl[k], keyboardType: TextInputType.number, decoration: InputDecoration(labelText: label, hintText: 'none'));
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('${a['name']}', style: const TextStyle(fontWeight: FontWeight.w600)),
        Text(use, style: TextStyle(color: nx.muted, fontSize: 12)),
        const Gap(6),
        LayoutBuilder(builder: (context, c) {
          final cols = c.maxWidth >= 560 ? 4 : 2;
          final w = (c.maxWidth - (cols - 1) * 8) / cols;
          return Wrap(spacing: 8, runSpacing: 8, children: [
            SizedBox(width: w, child: f('cpu', 'CPU %')),
            SizedBox(width: w, child: f('high', 'RAM high MB')),
            SizedBox(width: w, child: f('max', 'RAM max MB')),
            SizedBox(width: w, child: f('io', 'IO weight')),
          ]);
        }),
        Align(
          alignment: Alignment.centerRight,
          child: TextButton(
            onPressed: () async {
              final r = await run(context, () => apiOf(context).post('/api/guard/limits', {'agentId': id, 'cpu': ctl['cpu']!.text.trim(), 'high': ctl['high']!.text.trim(), 'max': ctl['max']!.text.trim(), 'io': ctl['io']!.text.trim()}));
              if (r != null && context.mounted) toast(context, '${asMap(r)['message'] ?? 'Saved.'}');
              _poll();
            },
            child: const Text('Apply'),
          ),
        ),
      ]),
    );
  }

  Widget _rules(BuildContext context, Nx nx) {
    final list = rules ?? [];
    Widget chip(Map<String, dynamic> r, String k, String label) => FilterChip(
          visualDensity: VisualDensity.compact,
          label: Text(label),
          selected: r[k] == true,
          onSelected: (v) => setState(() {
            r[k] = v;
            rulesDirty = true;
          }),
        );
    return Section(
      title: 'Automatic priority',
      children: [
        _switchTile('autoPriority', 'On'),
        Text('Your processes named by a rule get nice 19, ionice idle and oom_score_adj 1000 (the OOM killer ends them first). Name: * and ? work, matched on the process and its program file. Only when the command holds: comma separated words (empty: always). Pause: may be paused when memory is critical.',
            style: TextStyle(color: nx.muted, fontSize: 12.5)),
        const Gap(8),
        for (var i = 0; i < list.length; i++)
          Container(
            key: ObjectKey(list[i]),
            margin: const EdgeInsets.only(bottom: 8),
            padding: const EdgeInsets.all(8),
            decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(10)),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Row(children: [
                Switch(value: list[i]['on'] == true, onChanged: (v) => setState(() {
                      list[i]['on'] = v;
                      rulesDirty = true;
                    })),
                const SizedBox(width: 6),
                Expanded(
                  child: TextFormField(
                    initialValue: '${list[i]['pattern'] ?? ''}',
                    autocorrect: false,
                    decoration: const InputDecoration(labelText: 'Name', hintText: 'e.g. rustc or ld.*'),
                    onChanged: (v) {
                      list[i]['pattern'] = v;
                      rulesDirty = true;
                    },
                  ),
                ),
                IconButton(
                  icon: Icon(Icons.close, color: nx.bad),
                  tooltip: 'Remove this rule (saved with Save rules)',
                  onPressed: () {
                    final gone = list.removeAt(i);
                    setState(() => rulesDirty = true);
                    ScaffoldMessenger.of(context).showSnackBar(SnackBar(
                      content: Text('${'${gone['pattern'] ?? ''}'.isNotEmpty ? 'Rule "${gone['pattern']}"' : 'Empty rule'} removed (Save rules keeps it so)'),
                      action: SnackBarAction(label: 'Undo', onPressed: () => setState(() => list.insert(i.clamp(0, list.length), gone))),
                    ));
                  },
                ),
              ]),
              const Gap(6),
              TextFormField(
                initialValue: '${list[i]['args'] ?? ''}',
                autocorrect: false,
                decoration: const InputDecoration(labelText: 'Only when the command holds… (optional)'),
                onChanged: (v) {
                  list[i]['args'] = v;
                  rulesDirty = true;
                },
              ),
              const Gap(6),
              Wrap(spacing: 6, runSpacing: 4, children: [chip(list[i], 'nice', 'nice 19'), chip(list[i], 'ionice', 'ionice idle'), chip(list[i], 'oom', 'OOM first'), chip(list[i], 'pause', 'Pause')]),
            ]),
          ),
        Wrap(spacing: 8, runSpacing: 8, children: [
          OutlinedButton.icon(
            onPressed: () => setState(() {
              list.add({'pattern': '', 'args': '', 'on': true, 'nice': true, 'ionice': true, 'oom': true, 'pause': true});
              rules = list;
              rulesDirty = true;
            }),
            icon: const Icon(Icons.add, size: 18),
            label: const Text('Add rule'),
          ),
          OutlinedButton(
            onPressed: () async {
              if (!await confirm(context, 'Reset the rules?', message: 'The rules go back to the defaults (builds, linkers and language servers). Your own rules are removed when you save.', ok: 'Reset')) return;
              setState(() {
                rules = mapList(asMap(data?['defaults'])['rules']).map((r) => Map<String, dynamic>.from(r)).toList();
                rulesDirty = true;
              });
            },
            child: const Text('Reset to the defaults'),
          ),
          FilledButton(
            onPressed: () async {
              final keep = list.where((r) => '${r['pattern'] ?? ''}'.trim().isNotEmpty).toList();
              if (await _save({'rules': keep}, 'Rules saved.')) {
                rulesDirty = false;
                setState(() => rules = mapList(cfg['rules']).map((r) => Map<String, dynamic>.from(r)).toList());
              }
            },
            child: const Text('Save rules'),
          ),
        ]),
      ],
    );
  }

  Widget _thresholds(BuildContext context, Nx nx) {
    return Section(title: 'Thresholds', children: [
      Text('Warn: a notification and a badge. Pause: the youngest build tree is stopped (SIGSTOP, or its cgroup frozen), one more every 5 s while it stays critical. Resume: below both lines for 6 s, oldest first, one every 8 s. Nothing is ever killed by the guard.',
          style: TextStyle(color: nx.muted, fontSize: 12.5)),
      const Gap(8),
      LayoutBuilder(builder: (context, c) {
        final cols = c.maxWidth >= 560 ? 4 : 2;
        final w = (c.maxWidth - (cols - 1) * 8) / cols;
        return Wrap(spacing: 8, runSpacing: 8, children: [
          for (final k in _thresholdKeys)
            SizedBox(width: w, child: TextField(controller: tCtl[k.$1], keyboardType: const TextInputType.numberWithOptions(decimal: true), decoration: InputDecoration(labelText: k.$2))),
        ]);
      }),
      const Gap(4),
      _switchTile('autoPause', 'Pause builds when critical'),
      _switchTile('notify', 'Desktop notifications (on the server)'),
      _switchTile('login', 'Start the guard at login'),
      if (tError != null) Text(tError!, style: TextStyle(color: nx.bad)),
      const Gap(6),
      Wrap(spacing: 8, runSpacing: 8, children: [
        OutlinedButton(onPressed: () => setState(() => _fillThresholds(asMap(asMap(data?['defaults'])['thresholds']), asMap(data?['defaults'])['interval'])), child: const Text('Defaults')),
        FilledButton(
          onPressed: () async {
            double? read(String k) => double.tryParse(tCtl[k]!.text.trim().replaceAll(',', '.'));
            final keys = _thresholdKeys.where((k) => k.$1 != 'interval').map((k) => k.$1);
            final t = {for (final k in keys) k: read(k)};
            if (t.values.any((v) => v == null || v < 1 || v > 100)) return setState(() => tError = 'Each threshold is a number from 1 to 100.');
            try {
              final r = asMap(await apiOf(context).put('/api/guard/config', {'thresholds': t, 'interval': read('interval') ?? 1.5}));
              data?['config'] = r['config'];
              if (!context.mounted) return;
              toast(context, '${r['message'] ?? 'Saved.'}');
              setState(() {
                tError = null;
                _fill();
              });
            } catch (e) {
              setState(() => tError = '$e');
            }
          },
          child: const Text('Save'),
        ),
      ]),
    ]);
  }

  Widget _protect(BuildContext context, Nx nx) {
    final running = mapList(st['protected']).map((p) => '${p['name'] ?? '?'} ${p['pid']} (oom ${p['oom'] ?? '?'})').toList()..sort();
    final h = '${st['helper'] ?? ''}';
    final label = '${st['helperLabel'] ?? h}';
    final hColor = h == 'installed' ? nx.good : (h == 'unsafe' ? nx.bad : nx.warn);
    final perr = st['protectError'];
    return Section(title: 'Protected apps', children: [
      _switchTile('protect', 'Protect from the OOM killer'),
      Text('Neximus and its daemon, terminals (kitty, konsole, foot, alacritty...), the compositor and desktop shell (Hyprland, waybar, plasmashell, gnome-shell...) and the names below get a low oom_score_adj, so the kernel ends a build before them. Lowering it needs root: install the helper once.',
          style: TextStyle(color: nx.muted, fontSize: 12.5)),
      const Gap(6),
      Text(running.isEmpty ? 'None of them runs now.' : 'Running now: ${running.take(40).join(' · ')}', style: TextStyle(color: nx.text2, fontSize: 12.5)),
      const Gap(8),
      TextField(controller: pextra, autocorrect: false, decoration: const InputDecoration(labelText: 'More apps (comma separated, * works)')),
      const Gap(8),
      TextField(controller: pvalue, keyboardType: const TextInputType.numberWithOptions(signed: true), decoration: const InputDecoration(labelText: 'oom_score_adj (-900 to 0)')),
      Align(
        alignment: Alignment.centerRight,
        child: TextButton(onPressed: () => _save({'protectExtra': pextra.text, 'protectValue': pvalue.text.trim()}, 'Protected apps saved.'), child: const Text('Save')),
      ),
      const Divider(),
      Row(children: [
        const Expanded(child: Text('Root helper', style: TextStyle(fontWeight: FontWeight.w600))),
        Flexible(child: StatusChip(label, color: hColor)),
      ]),
      if (perr != null) Padding(padding: const EdgeInsets.only(top: 6), child: Text('Protecting failed: $perr. The guard tries again in 30 minutes.', style: TextStyle(color: nx.bad, fontSize: 12.5))),
      const Gap(6),
      Text('It accepts one command only: set oom_score_adj of pid P to V, for a process of yours (checked against PKEXEC_UID) and V from -900 to 1000. It runs through pkexec; a polkit rule lets your active local session use it without a password. The files and commands:',
          style: TextStyle(color: nx.muted, fontSize: 12.5)),
      const Gap(6),
      MonoBlock('${data?['helperFiles'] ?? ''}', maxHeight: 220),
      const Gap(8),
      Wrap(spacing: 8, children: [
        if (h != 'installed') FilledButton(onPressed: () => _helper('install'), child: const Text('Install…')),
        if (h != 'missing') OutlinedButton(style: OutlinedButton.styleFrom(foregroundColor: nx.bad), onPressed: () => _helper('uninstall'), child: const Text('Uninstall…')),
        if (data?['helperSession'] == true)
          OutlinedButton.icon(
            onPressed: () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => const NxPage(title: 'Root helper', body: ServerTerminal(path: '/ws/guard/term')))),
            icon: const Icon(Icons.terminal, size: 18),
            label: const Text('Its terminal'),
          ),
      ]),
    ]);
  }

  Widget _tell(BuildContext context, Nx nx) => Section(title: 'Tell the agents', children: [
        _switchTile('tellEnv', 'Size builds for new agent sessions'),
        _switchTile('tellType', 'Type a notice in its prompt'),
        Text('${data?['env'] ?? ''}', style: TextStyle(color: nx.muted, fontSize: 12.5, fontFamily: mono)),
      ]);

  Widget _history(BuildContext context, Nx nx) {
    final h = history;
    final days = (h?['days'] as num?)?.toInt() ?? 0;
    final warn = (h?['warn'] as List? ?? const []).map((v) => numOf(v)).toList().reversed.toList();
    final pause = (h?['pause'] as List? ?? const []).map((v) => numOf(v)).toList().reversed.toList();
    final events = mapList(h?['events']);
    Color kindColor(dynamic k) => switch (k) { 'pause' || 'critical' => nx.bad, 'warn' => nx.warn, 'resume' => nx.good, _ => nx.text2 };
    return Section(
      title: 'History',
      trailing: h == null ? null : Text('${h['count']} events in the last $days days', style: TextStyle(color: nx.muted, fontSize: 12)),
      children: [
        Row(children: [
          Expanded(child: TextField(controller: retention, keyboardType: TextInputType.number, decoration: const InputDecoration(labelText: 'Keep (days)'))),
          const SizedBox(width: 8),
          TextButton(onPressed: () async {
            await _save({'retentionDays': retention.text.trim()}, 'Saved.');
            _loadHistory();
          }, child: const Text('Save')),
          TextButton(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: _clearHistory, child: const Text('Clear')),
        ]),
        if (warn.length > 1) ...[
          const Gap(8),
          MiniChart(
            series: [
              ChartSeries('Warnings', MonColors.tx, [for (var i = 0; i < warn.length; i++) (i, warn[i])]),
              ChartSeries('Pauses', MonColors.full, [for (var i = 0; i < pause.length; i++) (i, pause[i])]),
            ],
            height: 80,
            format: (v) => '${v.round()} a day',
          ),
          Row(children: [Text('${days - 1} days ago', style: TextStyle(color: nx.muted, fontSize: 11)), const Spacer(), Text('today', style: TextStyle(color: nx.muted, fontSize: 11))]),
        ],
        const Gap(8),
        if (events.isEmpty) Text('Nothing happened yet: no warning, no pause.', style: TextStyle(color: nx.muted)),
        for (final e in events.take(100))
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Wrap(spacing: 8, children: [
                Text(stamp(e['at']), style: TextStyle(color: nx.muted, fontSize: 12)),
                Text('${e['kind']}', style: TextStyle(color: kindColor(e['kind']), fontSize: 12, fontWeight: FontWeight.w600)),
                Text('RAM ${numOf(e['ram']).round()}% · swap ${numOf(e['swap']).round()}%', style: TextStyle(color: nx.muted, fontSize: 12)),
              ]),
              Text('${e['message']}', style: const TextStyle(fontSize: 13)),
            ]),
          ),
      ],
    );
  }
}

