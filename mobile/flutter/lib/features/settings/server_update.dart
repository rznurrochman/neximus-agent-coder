// Settings › This phone › Server: "Check server update" (GET /api/update, src/server/api.rs `update_check`: {current,
// newer, error, kind: "server" | "desktop", latest: {version, name, notes, url, published}, apk, sums, command}).
// A server package (`neximus --serve`) is updated by a command run on the server with sudo: shown with Copy. The
// desktop app serves its phones itself and updates from its own Settings › Version.
import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';

class ServerUpdatePanel extends StatefulWidget {
  const ServerUpdatePanel({super.key});
  @override
  State<ServerUpdatePanel> createState() => _ServerUpdatePanelState();
}

class _ServerUpdatePanelState extends State<ServerUpdatePanel> {
  bool _checking = false;
  Map<String, dynamic>? _r;
  String? _error;

  Future<void> _check() async {
    final api = AppState.read(context).api;
    if (api == null) return;
    setState(() {
      _checking = true;
      _error = null;
      _r = null;
    });
    try {
      final r = await api.get('/api/update', timeout: const Duration(seconds: 40));
      if (!mounted) return;
      setState(() => _r = r is Map ? r.map((k, v) => MapEntry('$k', v)) : <String, dynamic>{});
    } on ApiError catch (e) {
      if (mounted) setState(() => _error = e.status == 404 ? 'This server cannot check for updates yet: it is older than this feature.' : e.message);
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _checking = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final r = _r;
    final children = <Widget>[
      Padding(
        padding: const EdgeInsets.only(top: 8),
        child: Wrap(spacing: 8, runSpacing: 8, children: [
          OutlinedButton.icon(
            key: const ValueKey('server-update-check'),
            onPressed: _checking ? null : _check,
            icon: _checking ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.cloud_sync_outlined),
            label: Text(_checking ? 'Checking…' : 'Check server update'),
          ),
        ]),
      ),
    ];
    if (_error != null) children.add(_line(context, Icons.error_outline, nx.bad, _error!));
    if (r != null) {
      final latest = r['latest'] is Map ? (r['latest'] as Map).map((k, v) => MapEntry('$k', v)) : <String, dynamic>{};
      final version = '${latest['version'] ?? ''}';
      final current = '${r['current'] ?? ''}';
      final err = '${r['error'] ?? ''}';
      final command = '${r['command'] ?? ''}';
      if (err.isNotEmpty && r['newer'] != true) {
        children.add(_line(context, Icons.error_outline, nx.bad, err));
      } else if (r['newer'] != true) {
        children.add(_line(context, Icons.check_circle, nx.good, 'The server is up to date${current.isNotEmpty ? ' ($current)' : ''}.'));
      } else if (r['kind'] == 'desktop') {
        children.add(_line(context, Icons.system_update, nx.accent,
            'Neximus $version is available (this server: $current). The server is the Neximus desktop app: it updates itself from its Settings › Version.'));
      } else {
        children.add(_line(context, Icons.system_update, nx.accent, 'Neximus $version is available for the server (now $current).'));
        if (command.isNotEmpty) {
          children.add(const Padding(padding: EdgeInsets.only(top: 6), child: Text('Run it on the server; it needs sudo:')));
          children.add(Padding(padding: const EdgeInsets.only(top: 6), child: MonoBlock(command)));
          children.add(Align(
            alignment: Alignment.centerLeft,
            child: TextButton.icon(key: const ValueKey('server-update-copy'), onPressed: () => copyText(context, command), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy')),
          ));
        }
      }
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: children);
  }

  Widget _line(BuildContext context, IconData icon, Color color, String text) => Padding(
        padding: const EdgeInsets.only(top: 8),
        child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Icon(icon, size: 20, color: color),
          const SizedBox(width: 10),
          Expanded(child: Text(text, style: TextStyle(color: Nx.of(context).text))),
        ]),
      );
}
