// Pairing with a server: scan the QR of Settings > Phone (desktop) / the web version's pair page, open a
// `neximus://pair?u=SERVER&c=CODE` link, or type the address and the code (or the admin password of a
// `neximus --serve` server).
import 'package:flutter/material.dart';
import 'package:mobile_scanner/mobile_scanner.dart';

import '../core/api.dart';
import '../core/app_state.dart';
import '../core/native.dart';
import '../core/responsive.dart';
import '../core/theme.dart';
import '../core/widgets.dart';

/// `neximus://pair?u=…&c=…` → (server, code)
(String, String)? parsePairLink(String text) {
  final u = Uri.tryParse(text.trim());
  if (u == null || u.scheme != 'neximus' || u.host != 'pair') return null;
  final server = u.queryParameters['u'] ?? '';
  final code = u.queryParameters['c'] ?? '';
  if (server.isEmpty || code.isEmpty) return null;
  return (server, code);
}

/// Pairs with a code and keeps the server. Throws ApiError.
Future<void> pairWith(String url, String code, {String? password}) async {
  final app = AppState.instance;
  final name = await Native.deviceName();
  final server = normalizeUrl(url);
  final r = password != null
      ? await Pairing.login(server, password, name)
      : await Pairing.pair(server, code.trim(), name, replaces: app.server == null ? null : await Native.tokenHash(app.server!.token));
  final device = (r['device'] as Map?) ?? {};
  await app.paired(Server(
    url: server,
    token: '${r['token']}',
    deviceId: '${device['id'] ?? ''}',
    name: '${device['name'] ?? name}',
    version: '${(r['server'] as Map?)?['version'] ?? ''}',
  ));
}

class PairPage extends StatefulWidget {
  const PairPage({super.key, this.initialLink});
  final String? initialLink;
  @override
  State<PairPage> createState() => _PairPageState();
}

class _PairPageState extends State<PairPage> {
  final _url = TextEditingController();
  final _code = TextEditingController();
  bool _password = false;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    final link = widget.initialLink == null ? null : parsePairLink(widget.initialLink!);
    if (link != null) {
      _url.text = link.$1;
      _code.text = link.$2;
      WidgetsBinding.instance.addPostFrameCallback((_) => _pair());
    }
  }

  Future<void> _pair() async {
    if (_url.text.trim().isEmpty || _code.text.trim().isEmpty) {
      setState(() => _error = _password ? 'Type the server address and its password.' : 'Type the server address and the code.');
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await pairWith(_url.text, _code.text, password: _password ? _code.text : null);
      // (a pairing page opened over the app by a link: back to the app)
      if (mounted && Navigator.of(context).canPop()) Navigator.of(context).popUntil((r) => r.isFirst);
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _scan() async {
    final text = await Navigator.of(context).push<String>(MaterialPageRoute(builder: (_) => const _ScanPage()));
    if (text == null) return;
    final link = parsePairLink(text);
    if (link == null) {
      setState(() => _error = 'This QR code is not a Neximus pairing code.');
      return;
    }
    _url.text = link.$1;
    _code.text = link.$2;
    _password = false;
    await _pair();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Scaffold(
      body: SafeArea(
        child: Center(
          child: SingleChildScrollView(
            padding: EdgeInsets.all(pagePadding(context) + 8),
            child: MaxWidth(
              max: 460,
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Icon(Icons.hub, size: 56, color: nx.accent),
                const Gap(12),
                Text('NEXIMUS', textAlign: TextAlign.center, style: TextStyle(fontFamily: display, fontSize: 26, letterSpacing: 3, fontWeight: FontWeight.w600, color: nx.text)),
                const Gap(6),
                Text('Pair this phone with your Neximus: on the PC open Settings > Phone and scan its QR code.',
                    textAlign: TextAlign.center, style: TextStyle(color: nx.text2)),
                const Gap(24),
                FilledButton.icon(
                  onPressed: _busy ? null : _scan,
                  icon: const Icon(Icons.qr_code_scanner),
                  label: const Padding(padding: EdgeInsets.symmetric(vertical: 12), child: Text('Scan QR code')),
                ),
                const Gap(24),
                Row(children: [const Expanded(child: Divider()), Padding(padding: const EdgeInsets.symmetric(horizontal: 10), child: Text('or type it', style: TextStyle(color: nx.muted))), const Expanded(child: Divider())]),
                const Gap(16),
                TextField(
                  controller: _url,
                  keyboardType: TextInputType.url,
                  autocorrect: false,
                  decoration: const InputDecoration(labelText: 'Server address', hintText: 'https://nx.example.com or 192.168.1.5:4779'),
                ),
                const Gap(10),
                TextField(
                  controller: _code,
                  obscureText: _password,
                  autocorrect: false,
                  decoration: InputDecoration(labelText: _password ? 'Password of the server' : 'Pairing code'),
                  onSubmitted: (_) => _pair(),
                ),
                Align(
                  alignment: Alignment.centerLeft,
                  child: TextButton(
                    onPressed: () => setState(() => _password = !_password),
                    child: Text(_password ? 'Use a pairing code instead' : 'Use the server\'s password instead'),
                  ),
                ),
                if (_error != null) Padding(padding: const EdgeInsets.only(bottom: 8), child: Text(_error!, style: TextStyle(color: nx.bad))),
                FilledButton.tonal(
                  onPressed: _busy ? null : _pair,
                  child: Padding(
                    padding: const EdgeInsets.symmetric(vertical: 12),
                    child: _busy ? const SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)) : const Text('Connect'),
                  ),
                ),
              ]),
            ),
          ),
        ),
      ),
    );
  }
}

/// The camera scanner: returns the first QR code's text.
class _ScanPage extends StatefulWidget {
  const _ScanPage();
  @override
  State<_ScanPage> createState() => _ScanPageState();
}

class _ScanPageState extends State<_ScanPage> {
  final _controller = MobileScannerController(formats: const [BarcodeFormat.qrCode]);
  bool _done = false;

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Scan the QR code'), actions: [
        IconButton(icon: const Icon(Icons.flash_on), tooltip: 'Light', onPressed: () => _controller.toggleTorch()),
      ]),
      body: Stack(children: [
        MobileScanner(
          controller: _controller,
          onDetect: (capture) {
            final v = capture.barcodes.map((b) => b.rawValue).whereType<String>().firstOrNull;
            if (v == null || _done) return;
            _done = true;
            Navigator.of(context).pop(v);
          },
          errorBuilder: (context, e) => ErrorView(error: 'The camera cannot be used: ${e.errorDetails?.message ?? e.errorCode.name}'),
        ),
        IgnorePointer(
          child: Center(
            child: Container(
              width: 240,
              height: 240,
              decoration: BoxDecoration(border: Border.all(color: Colors.white70, width: 2), borderRadius: BorderRadius.circular(16)),
            ),
          ),
        ),
      ]),
    );
  }
}
