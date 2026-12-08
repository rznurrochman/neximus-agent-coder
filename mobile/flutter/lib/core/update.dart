// The app's update, checked only when asked (Settings › This phone › "Check for updates"): never on start, on
// resume or on a timer, and no banner of its own.
//
// Where releases come from: the public GitHub repository (GET https://api.github.com/repos/<repo>/releases/latest;
// assets neximus-android-<v>.apk and SHA256SUMS, "<64 hex>  <name>" lines). The version is the tag without its
// leading "v", compared with this app's versionName (numbers; "0.6.0-beta" is older than "0.6.0"). 404: no release
// yet; 403 / 429: GitHub's rate limit.
//
// Update: the APK is downloaded inside the app (progress, Cancel) into the cache (<cache>/updates), its SHA-256
// checked against SHA256SUMS (a mismatch, or no SHA256SUMS: deleted, not installed), then handed to Android's
// installer (Native.installApk: a FileProvider uri + ACTION_VIEW; Android asks first to allow installs from Neximus).
//
// When GitHub cannot be reached at all (no network to it, a timeout; not a 404), the paired server's offer is used as
// before: GET /api/meta → android {version, versionCode, size, sha256}, newer by versionCode; its Update asks the
// server for a one-time download link (POST /api/devices/download-link → {url}) and opens it in the browser.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:path_provider/path_provider.dart';

import 'api.dart';
import 'app_state.dart';
import 'native.dart';
import 'responsive.dart';
import 'theme.dart';
import 'widgets.dart';

/// What a check found.
class UpdateCheck {
  const UpdateCheck({
    required this.state,
    required this.source,
    this.current = '',
    this.version = '',
    this.name = '',
    this.notes = '',
    this.published = '',
    this.pageUrl = '',
    this.apkName = '',
    this.apkUrl = '',
    this.size = 0,
    this.sumsUrl = '',
    this.error = '',
  });

  /// "newer", "current", "none" (no release published yet) or "error"
  final String state;
  /// "github", or "server" (the paired server's offer: GitHub could not be reached)
  final String source;
  /// this app's version
  final String current;
  final String version, name, notes, published, pageUrl;
  final String apkName, apkUrl, sumsUrl;
  final int size;
  final String error;

  bool get newer => state == 'newer';
}

/// Asked to stop a download.
class UpdateCancel {
  bool cancelled = false;
  HttpClient? _client;
  void cancel() {
    cancelled = true;
    _client?.close(force: true);
  }
}

class UpdateCancelled implements Exception {
  @override
  String toString() => 'Cancelled';
}

/// GitHub gave no answer (no connection, a timeout, a broken TLS, a 5xx): the paired server's offer is used.
class _Unreachable implements Exception {
  _Unreachable(this.message);
  final String message;
  @override
  String toString() => message;
}

class _DigestSink implements Sink<Digest> {
  Digest? value;
  @override
  void add(Digest data) => value = data;
  @override
  void close() {}
}

class AppUpdate {
  static const repo = 'rznurrochman/neximus-agent-coder';
  /// GitHub's API (tests point it at a fake server)
  static String githubApi = 'https://api.github.com';
  static Duration timeout = const Duration(seconds: 20);
  static const _headers = {'Accept': 'application/vnd.github+json', 'User-Agent': 'Neximus-Agent-Coder'};

  /// "v0.6.0" / "0.6.0-beta" / "0.5.4+5004" compared as numbers; a pre-release (a "-" suffix) is older than the same
  /// plain version. < 0: a older than b.
  static int compareVersions(String a, String b) {
    (List<int>, bool) parse(String v) {
      var s = v.trim();
      if (s.startsWith('v') || s.startsWith('V')) s = s.substring(1);
      final plus = s.indexOf('+');
      if (plus >= 0) s = s.substring(0, plus);
      final dash = s.indexOf('-');
      final pre = dash >= 0;
      final main = pre ? s.substring(0, dash) : s;
      return ([for (final p in main.split('.')) int.tryParse(p.trim()) ?? 0], pre);
    }

    final (na, pa) = parse(a);
    final (nb, pb) = parse(b);
    final n = na.length > nb.length ? na.length : nb.length;
    for (var i = 0; i < n; i++) {
      final x = i < na.length ? na[i] : 0, y = i < nb.length ? nb[i] : 0;
      if (x != y) return x < y ? -1 : 1;
    }
    if (pa != pb) return pa ? -1 : 1;
    return 0;
  }

  /// The lines of SHA256SUMS: name → sha256 (lower case). `<hex>  <name>` or `<hex> *<name>`.
  static Map<String, String> parseSums(String text) {
    final out = <String, String>{};
    for (final line in const LineSplitter().convert(text)) {
      final m = RegExp(r'^([0-9a-fA-F]{64})\s+\*?(.+?)\s*$').firstMatch(line.trim());
      if (m != null) out[m.group(2)!.split('/').last] = m.group(1)!.toLowerCase();
    }
    return out;
  }

  // ---------------------------------------------------------------- HTTP to GitHub

  static HttpClient _client() => HttpClient()
    ..connectionTimeout = const Duration(seconds: 10)
    ..idleTimeout = const Duration(seconds: 5);

  /// A GET to GitHub: (status, body). No answer at all: _Unreachable.
  static Future<(int, String)> _get(String url) async {
    final c = _client();
    try {
      final req = await c.getUrl(Uri.parse(url)).timeout(timeout);
      _headers.forEach(req.headers.set);
      final r = await req.close().timeout(timeout);
      final text = await r.transform(utf8.decoder).join().timeout(timeout);
      return (r.statusCode, text);
    } on TimeoutException {
      throw _Unreachable('GitHub did not answer in time');
    } on SocketException catch (e) {
      throw _Unreachable('GitHub cannot be reached (${e.osError?.message ?? e.message})');
    } on HandshakeException catch (e) {
      throw _Unreachable('Secure connection to GitHub failed (${e.message})');
    } on HttpException catch (e) {
      throw _Unreachable('GitHub cannot be reached (${e.message})');
    } finally {
      c.close(force: true);
    }
  }

  // ---------------------------------------------------------------- the check

  /// Checks GitHub's latest release; when GitHub cannot be reached, the paired server's offer ([api]).
  static Future<UpdateCheck> check({Api? api}) async {
    final mine = await Native.appVersion();
    final current = mine.version;
    try {
      final (status, body) = await _get('$githubApi/repos/$repo/releases/latest');
      if (status == 404) return UpdateCheck(state: 'none', source: 'github', current: current);
      if (status == 403 || status == 429) {
        return UpdateCheck(state: 'error', source: 'github', current: current, error: 'GitHub\'s rate limit was reached (too many checks from this network): try again in an hour or so.');
      }
      if (status >= 500) throw _Unreachable('GitHub answered $status');
      if (status != 200) return UpdateCheck(state: 'error', source: 'github', current: current, error: 'GitHub answered $status');
      final j = jsonDecode(body);
      if (j is! Map) return UpdateCheck(state: 'error', source: 'github', current: current, error: 'GitHub\'s answer is not a release');
      final tag = '${j['tag_name'] ?? ''}'.trim();
      final version = tag.startsWith('v') || tag.startsWith('V') ? tag.substring(1) : tag;
      final assets = [for (final a in (j['assets'] is List ? j['assets'] as List : const [])) if (a is Map) a];
      final apk = assets.where((a) => RegExp(r'^neximus-android-.*\.apk$').hasMatch('${a['name']}')).firstOrNull;
      final sums = assets.where((a) => a['name'] == 'SHA256SUMS').firstOrNull;
      final newer = version.isNotEmpty && (current.isEmpty || compareVersions(version, current) > 0);
      return UpdateCheck(
        state: newer ? 'newer' : 'current',
        source: 'github',
        current: current,
        version: version,
        name: '${j['name'] ?? ''}',
        notes: '${j['body'] ?? ''}',
        published: '${j['published_at'] ?? ''}',
        pageUrl: '${j['html_url'] ?? ''}',
        apkName: '${apk?['name'] ?? ''}',
        apkUrl: '${apk?['browser_download_url'] ?? ''}',
        size: (apk?['size'] as num?)?.toInt() ?? 0,
        sumsUrl: '${sums?['browser_download_url'] ?? ''}',
      );
    } on _Unreachable catch (e) {
      if (api == null) return UpdateCheck(state: 'error', source: 'github', current: current, error: '$e');
      try {
        return await _fromServer(api, current, mine.code);
      } catch (err) {
        return UpdateCheck(state: 'error', source: 'server', current: current, error: '$e; the paired server could not tell either ($err).');
      }
    } on FormatException {
      return UpdateCheck(state: 'error', source: 'github', current: current, error: 'GitHub\'s answer could not be read');
    }
  }

  /// The paired server's offer (GET /api/meta → android), newer by versionCode.
  static Future<UpdateCheck> _fromServer(Api api, String current, int mine) async {
    final meta = await api.get('/api/meta');
    final a = meta is Map ? meta['android'] : null;
    if (a is! Map) return UpdateCheck(state: 'current', source: 'server', current: current);
    final code = (a['versionCode'] as num?)?.toInt() ?? 0;
    final newer = code > 0 && mine > 0 && code > mine;
    return UpdateCheck(state: newer ? 'newer' : 'current', source: 'server', current: current, version: '${a['version'] ?? ''}', size: (a['size'] as num?)?.toInt() ?? 0);
  }

  // ---------------------------------------------------------------- download, verify, install

  /// Downloads the release's APK into the cache and checks it against SHA256SUMS. A mismatch or no SHA256SUMS: the
  /// file is deleted and an error thrown.
  static Future<File> downloadApk(UpdateCheck u, {void Function(int got, int total)? onProgress, UpdateCancel? cancel}) async {
    if (u.apkUrl.isEmpty || u.apkName.isEmpty) throw Exception('This release has no Android APK.');
    if (u.sumsUrl.isEmpty) throw Exception('This release has no SHA256SUMS: the APK cannot be checked, so it is not installed.');
    final int st;
    final String sums;
    try {
      (st, sums) = await _get(u.sumsUrl);
    } catch (e) {
      throw Exception('SHA256SUMS could not be downloaded ($e): the APK is not installed.');
    }
    if (st != 200) throw Exception('SHA256SUMS could not be downloaded (GitHub answered $st): the APK is not installed.');
    final want = parseSums(sums)[u.apkName];
    if (want == null) throw Exception('SHA256SUMS does not list ${u.apkName}: the APK is not installed.');

    final dir = Directory('${(await getTemporaryDirectory()).path}/updates');
    if (await dir.exists()) {
      // (only the latest download is kept)
      for (final f in dir.listSync()) {
        try {
          f.deleteSync(recursive: true);
        } catch (_) {}
      }
    }
    await dir.create(recursive: true);
    final safe = u.apkName.replaceAll(RegExp(r'[^A-Za-z0-9._-]'), '_');
    final part = File('${dir.path}/$safe.part');
    final out = File('${dir.path}/$safe');
    final c = _client();
    cancel?._client = c;
    IOSink? sink;
    try {
      final req = await c.getUrl(Uri.parse(u.apkUrl)).timeout(timeout);
      _headers.forEach(req.headers.set);
      req.headers.set('Accept', 'application/octet-stream');
      final r = await req.close().timeout(timeout);
      if (r.statusCode != 200) throw Exception('The APK could not be downloaded (GitHub answered ${r.statusCode}).');
      final total = r.contentLength > 0 ? r.contentLength : u.size;
      final digest = _DigestSink();
      final hash = sha256.startChunkedConversion(digest);
      sink = part.openWrite();
      var got = 0;
      await for (final chunk in r.timeout(const Duration(seconds: 60))) {
        if (cancel?.cancelled == true) throw UpdateCancelled();
        sink.add(chunk);
        hash.add(chunk);
        got += chunk.length;
        onProgress?.call(got, total);
      }
      await sink.close();
      sink = null;
      hash.close();
      if (cancel?.cancelled == true) throw UpdateCancelled();
      final have = digest.value.toString();
      if (have != want) {
        throw Exception('The download does not match SHA256SUMS (expected $want, got $have): it was deleted and is not installed.');
      }
      await part.rename(out.path);
      return out;
    } catch (e) {
      try {
        await sink?.close();
      } catch (_) {}
      if (await part.exists()) await part.delete();
      if (cancel?.cancelled == true) throw UpdateCancelled();
      if (e is TimeoutException || e is SocketException || e is HttpException) throw Exception('The download broke off: $e');
      rethrow;
    } finally {
      c.close(force: true);
    }
  }

  /// Hands a downloaded APK to Android's installer: "started", "permission" (Android's setting to allow installs from
  /// Neximus was opened: tap Install again once allowed) or "error".
  static Future<String> install(File apk) async => await Native.installApk(apk.path) ?? 'error';

  /// The paired server's APK: a one-time download link opened in the browser (the fallback, and Settings › Devices).
  static Future<void> download(BuildContext context) async {
    final api = AppState.read(context).api;
    if (api == null) return;
    final r = await run(context, () => api.post('/api/devices/download-link'));
    final url = r is Map ? '${r['url'] ?? ''}' : '';
    if (url.isEmpty) return;
    await Native.openUrl(url.startsWith('http') ? url : '${api.baseUrl}$url');
    if (context.mounted) toast(context, 'The download starts in the browser: open the APK when it is done to install it.');
  }
}

/// "Check for updates" and what it found, for Settings › This phone: up to date / a new version (its size and notes,
/// Update) / the download (progress, Cancel), the check of its SHA-256, the installer / an error.
class AppUpdatePanel extends StatefulWidget {
  const AppUpdatePanel({super.key});
  @override
  State<AppUpdatePanel> createState() => _AppUpdatePanelState();
}

class _AppUpdatePanelState extends State<AppUpdatePanel> {
  bool _checking = false;
  UpdateCheck? _found;
  // the download
  UpdateCancel? _cancel;
  int _got = 0, _total = 0;
  File? _apk;
  String? _error, _status;

  @override
  void dispose() {
    _cancel?.cancel();
    super.dispose();
  }

  Future<void> _check() async {
    setState(() {
      _checking = true;
      _error = null;
      _status = null;
      _found = null;
    });
    final r = await AppUpdate.check(api: AppState.read(context).api);
    if (!mounted) return;
    setState(() {
      _checking = false;
      _found = r;
    });
  }

  Future<void> _update() async {
    final u = _found;
    if (u == null) return;
    if (u.source == 'server') {
      await AppUpdate.download(context);
      return;
    }
    final cancel = UpdateCancel();
    setState(() {
      _cancel = cancel;
      _got = 0;
      _total = u.size;
      _error = null;
      _status = null;
      _apk = null;
    });
    try {
      final f = await AppUpdate.downloadApk(u, cancel: cancel, onProgress: (got, total) {
        if (mounted) {
          setState(() {
            _got = got;
            _total = total;
          });
        }
      });
      if (!mounted) return;
      setState(() {
        _cancel = null;
        _apk = f;
        _status = 'Downloaded and checked (SHA-256 matches SHA256SUMS).';
      });
      await _install();
    } on UpdateCancelled {
      if (mounted) {
        setState(() {
          _cancel = null;
          _status = 'Download cancelled.';
        });
      }
    } catch (e) {
      if (mounted) {
        setState(() {
          _cancel = null;
          _error = '$e'.replaceFirst('Exception: ', '');
        });
      }
    }
  }

  Future<void> _install() async {
    final f = _apk;
    if (f == null) return;
    final r = await AppUpdate.install(f);
    if (!mounted) return;
    setState(() => _status = switch (r) {
          'started' => 'Android\'s installer is open: confirm the update there.',
          'permission' => 'Allow Neximus to install apps (Android opened that setting), then tap Install.',
          _ => 'Android\'s installer could not be opened.',
        });
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final u = _found;
    final downloading = _cancel != null;
    final small = TextStyle(color: nx.text2, fontSize: 13);
    final children = <Widget>[
      Wrap(spacing: 8, runSpacing: 8, children: [
        OutlinedButton.icon(
          key: const ValueKey('update-check'),
          onPressed: _checking || downloading ? null : _check,
          icon: _checking ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.system_update_outlined),
          label: Text(_checking ? 'Checking…' : 'Check for updates'),
        ),
      ]),
    ];
    if (u != null) {
      final via = u.source == 'server' ? ' (checked with the paired server: GitHub cannot be reached)' : '';
      switch (u.state) {
        case 'current':
          children.add(_line(Icons.check_circle, nx.good, 'Up to date${u.version.isNotEmpty ? ': ${u.version} is the newest release' : ''}$via.'));
        case 'none':
          children.add(_line(Icons.info_outline, nx.muted, 'No release has been published on GitHub yet.'));
        case 'error':
          children.add(_line(Icons.error_outline, nx.bad, u.error));
        case 'newer':
          children.add(_line(Icons.system_update, nx.accent,
              'Neximus ${u.version} is available${u.size > 0 ? ' (${humanBytes(u.size)})' : ''}${u.source == 'server' ? ' on the paired server (GitHub cannot be reached)' : ''}.'));
          if (u.published.isNotEmpty) children.add(Padding(padding: const EdgeInsets.only(left: 30), child: Text('Published ${u.published.split('T').first} · this app: ${u.current}', style: small)));
          if (u.notes.trim().isNotEmpty) {
            children.add(ExpansionTile(
              key: const ValueKey('update-notes'),
              tilePadding: EdgeInsets.zero,
              title: Text(u.name.isNotEmpty ? 'Release notes: ${u.name}' : 'Release notes', style: const TextStyle(fontSize: 14)),
              childrenPadding: const EdgeInsets.only(bottom: 8),
              children: [
                Container(
                  constraints: const BoxConstraints(maxHeight: 360),
                  padding: const EdgeInsets.all(10),
                  decoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
                  child: SingleChildScrollView(
                    child: MarkdownBody(
                      data: u.notes,
                      selectable: true,
                      onTapLink: (_, href, _) => href == null ? null : Native.openUrl(href),
                    ),
                  ),
                ),
              ],
            ));
          }
          if (u.source == 'github' && u.apkUrl.isEmpty) children.add(_line(Icons.warning_amber, nx.warn, 'This release has no Android APK.'));
          if (downloading) {
            children.add(Padding(
              padding: const EdgeInsets.only(top: 8),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                LinearProgressIndicator(value: _total > 0 ? (_got / _total).clamp(0.0, 1.0) : null, minHeight: 4),
                const Gap(4),
                Text('Downloading ${humanBytes(_got)}${_total > 0 ? ' of ${humanBytes(_total)}' : ''}…', key: const ValueKey('update-progress'), style: small),
              ]),
            ));
          }
          children.add(Padding(
            padding: const EdgeInsets.only(top: 8),
            child: Wrap(spacing: 8, runSpacing: 8, children: [
              if (downloading)
                OutlinedButton.icon(key: const ValueKey('update-cancel'), onPressed: () => _cancel?.cancel(), icon: const Icon(Icons.close), label: const Text('Cancel'))
              else if (_apk != null)
                FilledButton.icon(key: const ValueKey('update-install'), onPressed: _install, icon: const Icon(Icons.install_mobile), label: const Text('Install'))
              else
                FilledButton.icon(
                  key: const ValueKey('update-go'),
                  onPressed: u.source == 'server' || u.apkUrl.isNotEmpty ? _update : null,
                  icon: const Icon(Icons.download),
                  label: const Text('Update'),
                ),
              if (u.pageUrl.isNotEmpty) TextButton.icon(onPressed: () => Native.openUrl(u.pageUrl), icon: const Icon(Icons.open_in_new, size: 18), label: const Text('Open on GitHub')),
            ]),
          ));
      }
    }
    if (_status != null) children.add(_line(Icons.info_outline, nx.text2, _status!));
    if (_error != null) children.add(_line(Icons.error_outline, nx.bad, _error!));
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: children);
  }

  Widget _line(IconData icon, Color color, String text) => Padding(
        padding: const EdgeInsets.only(top: 8),
        child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Icon(icon, size: 20, color: color),
          const SizedBox(width: 10),
          Expanded(child: Text(text, style: TextStyle(color: Nx.of(context).text))),
        ]),
      );
}
