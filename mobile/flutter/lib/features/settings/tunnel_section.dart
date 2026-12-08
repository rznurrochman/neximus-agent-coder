// Settings > Phones: the Cloudflare Tunnel of the desktop app's phone server (its Settings > Phone), switched from
// here (server 0.5.3: GET /api/devices/tunnel → {available, installed, on, kind, state, url, error, named, hasToken,
// address}; POST {on?, kind?}). Shown only when this phone is paired with a desktop app (`available`); a web server
// (systemd) has its own tunnel in Remote Access. Switching it off while this phone talks through it cuts this phone
// off: asked first.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'common.dart';

class DesktopTunnelSection extends StatefulWidget {
  const DesktopTunnelSection({super.key});
  @override
  State<DesktopTunnelSection> createState() => _DesktopTunnelSectionState();
}

class _DesktopTunnelSectionState extends State<DesktopTunnelSection> {
  Map<String, dynamic>? _t;
  bool _busy = false;
  String? _error;
  Timer? _poll;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => _load());
  }

  @override
  void dispose() {
    _poll?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    final api = AppState.read(context).api;
    if (api == null) return;
    try {
      final r = await api.get('/api/devices/tunnel');
      if (!mounted) return;
      setState(() {
        _t = r is Map ? r.cast<String, dynamic>() : null;
        _error = null;
      });
    } on ApiError catch (e) {
      // an older server or a web server without this route: the section stays hidden
      if (mounted && e.status != 404 && e.status != 405) setState(() => _error = e.message);
    } catch (_) {}
    // while cloudflared starts, its state is read again shortly
    _poll?.cancel();
    if (mounted && _t?['state'] == 'starting') _poll = Timer(const Duration(seconds: 2), _load);
  }

  /// This phone reaches the server through the tunnel now (its paired address is the tunnel's).
  bool _throughTunnel(Map t) {
    final mine = Uri.tryParse(AppState.read(context).server?.url ?? '')?.host ?? '';
    final tun = [t['url'], t['named'], t['address']].map((u) => Uri.tryParse('${u ?? ''}')?.host ?? '').where((h) => h.isNotEmpty);
    return mine.isNotEmpty && (tun.contains(mine) || mine.endsWith('.trycloudflare.com'));
  }

  Future<void> _set({bool? on, String? kind}) async {
    final t = _t;
    if (t == null) return;
    final cutsMe = _throughTunnel(t) && (on == false || (kind != null && kind != t['kind']));
    if (cutsMe &&
        !await confirm(context, on == false ? 'Switch the tunnel off?' : 'Change the tunnel?',
            message: 'This phone talks to the PC through this tunnel: it loses the connection now. '
                'It comes back on the same network as the PC, or after the tunnel is on again (a Quick Tunnel gets a new address: scan its new QR code on the PC).',
            ok: on == false ? 'Switch off' : 'Change',
            danger: true)) {
      return;
    }
    if (!mounted) return;
    final api = AppState.read(context).api;
    if (api == null) return;
    setState(() => _busy = true);
    try {
      final r = await api.post('/api/devices/tunnel', {'on': ?on, 'kind': ?kind});
      if (mounted) setState(() => _t = r is Map ? r.cast<String, dynamic>() : _t);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => _busy = false);
      _load();
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = _t;
    if (_error != null) return Section(title: "The PC's tunnel", children: [Notice(_error!)]);
    if (t == null || t['available'] != true) return const SizedBox.shrink();
    final nx = Nx.of(context);
    final on = t['on'] == true;
    final named = '${t['named'] ?? ''}';
    final state = '${t['state']}';
    final url = '${t['url'] ?? ''}';
    final err = '${t['error'] ?? ''}';
    final (text, color) = switch (state) {
      _ when !on => ('Off. This phone reaches the PC only on its network.', nx.muted),
      'ready' => ('Phones reach the PC at $url', nx.good),
      'starting' => ('Starting cloudflared…', nx.warn),
      'failed' => (err.isEmpty ? 'It stopped; it starts again shortly.' : err, nx.bad),
      _ => (err.isEmpty ? 'Not running.' : err, nx.warn),
    };
    return Section(title: "The PC's tunnel", children: [
      const Hint('The desktop app reaches this phone from anywhere through a Cloudflare Tunnel (its Settings > Phone). Switch it here.'),
      SwitchListTile(
        contentPadding: EdgeInsets.zero,
        title: const Text('Through Cloudflare Tunnel'),
        subtitle: Text(text, style: TextStyle(color: color)),
        value: on,
        onChanged: _busy || t['installed'] != true && !on ? null : (v) => _set(on: v),
      ),
      if (t['installed'] != true) const Notice('cloudflared is not installed on the PC: install it there (Help > Dependencies).', warn: true),
      const Gap(4),
      SegmentedButton<String>(
        segments: [
          const ButtonSegment(value: 'quick', label: Text('Quick Tunnel'), icon: Icon(Icons.bolt_outlined)),
          ButtonSegment(value: 'named', label: const Text('Own hostname'), icon: const Icon(Icons.dns_outlined), enabled: named.isNotEmpty),
        ],
        selected: {'${t['kind']}'},
        onSelectionChanged: _busy ? null : (s) => _set(kind: s.first),
      ),
      Padding(
        padding: const EdgeInsets.only(top: 6),
        child: Text(
          named.isEmpty
              ? 'A Quick Tunnel gets a new address each time it starts (phones scan the new QR). For a fixed address, set up the own hostname on the PC.'
              : 'Own hostname: $named. A Quick Tunnel gets a new address each time it starts.',
          style: TextStyle(color: nx.muted, fontSize: 12.5),
        ),
      ),
    ]);
  }
}
