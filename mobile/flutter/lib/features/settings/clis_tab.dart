// Settings > Agent CLIs (web/js/clis.js): which AI CLIs are installed on the server, and Install / Update for each:
// the installer runs on the server in a terminal of its own (/ws/install?id=<cli>), shown here on its own page.
// GET /api/clis(?refresh=1) → {checkedAt, checking, clis: {key: {label, command, docs, install, path, version,
// installer: {state, exitCode, hasOutput}}}}; POST /api/clis/{key}/install | stop → the same.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'common.dart';

class ClisTab extends StatefulWidget {
  const ClisTab({super.key});
  @override
  State<ClisTab> createState() => _ClisTabState();
}

class _ClisTabState extends State<ClisTab> with AutomaticKeepAliveClientMixin {
  // (the tab keeps its state while another tab is shown)
  @override
  bool get wantKeepAlive => true;

  Map<String, dynamic>? _view;
  Map<String, dynamic> _types = {};
  Object? _error;
  bool _refreshing = false;
  Timer? _poll;

  Api get _api => apiOf(context);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => _start());
  }

  @override
  void dispose() {
    _poll?.cancel();
    super.dispose();
  }

  Future<void> _start() async {
    try {
      final meta = asMap(await _api.get('/api/meta'));
      _types = asMap(meta['types']);
    } catch (_) {}
    await _load();
    // (then a fresh look, as the web: the first answer may be an old one)
    await _refresh();
  }

  Future<void> _load() async {
    try {
      final v = asMap(await _api.get('/api/clis'));
      if (!mounted) return;
      setState(() {
        _view = v;
        _error = null;
      });
      _followRuns();
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  Future<void> _refresh() async {
    if (_refreshing) return;
    setState(() => _refreshing = true);
    try {
      final v = asMap(await _api.get('/api/clis', query: {'refresh': '1'}));
      if (mounted) setState(() => _view = v);
      _followRuns();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => _refreshing = false);
    }
  }

  bool _running(Map<String, dynamic> c) {
    final st = '${asMap(c['installer'])['state'] ?? 'stopped'}';
    return st == 'running' || st == 'stopping';
  }

  /// While an installer runs the list is read again every 2 s (only while shown and in the foreground).
  void _followRuns() {
    final any = asMap(_view?['clis']).values.any((c) => _running(asMap(c)));
    if (any && _poll == null) {
      _poll = Timer.periodic(const Duration(seconds: 2), (_) {
        if (!mounted) return;
        if (AppState.instance.foreground && TickerMode.valuesOf(context).enabled) _load();
      });
    } else if (!any) {
      _poll?.cancel();
      _poll = null;
    }
  }

  Future<void> _act(String key, String act) async {
    final r = await run(context, () => _api.post('/api/clis/${Uri.encodeComponent(key)}/$act'));
    if (r == null || !mounted) return;
    setState(() => _view = asMap(r));
    _followRuns();
    if (act == 'install') _openTerminal(key);
  }

  void _openTerminal(String key) {
    final c = asMap(asMap(_view?['clis'])[key]);
    Navigator.of(context).push(MaterialPageRoute(
      builder: (_) => _InstallerPage(cliKey: key, label: '${c['label'] ?? key}', onStop: () => _act(key, 'stop')),
    )).then((_) => _load());
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final nx = Nx.of(context);
    if (_view == null && _error == null) return const LoadingView();
    if (_view == null) return ErrorView(error: _error!, onRetry: _load);
    final clis = asMap(_view!['clis']);
    final checking = _view!['checking'] == true && _view!['checkedAt'] == null;
    return RefreshIndicator(
      onRefresh: _refresh,
      child: SettingsList(children: [
        Section(
          title: 'Agent CLIs',
          trailing: TextButton.icon(
            onPressed: _refreshing ? null : _refresh,
            icon: _refreshing ? const SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.refresh, size: 18),
            label: const Text('Check again'),
          ),
          children: [
            const Hint('Install or update the AI CLIs your agents run. The installer runs in a terminal of the server; it may ask for input there.'),
            if (clis.isEmpty) const EmptyState(icon: Icons.smart_toy_outlined, title: 'No CLIs'),
            for (final e in clis.entries) _row(context, e.key, asMap(e.value), checking, nx),
          ],
        ),
      ]),
    );
  }

  Widget _row(BuildContext context, String key, Map<String, dynamic> c, bool checking, Nx nx) {
    final inst = asMap(c['installer']);
    final st = '${inst['state'] ?? 'stopped'}';
    final running = st == 'running' || st == 'stopping';
    final ended = st == 'exited' || st == 'stopped';
    final code = inst['exitCode'];
    final failed = st == 'exited' && code != null && code != 0;
    final path = (c['path'] ?? '').toString();
    final colorHex = '${asMap(_types[key])['color'] ?? ''}';
    final color = _hex(colorHex) ?? nx.muted;
    final install = '${c['install'] ?? ''}'.split('\n').last;
    final status = running
        ? StatusChip('installing…', color: nx.warn)
        : path.isNotEmpty
            ? StatusChip('${(c['version'] ?? '').toString().isEmpty ? 'installed' : c['version']}', color: nx.good)
            : checking
                ? const StatusChip('checking…')
                : StatusChip('not installed', color: nx.bad);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 6),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          Container(width: 10, height: 10, decoration: BoxDecoration(color: color, shape: BoxShape.circle)),
          const SizedBox(width: 10),
          Expanded(
            child: Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
              Text('${c['label'] ?? key}', style: const TextStyle(fontWeight: FontWeight.w600)),
              Text('${c['command'] ?? ''}', style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text2)),
              status,
              if (failed) StatusChip('installer failed (exit $code)', color: nx.bad),
            ]),
          ),
        ]),
        if (install.isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(left: 20, top: 4),
            child: Text(install, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted)),
          ),
        if (path.isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(left: 20, top: 2),
            child: Text(path, maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 11.5, color: nx.muted)),
          ),
        Padding(
          padding: const EdgeInsets.only(left: 12),
          child: Buttons([
            if ((ended && inst['hasOutput'] == true) || running)
              OutlinedButton(onPressed: () => _openTerminal(key), child: Text(running ? 'Show' : 'Log')),
            if (running)
              FilledButton.tonal(onPressed: () => _act(key, 'stop'), child: Text('Stop', style: TextStyle(color: nx.bad)))
            else if (path.isNotEmpty)
              OutlinedButton(onPressed: () => _act(key, 'install'), child: const Text('Update'))
            else
              FilledButton(onPressed: () => _act(key, 'install'), child: const Text('Install')),
          ]),
        ),
        const Divider(height: 14),
      ]),
    );
  }

  static Color? _hex(String h) {
    final v = h.startsWith('#') ? h.substring(1) : h;
    if (v.length != 6) return null;
    final n = int.tryParse(v, radix: 16);
    return n == null ? null : Color(0xFF000000 | n);
  }
}

/// The installer's terminal (the server's pty of `/ws/install?id=CLI`), full screen.
class _InstallerPage extends StatelessWidget {
  const _InstallerPage({required this.cliKey, required this.label, required this.onStop});
  final String cliKey, label;
  final VoidCallback onStop;
  @override
  Widget build(BuildContext context) => NxPage(
        title: '$label installer',
        actions: [PageAction(Icons.stop_circle_outlined, 'Stop the installer', onStop)],
        body: ServerTerminal(path: '/ws/install', query: {'id': cliKey}),
      );
}
