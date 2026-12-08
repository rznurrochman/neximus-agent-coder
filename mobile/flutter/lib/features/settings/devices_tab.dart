// Settings > Phones (web/js/mobile.js, src/server/devices.rs): pair another phone with a one-time code shown as a QR
// (POST /api/devices/pair-code {origin} → {code, expires, uri, svg}), the paired devices (GET /api/devices → [{id,
// name, created, lastSeen, lastIp, current}], rename PUT /api/devices/{id} {name}, revoke DELETE /api/devices/{id}),
// and the Android app the server carries (/api/meta android, a download link). A desktop app's tunnel for phones
// (its Settings > Phone) is switched in tunnel_section.dart.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/native.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/update.dart';
import '../../core/widgets.dart';
import 'common.dart';
import 'qr.dart';
import 'tunnel_section.dart';

class DevicesTab extends StatefulWidget {
  const DevicesTab({super.key});
  @override
  State<DevicesTab> createState() => _DevicesTabState();
}

class _DevicesTabState extends State<DevicesTab> with AutomaticKeepAliveClientMixin {
  // (the tab keeps its state while another tab is shown)
  @override
  bool get wantKeepAlive => true;

  late final _origin = TextEditingController(text: AppState.read(context).server?.url ?? '');
  Map<String, dynamic>? _qr;
  int _expires = 0;
  Timer? _tick;
  String? _pairError;
  bool _pairing = false;

  List<Map>? _devices;
  String? _devicesError;
  Map<String, dynamic>? _android;

  @override
  void initState() {
    super.initState();
    _origin.addListener(() => setState(() {}));
    WidgetsBinding.instance.addPostFrameCallback((_) => _load());
  }

  @override
  void dispose() {
    _tick?.cancel();
    _origin.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    final api = apiOf(context);
    try {
      final l = await api.get('/api/devices');
      _devices = asList(l).whereType<Map>().toList();
      _devicesError = null;
    } catch (e) {
      _devicesError = '$e';
    }
    try {
      final meta = asMap(await api.get('/api/meta'));
      _android = meta['android'] is Map ? asMap(meta['android']) : null;
    } catch (_) {}
    if (mounted) setState(() {});
  }

  /// localhost and 127.x only work on the server's own machine: a phone opening them reaches itself.
  static bool _unreachable(String origin) {
    final h = Uri.tryParse(origin)?.host.replaceAll(RegExp(r'^\[|\]$'), '') ?? '';
    return h == 'localhost' || h.endsWith('.localhost') || h.startsWith('127.') || h == '::1' || h == '0.0.0.0';
  }

  Future<void> _showQr() async {
    final origin = _origin.text.trim().replaceAll(RegExp(r'/+$'), '');
    if (!RegExp(r'^https?://[^/\s]+$', caseSensitive: false).hasMatch(origin)) {
      setState(() => _pairError = 'Type the address as http(s)://host or http(s)://host:port, without a path.');
      return;
    }
    setState(() {
      _pairing = true;
      _pairError = null;
    });
    try {
      final r = asMap(await apiOf(context).post('/api/devices/pair-code', {'origin': origin}));
      final e = r['expires'];
      _expires = e is num ? (e < 1e12 ? (e * 1000).toInt() : e.toInt()) : (DateTime.tryParse('$e')?.millisecondsSinceEpoch ?? DateTime.now().millisecondsSinceEpoch + 600000);
      _tick?.cancel();
      // (a second's tick while the code shows; it stops once it expired)
      _tick = Timer.periodic(const Duration(seconds: 1), (t) {
        if (!mounted) return t.cancel();
        if (DateTime.now().millisecondsSinceEpoch >= _expires) t.cancel();
        if (TickerMode.valuesOf(context).enabled) setState(() {});
      });
      setState(() => _qr = r);
    } catch (e) {
      setState(() {
        _qr = null;
        _pairError = '$e'.startsWith('404') ? 'This server cannot pair phones yet: update Neximus on the server.' : '$e';
      });
    } finally {
      if (mounted) setState(() => _pairing = false);
    }
  }

  String _left() {
    final left = ((_expires - DateTime.now().millisecondsSinceEpoch) / 1000).round();
    if (left <= 0) return 'This code has expired: make a new one.';
    final origin = _origin.text.trim();
    return 'For $origin. Valid ${left >= 60 ? '${(left / 60).ceil()} more minute${left > 60 ? 's' : ''}' : '$left more seconds'}, for one phone.';
  }

  Future<void> _rename(Map d) async {
    final name = await prompt(context, 'Rename the device', initial: '${d['name'] ?? ''}', ok: 'Rename');
    if (name == null || name.trim().isEmpty || name.trim() == d['name'] || !mounted) return;
    await run(context, () => apiOf(context).put('/api/devices/${Uri.encodeComponent('${d['id']}')}', {'name': name.trim()}));
    _load();
  }

  Future<void> _revoke(Map d) async {
    final current = d['current'] == true;
    final ok = await confirm(context, 'Revoke ${(d['name'] ?? '').toString().isEmpty ? 'this device' : d['name']}?',
        message: 'Its key stops working at once: it gets no more notifications and has to be paired again.${current ? ' This is the phone you use now: the app goes back to its connect page.' : ''}',
        ok: 'Revoke', danger: true);
    if (!ok || !mounted) return;
    final app = AppState.read(context);
    final r = await run(context, () => apiOf(context).delete('/api/devices/${Uri.encodeComponent('${d['id']}')}'), done: '${d['name'] ?? 'The device'} was revoked.');
    if (r == null && !current) return;
    if (current) {
      await app.unpaired();
      return;
    }
    _load();
  }

  Future<void> _shareLink() async {
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/devices/download-link'));
    final url = r is Map ? '${r['url'] ?? ''}' : '';
    if (url.isEmpty) return;
    await Native.shareText(url.startsWith('http') ? url : '${api.baseUrl}$url', subject: 'Neximus for Android');
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final nx = Nx.of(context);
    final qr = _qr;
    final expired = qr != null && DateTime.now().millisecondsSinceEpoch >= _expires;
    return RefreshIndicator(
      onRefresh: _load,
      child: SettingsList(children: [
        const DesktopTunnelSection(),
        // ---------- pair a phone
        Section(title: 'Pair a phone', children: [
          const Hint('Install Neximus for Android on the other phone, tap Scan QR code and point it at the code. The phone gets its own key, which you can revoke below.'),
          TextField(
            controller: _origin,
            keyboardType: TextInputType.url,
            autocorrect: false,
            decoration: const InputDecoration(labelText: 'Address the phone opens', hintText: 'https://neximus.example.com'),
          ),
          if (_unreachable(_origin.text.trim()))
            const Notice('The phone cannot reach this address: type the one it can (your domain, or this machine\'s address on the network).', warn: true),
          Buttons([
            FilledButton.icon(
              onPressed: _pairing ? null : _showQr,
              icon: const Icon(Icons.qr_code_2),
              label: Text(qr == null ? 'Show the QR code' : 'New code'),
            ),
          ]),
          if (_pairError != null) Notice(_pairError!),
          if (qr != null) ...[
            const Gap(12),
            Center(child: QrView(svg: '${qr['svg'] ?? ''}', faded: expired)),
            const Gap(8),
            Text(_left(), textAlign: TextAlign.center, style: TextStyle(color: expired ? nx.bad : nx.text2)),
            const Gap(4),
            Text('Or type the address and the code in the app: ${qr['code'] ?? ''}', textAlign: TextAlign.center, style: TextStyle(color: nx.muted, fontSize: 12.5)),
            Buttons([
              TextButton.icon(onPressed: () => copyText(context, '${qr['uri'] ?? ''}'), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy the link')),
              TextButton.icon(onPressed: () => Native.shareText('${qr['uri'] ?? ''}', subject: 'Pair with Neximus'), icon: const Icon(Icons.share, size: 18), label: const Text('Share the link')),
            ]),
          ],
        ]),

        // ---------- paired devices
        Section(title: 'Paired devices', children: [
          if (_devicesError != null) Notice('$_devicesError'.startsWith('404') ? 'This server does not know paired devices yet: update Neximus on the server.' : _devicesError!),
          if (_devices == null && _devicesError == null) const Padding(padding: EdgeInsets.all(16), child: LoadingView()),
          if (_devices != null && _devices!.isEmpty) Hint('No phone is paired yet.', color: nx.muted),
          for (final d in _devices ?? const <Map>[]) _device(context, d, nx),
        ]),

        // ---------- the APK
        if (_android != null)
          Section(title: 'Download', children: [
            Hint('Neximus for Android ${_android!['version'] ?? ''} (${_android!['versionCode'] ?? ''})${(_android!['size'] as num?) != null ? ', ${humanBytes(_android!['size'] as num)}' : ''} is on the server.'),
            Buttons([
              FilledButton.tonalIcon(onPressed: () => AppUpdate.download(context), icon: const Icon(Icons.download), label: const Text('Download the APK')),
              OutlinedButton.icon(onPressed: _shareLink, icon: const Icon(Icons.share), label: const Text('Share a download link')),
            ]),
          ]),
      ]),
    );
  }

  Widget _device(BuildContext context, Map d, Nx nx) {
    final name = (d['name'] ?? '').toString().isEmpty ? 'Phone' : '${d['name']}';
    final seen = [
      'Paired ${when(d['created'])}',
      if ((d['lastSeen'] as num? ?? 0) > 0) 'last seen ${when(d['lastSeen'])}',
      if ((d['lastIp'] ?? '').toString().isNotEmpty) 'from ${d['lastIp']}',
    ].join(' · ');
    return ListTile(
      contentPadding: EdgeInsets.zero,
      leading: Icon(Icons.smartphone, color: d['current'] == true ? nx.accent : nx.muted),
      title: Wrap(spacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
        Text(name, style: const TextStyle(fontWeight: FontWeight.w600)),
        if (d['current'] == true) StatusChip('this phone', color: nx.accent),
      ]),
      subtitle: Text(seen, style: const TextStyle(fontSize: 12.5)),
      trailing: PopupMenuButton<String>(
        tooltip: 'Actions',
        onSelected: (v) => v == 'rename' ? _rename(d) : _revoke(d),
        itemBuilder: (_) => [
          const PopupMenuItem(value: 'rename', child: ListTile(leading: Icon(Icons.edit_outlined), title: Text('Rename'), dense: true, contentPadding: EdgeInsets.zero)),
          PopupMenuItem(value: 'revoke', child: ListTile(leading: Icon(Icons.block, color: nx.bad), title: Text('Revoke', style: TextStyle(color: nx.bad)), dense: true, contentPadding: EdgeInsets.zero)),
        ],
      ),
      onLongPress: () => showActions(context, title: name, actions: [
        PageAction(Icons.edit_outlined, 'Rename', () => _rename(d)),
        PageAction(Icons.block, 'Revoke', () => _revoke(d), primary: true),
      ]),
    );
  }
}
