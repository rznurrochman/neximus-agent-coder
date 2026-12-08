// What the Proxy, Sites and Publish menus share: JSON helpers, requests that need the whole answer (sudo, host
// keys), the Linux machine these menus work on (web/js/linux.js: the server picked in Services / Cron Jobs /
// Firewall / Proxy / Sites, its connection and sudo password), jobs that run on the server, folder pickers and the
// full-screen form these menus use.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';

// ---------------------------------------------------------------- JSON

Map<String, dynamic> asMap(Object? v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
List<dynamic> asList(Object? v) => v is List ? v : const [];
List<Map<String, dynamic>> asMaps(Object? v) => [for (final x in asList(v)) asMap(x)];
String str(Object? v) => v == null ? '' : (v is double && v == v.roundToDouble() ? '${v.toInt()}' : '$v');
bool truthy(Object? v) => v == true || v == 1 || v == '1' || v == 'true';
List<String> strs(Object? v) => [for (final x in asList(v)) str(x)];
int? asInt(Object? v) => v is num ? v.toInt() : int.tryParse(str(v));

/// "a, b c" → ["a", "b", "c"]
List<String> splitWords(String text) => text.split(RegExp(r'[\s,]+')).where((s) => s.isNotEmpty).toList();
List<String> splitLines(String text) => text.split('\n').map((l) => l.trim()).where((l) => l.isNotEmpty).toList();

/// A duration between two ms times (or until now): "1m 05s" / "12s".
String duration(Object? a, [Object? b]) {
  final s0 = asInt(a);
  if (s0 == null || s0 == 0) return '';
  final e = asInt(b) ?? DateTime.now().millisecondsSinceEpoch;
  final s = ((e - s0) / 1000).round().clamp(0, 1 << 31);
  return s >= 60 ? '${s ~/ 60}m ${(s % 60).toString().padLeft(2, '0')}s' : '${s}s';
}

/// A ms (or ISO) time as local "2026-12-01 14:03".
String when(Object? t) {
  DateTime? d;
  if (t is num) {
    d = DateTime.fromMillisecondsSinceEpoch(t > 1e12 ? t.toInt() : (t * 1000).toInt());
  } else if (t is String && t.isNotEmpty) {
    d = DateTime.tryParse(t)?.toLocal();
  }
  if (d == null) return '';
  String two(int n) => n.toString().padLeft(2, '0');
  return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
}

/// A random UUID v4 (ids of nodes and wires).
String uuid() {
  final b = List<int>.generate(16, (_) => _rnd.nextInt(256));
  b[6] = (b[6] & 0x0f) | 0x40;
  b[8] = (b[8] & 0x3f) | 0x80;
  final h = b.map((x) => x.toRadixString(16).padLeft(2, '0')).join();
  return '${h.substring(0, 8)}-${h.substring(8, 12)}-${h.substring(12, 16)}-${h.substring(16, 20)}-${h.substring(20)}';
}

final _rnd = math.Random.secure();

// ---------------------------------------------------------------- raw requests

/// An answer with its status and decoded body (for the answers the pages look into: 403 needsSudo, 409 hostKey).
class Reply {
  Reply(this.status, this.data);
  final int status;
  final dynamic data;
  bool get ok => status >= 200 && status < 300;
  Map<String, dynamic> get map => asMap(data);
  String get error {
    final m = map;
    if (m['error'] != null) return str(m['error']);
    if (m['message'] != null) return str(m['message']);
    if (data is String && (data as String).trim().isNotEmpty) return (data as String).trim();
    return 'The server answered $status';
  }
}

HttpClient? _client;

/// A request whose whole answer the caller reads. `stream` sends bytes (an upload) of `length`.
Future<Reply> rawRequest(
  Api api,
  String method,
  String path, {
  Object? body,
  Map<String, dynamic>? query,
  Stream<List<int>>? stream,
  int? length,
  String? contentType,
  Duration timeout = const Duration(minutes: 3),
}) async {
  final c = _client ??= (HttpClient()
    ..connectionTimeout = const Duration(seconds: 15)
    ..idleTimeout = const Duration(seconds: 30));
  try {
    final req = await c.openUrl(method, api.uri(path, query));
    api.headers.forEach(req.headers.set);
    if (stream != null) {
      req.headers.contentType = ContentType.parse(contentType ?? 'application/octet-stream');
      if (length != null) req.contentLength = length;
      await req.addStream(stream);
    } else if (body != null) {
      final data = utf8.encode(body is String ? body : jsonEncode(body));
      req.headers.contentType = body is String ? ContentType.parse(contentType ?? 'text/plain; charset=utf-8') : ContentType.json;
      req.contentLength = data.length;
      req.add(data);
    }
    final r = await req.close().timeout(timeout);
    final text = await r.transform(utf8.decoder).join();
    dynamic data;
    if (text.isNotEmpty) {
      try {
        data = jsonDecode(text);
      } catch (_) {
        data = text;
      }
    }
    final reply = Reply(r.statusCode, data);
    // (the sudo route answers 401 to a wrong password: that is not a revoked token)
    if (r.statusCode == 401 && reply.error != 'Wrong password.') {
      Api.onUnauthorized?.call();
      throw ApiError('This phone is no longer paired with the server', status: 401);
    }
    return reply;
  } on TimeoutException {
    throw ApiError('The server did not answer in time');
  } on SocketException catch (e) {
    throw ApiError('Cannot reach the server (${e.osError?.message ?? e.message})');
  } on HandshakeException catch (e) {
    throw ApiError('Secure connection failed: ${e.message}');
  } on HttpException catch (e) {
    throw ApiError(e.message);
  }
}

// ---------------------------------------------------------------- dialogs

/// A long text (command output, logs) in a dialog, with buttons; resolves with the button's value.
Future<String?> showTextDialog(BuildContext context, String title, {String? message, String? text, bool error = false, List<(String, String, bool)> buttons = const [], String close = 'Close'}) {
  return showDialog<String>(
    context: context,
    builder: (ctx) {
      final nx = Nx.of(ctx);
      return AlertDialog(
        title: Text(title),
        scrollable: true,
        content: SizedBox(
          width: 560,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (message != null) Text(message, style: TextStyle(color: error ? nx.bad : nx.text2)),
              if (message != null && text != null) const Gap(10),
              if (text != null) MonoBlock(text, maxHeight: 360),
            ],
          ),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: Text(close)),
          for (final b in buttons)
            FilledButton(
              style: b.$3 ? FilledButton.styleFrom(backgroundColor: nx.bad) : null,
              onPressed: () => Navigator.pop(ctx, b.$1),
              child: Text(b.$2),
            ),
        ],
      );
    },
  );
}

/// "Neximus runs this on the server as root:" + the command; true when Run is pressed.
Future<bool> confirmRun(BuildContext context, String title, String command) async =>
    await showTextDialog(context, title, message: 'Neximus runs this on the server as root:', text: command, buttons: [('run', 'Run', false)], close: 'Cancel') == 'run';

/// A new SSH host key: trust it? (the answer 409 {hostKey} of a connect).
Future<bool> confirmHostKey(BuildContext context, String serverName, Map<String, dynamic> key) async {
  final changed = truthy(key['changed']);
  final r = await showDialog<bool>(
    context: context,
    builder: (ctx) {
      final nx = Nx.of(ctx);
      return AlertDialog(
        title: Text(changed ? 'The host key changed!' : 'Trust this server?'),
        scrollable: true,
        content: SizedBox(
          width: 460,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                changed
                    ? 'The key of $serverName (${str(key['host'])}:${str(key['port'])}) is not the one saved before. This can mean someone is between you and the server. Only trust it if you know why it changed.'
                    : 'First connection to $serverName (${str(key['host'])}:${str(key['port'])}). Check that the key is the server\'s.',
                style: TextStyle(color: changed ? nx.bad : nx.text2),
              ),
              const Gap(10),
              KV('Type', str(key['type'])),
              KV('Fingerprint', str(key['fingerprint']), mono: true),
            ],
          ),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
          FilledButton(
            style: changed ? FilledButton.styleFrom(backgroundColor: nx.bad) : null,
            onPressed: () => Navigator.pop(ctx, true),
            child: const Text('Trust and connect'),
          ),
        ],
      );
    },
  );
  return r == true;
}

/// Asks a password (sudo); null when cancelled.
Future<String?> askPassword(BuildContext context, String title, String message, {String label = 'Password'}) {
  final c = TextEditingController();
  return showDialog<String>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(title),
      scrollable: true,
      content: SizedBox(
        width: 420,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(message, style: TextStyle(color: Nx.of(ctx).text2)),
            const Gap(12),
            TextField(
              controller: c,
              autofocus: true,
              obscureText: true,
              decoration: InputDecoration(labelText: label),
              onSubmitted: (v) => Navigator.pop(ctx, v),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
        FilledButton(onPressed: () => Navigator.pop(ctx, c.text), child: const Text('OK')),
      ],
    ),
  );
}

// ---------------------------------------------------------------- the Linux machine (shared by Proxy and Sites)

/// The machine these menus work on: "This machine" (the server itself, when it runs Linux) or a saved SSH server,
/// its connection state (`/ws/events` "linux") and the requests that ask for the sudo password.
class LinuxHost extends ChangeNotifier {
  LinuxHost(this.app, {this.prefKey}) {
    _id = (prefKey == null ? null : Prefs.str(prefKey!)) ?? remembered;
    _servers = app.events.watch('servers')..addListener(_changed);
    _linux = app.events.watch('linux')..addListener(_changed);
    _loadMeta();
    _pick();
  }

  final AppState app;
  late final ValueNotifier<dynamic> _servers, _linux;

  /// the machine picked last in any of these menus (the default of a menu with no remembered choice)
  static String? remembered;
  /// where this menu remembers its machine (Prefs, e.g. 'proxy.host')
  final String? prefKey;
  String? _id;
  /// the server runs on Linux: "This machine" is offered (meta linuxLocal)
  bool _local = false;
  bool connecting = false;
  final Map<String, Map<String, dynamic>> _own = {};

  Api get api => app.api!;
  String? get id => _id;

  Future<void> _loadMeta() async {
    try {
      final m = asMap(await api.get('/api/meta'));
      _local = truthy(m['linuxLocal']);
      _pick();
      notifyListeners();
    } catch (_) {}
  }

  void _changed() {
    // the server's state wins over what a connect answered once it lists the machine
    final hosts = asMap(asMap(_linux.value)['hosts']);
    for (final k in hosts.keys) {
      _own.remove(k);
    }
    _pick();
    notifyListeners();
  }

  /// "This machine" first, then the saved SSH servers.
  List<Map<String, dynamic>> get machines => [
    if (_local) {'id': 'local', 'name': 'This machine', 'local': true},
    for (final s in asMaps(_servers.value))
      if ((s['protocol'] ?? 'ssh') == 'ssh') s,
  ];

  Map<String, dynamic>? get server => machines.where((m) => m['id'] == id).firstOrNull;

  void _pick() {
    final list = machines;
    if (id != null && list.any((m) => m['id'] == id)) return;
    if (_servers.value == null && id != null) return; // the list did not come yet
    _id = list.isEmpty ? null : str(list.first['id']);
  }

  Map<String, dynamic> statusOf(String? h) {
    if (h == null) return const {'connected': false};
    final own = _own[h];
    if (own != null) return own;
    return asMap(asMap(asMap(_linux.value)['hosts'])[h]).isEmpty ? const {'connected': false} : asMap(asMap(asMap(_linux.value)['hosts'])[h]);
  }

  Map<String, dynamic> get status => statusOf(id);
  bool get connected => id != null && truthy(status['connected']);
  bool get busy => connecting || truthy(status['connecting']);
  String get base => '/api/linux/${Uri.encodeComponent(id ?? '')}';

  String target(Map<String, dynamic> s) {
    if (truthy(s['local'])) return 'no SSH';
    final u = str(s['username']);
    final p = str(s['port']);
    return '${u.isEmpty ? '' : '$u@'}${str(s['host'])}${p.isEmpty || p == '22' ? '' : ':$p'}';
  }

  /// "Debian 12 · root@web (root) · Europe/Berlin"
  String get info {
    final st = status;
    if (!truthy(st['connected'])) return '';
    return '${str(st['distro'])} · ${str(st['user'])}@${str(st['hostname'])}${truthy(st['root']) ? ' (root)' : ''}${str(st['tzName']).isEmpty ? '' : ' · ${str(st['tzName'])}'}';
  }

  void select(String h) {
    if (h == id) return;
    _id = remembered = h;
    if (prefKey != null) Prefs.setStr(prefKey!, h);
    notifyListeners();
  }

  Future<void> connect(BuildContext context, {String? trust}) async {
    final h = id;
    if (h == null || connecting) return;
    connecting = true;
    notifyListeners();
    try {
      final r = await rawRequest(api, 'POST', '/api/linux/${Uri.encodeComponent(h)}/connect', body: {'trustHostKey': ?trust});
      if (r.status == 409 && r.map['hostKey'] != null) {
        connecting = false;
        notifyListeners();
        if (!context.mounted) return;
        if (await confirmHostKey(context, str(server?['name']), asMap(r.map['hostKey'])) && context.mounted) {
          await connect(context, trust: str(asMap(r.map['hostKey'])['fingerprint']));
        }
        return;
      }
      if (!r.ok) throw ApiError(r.error, status: r.status);
      _own[h] = r.map;
      if (context.mounted) toast(context, 'Connected to ${str(server?['name'])}');
    } catch (e) {
      _own[h] = {'connected': false, 'error': '$e'};
      if (context.mounted) toast(context, '$e', error: true);
    } finally {
      connecting = false;
      notifyListeners();
    }
  }

  Future<void> disconnect(BuildContext context) async {
    final h = id;
    if (h == null) return;
    try {
      await api.post('/api/linux/${Uri.encodeComponent(h)}/disconnect');
      _own[h] = {'connected': false};
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
    notifyListeners();
  }

  /// Asks the sudo password until it works or is cancelled.
  Future<bool> askSudo(BuildContext context, String message) async {
    var note = message;
    final h = id;
    if (h == null) return false;
    for (;;) {
      if (!context.mounted) return false;
      final pw = await askPassword(
        context,
        'sudo password',
        '$note\n\nThe Neximus server keeps it in memory until you disconnect. It is never saved.',
        label: 'Password of ${str(status['user']).isEmpty ? 'the SSH user' : str(status['user'])}',
      );
      if (pw == null) return false;
      final r = await rawRequest(api, 'POST', '/api/linux/${Uri.encodeComponent(h)}/sudo', body: {'password': pw});
      if (r.ok) {
        _own[h] = r.map;
        notifyListeners();
        return true;
      }
      note = r.error;
    }
  }

  /// A request of these menus: asks the sudo password when the server needs it, then sends it again.
  Future<dynamic> request(BuildContext context, String method, String path, {Object? body, Map<String, dynamic>? query, Stream<List<int>> Function()? stream, int? length}) async {
    for (var attempt = 0; ; attempt++) {
      final r = await rawRequest(api, method, path, body: body, query: query, stream: stream?.call(), length: length);
      if (r.status == 403 && truthy(r.map['needsSudo']) && attempt < 3) {
        if (context.mounted && await askSudo(context, r.error)) continue;
        throw ApiError('Cancelled: this needs root.');
      }
      if (!r.ok) throw ApiError(r.error, status: r.status);
      return r.data;
    }
  }

  @override
  void dispose() {
    _servers.removeListener(_changed);
    _linux.removeListener(_changed);
    super.dispose();
  }
}

/// The machine bar (picker, state, Connect / Disconnect, sudo) and, when it is not connected, the panel shown
/// instead of the menu.
class LinuxGate extends StatelessWidget {
  const LinuxGate({super.key, required this.host, required this.child});
  final LinuxHost host;
  final Widget Function(BuildContext context) child;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: host,
      builder: (context, _) {
        final list = host.machines;
        final s = host.server;
        final body = list.isEmpty
            ? const EmptyState(icon: Icons.dns_outlined, title: 'No SSH servers yet', message: 'Add your Linux server in the SSH menu, then pick it here.')
            : host.busy
            ? Center(
                child: Column(mainAxisSize: MainAxisSize.min, children: [const CircularProgressIndicator(), const Gap(12), Text('Connecting to ${str(s?['name'])}…')]),
              )
            : !host.connected
            ? _offline(context, s)
            : KeyedSubtree(key: ValueKey('${host.id}'), child: child(context));
        return Column(
          children: [
            _bar(context, list),
            const Divider(height: 1),
            Expanded(child: body),
          ],
        );
      },
    );
  }

  Widget _offline(BuildContext context, Map<String, dynamic>? s) {
    final nx = Nx.of(context);
    final st = host.status;
    final local = truthy(s?['local']);
    return ListView(
      padding: EdgeInsets.all(pagePadding(context)),
      children: [
        const Gap(40),
        Icon(Icons.link_off, size: 44, color: nx.muted),
        const Gap(12),
        Text(
          str(s?['name']),
          textAlign: TextAlign.center,
          style: const TextStyle(fontSize: 17, fontWeight: FontWeight.w600),
        ),
        const Gap(4),
        Text(
          local ? 'The machine Neximus runs on · not connected' : '${host.target(s ?? {})}, over SSH · not connected',
          textAlign: TextAlign.center,
          style: TextStyle(color: nx.text2),
        ),
        const Gap(16),
        Center(
          child: FilledButton.icon(onPressed: () => host.connect(context), icon: const Icon(Icons.power_settings_new), label: const Text('Connect')),
        ),
        if (str(st['error']).isNotEmpty) ...[
          const Gap(12),
          Text(
            str(st['error']),
            textAlign: TextAlign.center,
            style: TextStyle(color: nx.bad),
          ),
        ],
        const Gap(16),
        Text(
          local ? 'Changes that need root use sudo: the app asks for the password of your user.' : 'Linux servers only. Changes that need root use sudo when the SSH user is not root.',
          textAlign: TextAlign.center,
          style: TextStyle(color: nx.muted, fontSize: 13),
        ),
      ],
    );
  }

  Widget _bar(BuildContext context, List<Map<String, dynamic>> list) {
    final nx = Nx.of(context);
    final st = host.status;
    final connected = host.connected;
    final stateText = host.busy
        ? 'connecting…'
        : connected
        ? 'connected'
        : 'not connected';
    final stateColor = host.busy
        ? nx.warn
        : connected
        ? nx.good
        : nx.muted;
    return Container(
      width: double.infinity,
      color: nx.surface,
      padding: const EdgeInsets.fromLTRB(12, 6, 8, 6),
      child: Wrap(
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 8,
        runSpacing: 4,
        children: [
          ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 300),
            child: DropdownButton<String>(
              isExpanded: true,
              isDense: true,
              underline: const SizedBox.shrink(),
              value: list.any((m) => m['id'] == host.id) ? host.id : null,
              hint: const Text('No SSH servers yet'),
              items: [
                for (final m in list)
                  DropdownMenuItem(
                    value: str(m['id']),
                    child: Text('${str(m['name'])}  (${host.target(m)})${truthy(host.statusOf(str(m['id']))['connected']) ? '  ●' : ''}', overflow: TextOverflow.ellipsis),
                  ),
              ],
              onChanged: list.isEmpty ? null : (v) => v == null ? null : host.select(v),
            ),
          ),
          StatusChip(stateText, color: stateColor),
          if (connected && !truthy(st['root']) && truthy(st['hasSudo']))
            ActionChip(
              avatar: Icon(truthy(st['sudoTyped']) ? Icons.check : Icons.key, size: 16),
              label: Text(truthy(st['sudoTyped']) ? 'sudo ✓' : 'sudo'),
              onPressed: () => host.askSudo(context, 'Changes that need root run with sudo as ${str(st['user'])}. Type its password.'),
            ),
          if (host.server != null) TextButton(onPressed: host.busy ? null : () => connected ? host.disconnect(context) : host.connect(context), child: Text(connected ? 'Disconnect' : 'Connect')),
          if (connected && host.info.isNotEmpty)
            Text(
              host.info,
              style: TextStyle(fontSize: 12, color: nx.muted),
              overflow: TextOverflow.ellipsis,
            ),
        ],
      ),
    );
  }
}

// ---------------------------------------------------------------- jobs on the server

/// The jobs these menus started (installs, deploys, certificates): followed until they end.
class Jobs extends ChangeNotifier {
  final Map<String, Map<String, dynamic>> running = {};
  bool _disposed = false;

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  Timer? _tick;
  final Map<String, ValueNotifier<Map<String, dynamic>>> _views = {};

  /// Follows `job` by polling `pollPath(id)`; returns the ended job. `live`: a dialog shows its output meanwhile.
  Future<Map<String, dynamic>> follow(BuildContext context, Map<String, dynamic> job, String Function(String id) pollPath, {bool live = false}) async {
    final api = AppState.read(context).api!;
    var j = job;
    final id = str(j['id']);
    running[id] = j;
    _tick ??= Timer.periodic(const Duration(seconds: 1), (_) => _notify());
    _notify();
    if (live) {
      show(context, id);
    } else {
      toast(context, '${str(j['title'])}: started');
    }
    while (j['state'] == 'running' && !_disposed) {
      await Future<void>.delayed(const Duration(milliseconds: 1500));
      if (_disposed) break;
      if (!AppState.instance.foreground) continue;
      try {
        j = asMap(await api.get(pollPath(id)));
      } catch (e) {
        if (e is ApiError && e.offline) continue;
        j = {...j, 'state': 'failed', 'error': '$e'};
      }
      running[id] = j;
      if (!_disposed) _views[id]?.value = j;
      _notify();
    }
    if (_disposed) return j;
    running.remove(id);
    _views[id]?.value = j;
    if (running.isEmpty) {
      _tick?.cancel();
      _tick = null;
    }
    _notify();
    if (context.mounted) {
      toast(context, j['state'] == 'done' ? '${str(j['title'])}: done' : '${str(j['title'])}: ${str(j['error'])}', error: j['state'] != 'done');
      if (!live && (str(j['output']).isNotEmpty || j['state'] == 'failed')) {
        await showTextDialog(context, str(j['title']), message: j['state'] == 'failed' ? str(j['error']) : null, error: true, text: str(j['output']).isEmpty ? null : str(j['output']));
      }
    }
    return j;
  }

  /// The live output of a running job in a dialog (it keeps running when the dialog closes).
  void show(BuildContext context, String id) {
    final j = running[id];
    if (j == null) return;
    final v = _views.putIfAbsent(id, () => ValueNotifier(j));
    showDialog<void>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(str(j['title'])),
        content: SizedBox(
          width: 640,
          child: ValueListenableBuilder<Map<String, dynamic>>(
            valueListenable: v,
            builder: (ctx, job, _) {
              final nx = Nx.of(ctx);
              final state = str(job['state']);
              return Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Text(
                    state == 'running'
                        ? '⏳ running for ${duration(job['startedAt'])}…'
                        : state == 'done'
                        ? 'Done.'
                        : str(job['error']),
                    style: TextStyle(
                      color: state == 'running'
                          ? nx.text2
                          : state == 'done'
                          ? nx.good
                          : nx.bad,
                    ),
                  ),
                  const Gap(8),
                  Flexible(child: LogView(text: str(job['output']).isEmpty ? '…' : str(job['output']), maxHeight: 420)),
                  const Gap(6),
                  Text('The job keeps running when you close this.', style: TextStyle(color: nx.muted, fontSize: 12)),
                ],
              );
            },
          ),
        ),
        actions: [TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Close'))],
      ),
    ).then((_) {
      if (!running.containsKey(id)) _views.remove(id);
    });
  }

  @override
  void dispose() {
    _disposed = true;
    _tick?.cancel();
    for (final v in _views.values) {
      v.dispose();
    }
    super.dispose();
  }
}

/// A monospace log that keeps to its end while new lines come (unless scrolled up).
class LogView extends StatefulWidget {
  const LogView({super.key, required this.text, this.maxHeight});
  final String text;
  final double? maxHeight;
  @override
  State<LogView> createState() => _LogViewState();
}

class _LogViewState extends State<LogView> {
  final _scroll = ScrollController();
  bool _atEnd = true;

  @override
  void initState() {
    super.initState();
    _scroll.addListener(() {
      if (_scroll.hasClients) _atEnd = _scroll.position.pixels >= _scroll.position.maxScrollExtent - 24;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) => _end());
  }

  @override
  void didUpdateWidget(LogView old) {
    super.didUpdateWidget(old);
    if (old.text != widget.text && _atEnd) WidgetsBinding.instance.addPostFrameCallback((_) => _end());
  }

  void _end() {
    if (mounted && _scroll.hasClients) _scroll.jumpTo(_scroll.position.maxScrollExtent);
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Container(
      constraints: BoxConstraints(maxHeight: widget.maxHeight ?? double.infinity),
      decoration: BoxDecoration(
        color: nx.field,
        borderRadius: BorderRadius.circular(8),
        border: Border.all(color: nx.line),
      ),
      child: Scrollbar(
        controller: _scroll,
        child: SingleChildScrollView(
          controller: _scroll,
          padding: const EdgeInsets.all(10),
          child: SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: SelectableText(
              widget.text,
              style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text, height: 1.35),
            ),
          ),
        ),
      ),
    );
  }
}

// ---------------------------------------------------------------- form pieces

/// A full-screen form (a page on a phone, centred on a tablet) with sections as chips, an error line and Save.
class FormPage extends StatefulWidget {
  const FormPage({super.key, required this.title, required this.sections, this.onSave, this.saveLabel = 'Save', this.error, this.initial, this.extraActions = const []});
  final String title;

  /// (key, label, builder); one section shows no chips
  final List<(String, String, WidgetBuilder)> sections;

  /// returns an error to show (null: done; the caller pops)
  final Future<void> Function(FormPageState form)? onSave;
  final String saveLabel;
  final String? error;
  final String? initial;
  final List<Widget> extraActions;

  @override
  State<FormPage> createState() => FormPageState();
}

class FormPageState extends State<FormPage> {
  late String section = widget.initial ?? (widget.sections.isEmpty ? '' : widget.sections.first.$1);
  String? error;

  /// a long error (command output) shown as a block
  bool errorBlock = false;
  Widget? errorAction;
  bool saving = false;

  @override
  void initState() {
    super.initState();
    error = widget.error;
  }

  void setError(String? e, {Widget? action}) {
    if (!mounted) return;
    setState(() {
      error = e;
      errorBlock = e != null && e.contains('\n');
      errorAction = action;
    });
  }

  void showSection(String key) => setState(() => section = key);

  void refresh() => setState(() {});

  Future<void> save() async {
    if (widget.onSave == null || saving) return;
    setState(() {
      saving = true;
      error = null;
    });
    try {
      await widget.onSave!(this);
    } catch (e) {
      setError('$e');
    } finally {
      if (mounted) setState(() => saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final current = widget.sections.where((s) => s.$1 == section).firstOrNull ?? (widget.sections.isEmpty ? null : widget.sections.first);
    return Scaffold(
      appBar: AppBar(
        title: Text(widget.title, overflow: TextOverflow.ellipsis),
        actions: [
          ...widget.extraActions,
          if (widget.onSave != null)
            Padding(
              padding: const EdgeInsets.only(right: 8),
              child: FilledButton(
                onPressed: saving ? null : save,
                child: saving ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : Text(widget.saveLabel),
              ),
            ),
        ],
      ),
      body: SafeArea(
        top: false,
        child: Column(
          children: [
            if (widget.sections.length > 1)
              SizedBox(
                height: 52,
                child: ListView(
                  scrollDirection: Axis.horizontal,
                  padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
                  children: [
                    for (final s in widget.sections)
                      Padding(
                        padding: const EdgeInsets.only(right: 6),
                        child: ChoiceChip(label: Text(s.$2), selected: s.$1 == current?.$1, onSelected: (_) => showSection(s.$1)),
                      ),
                  ],
                ),
              ),
            if (error != null)
              Container(
                width: double.infinity,
                margin: const EdgeInsets.fromLTRB(12, 4, 12, 4),
                padding: const EdgeInsets.all(10),
                decoration: BoxDecoration(
                  color: nx.bad.withValues(alpha: 0.1),
                  borderRadius: BorderRadius.circular(8),
                  border: Border.all(color: nx.bad.withValues(alpha: 0.4)),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    if (errorBlock)
                      ConstrainedBox(
                        constraints: const BoxConstraints(maxHeight: 200),
                        child: SingleChildScrollView(
                          child: SelectableText(
                            error!,
                            style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.bad),
                          ),
                        ),
                      )
                    else
                      Text(error!, style: TextStyle(color: nx.bad)),
                    ?errorAction,
                  ],
                ),
              ),
            Expanded(
              child: SingleChildScrollView(
                padding: EdgeInsets.fromLTRB(pagePadding(context), 8, pagePadding(context), 24 + MediaQuery.viewInsetsOf(context).bottom),
                child: MaxWidth(max: 760, child: current == null ? const SizedBox.shrink() : Builder(builder: current.$3)),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Opens a FormPage as a full-screen page; resolves with what it pops.
Future<T?> openForm<T>(BuildContext context, Widget page) => Navigator.of(context).push<T>(MaterialPageRoute(fullscreenDialog: true, builder: (_) => page));

/// A labelled text field (full width), with an optional hint under it.
class Field extends StatelessWidget {
  const Field(
    this.label,
    this.controller, {
    super.key,
    this.hint,
    this.help,
    this.lines = 1,
    this.mono = false,
    this.number = false,
    this.password = false,
    this.enabled = true,
    this.onChanged,
    this.suffix,
  });
  final String label;
  final TextEditingController controller;
  final String? hint, help;
  final int lines;
  final bool mono, number, password, enabled;
  final ValueChanged<String>? onChanged;
  final Widget? suffix;
  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: TextField(
        controller: controller,
        enabled: enabled,
        obscureText: password,
        minLines: lines > 1 ? lines : 1,
        maxLines: lines > 1 ? (lines < 6 ? lines + 6 : lines + 10) : 1,
        keyboardType: number ? TextInputType.number : (lines > 1 ? TextInputType.multiline : TextInputType.text),
        autocorrect: false,
        enableSuggestions: !mono,
        style: mono ? const TextStyle(fontFamily: mono_, fontSize: 13) : null,
        onChanged: onChanged,
        decoration: InputDecoration(labelText: label, hintText: hint, helperText: help, helperMaxLines: 4, suffixIcon: suffix, alignLabelWithHint: lines > 1),
      ),
    );
  }
}

const mono_ = 'JetBrainsMono';

/// A labelled dropdown of (value, label) pairs; a value not in the list shows as "(missing)".
class Pick<T> extends StatelessWidget {
  const Pick(this.label, this.value, this.options, this.onChanged, {super.key, this.help});
  final String label;
  final T value;
  final List<(T, String)> options;
  final ValueChanged<T>? onChanged;
  final String? help;
  @override
  Widget build(BuildContext context) {
    final opts = [...options, if (!options.any((o) => o.$1 == value)) (value, '$value (missing)')];
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: DropdownButtonFormField<T>(
        // a value changed from outside builds the field again
        key: ValueKey('$label|$value'),
        initialValue: value,
        isExpanded: true,
        decoration: InputDecoration(labelText: label, helperText: help, helperMaxLines: 4),
        items: [
          for (final o in opts)
            DropdownMenuItem<T>(
              value: o.$1,
              child: Text(o.$2, overflow: TextOverflow.ellipsis),
            ),
        ],
        onChanged: onChanged == null ? null : (v) => v == null ? null : onChanged!(v),
      ),
    );
  }
}

/// A switch line with a label and an optional explanation.
class Check extends StatelessWidget {
  const Check(this.label, this.value, this.onChanged, {super.key, this.help, this.enabled = true});
  final String label;
  final bool value;
  final ValueChanged<bool> onChanged;
  final String? help;
  final bool enabled;
  @override
  Widget build(BuildContext context) => SwitchListTile(
    contentPadding: EdgeInsets.zero,
    dense: true,
    title: Text(label),
    subtitle: help == null ? null : Text(help!, style: TextStyle(fontSize: 12, color: Nx.of(context).muted)),
    value: value,
    onChanged: enabled ? onChanged : null,
  );
}

/// Radio choices as chips (wrap on narrow screens).
class Choice<T> extends StatelessWidget {
  const Choice(this.value, this.options, this.onChanged, {super.key, this.label, this.disabled = const {}});
  final T value;
  final List<(T, String)> options;
  final ValueChanged<T> onChanged;
  final String? label;
  final Set<T> disabled;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.only(bottom: 12),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (label != null)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: Text(label!, style: TextStyle(color: Nx.of(context).muted, fontSize: 13)),
          ),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [for (final o in options) ChoiceChip(label: Text(o.$2), selected: o.$1 == value, onSelected: disabled.contains(o.$1) ? null : (_) => onChanged(o.$1))],
        ),
      ],
    ),
  );
}

/// A small hint paragraph.
class Hint extends StatelessWidget {
  const Hint(this.text, {super.key, this.warn = false, this.bad = false});
  final String text;
  final bool warn, bad;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Text(
        text,
        style: TextStyle(
          fontSize: 13,
          color: bad
              ? nx.bad
              : warn
              ? nx.warn
              : nx.muted,
        ),
      ),
    );
  }
}

/// A coloured dot for a state: ok (good), warn, off (muted).
class Dot extends StatelessWidget {
  const Dot(this.state, {super.key, this.size = 10});

  /// true / 'warn' / false
  final Object? state;
  final double size;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = state == true
        ? nx.good
        : state == 'warn'
        ? nx.warn
        : state == 'bad'
        ? nx.bad
        : nx.muted;
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(color: c, shape: BoxShape.circle),
    );
  }
}

/// One line of a setup list: a dot, a title, a detail and an optional action (it wraps under on a narrow screen).
class CheckLine extends StatelessWidget {
  const CheckLine(this.ok, this.label, this.detail, {super.key, this.action});
  final Object? ok;
  final String label, detail;
  final Widget? action;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 6),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Padding(padding: const EdgeInsets.only(top: 5, right: 10), child: Dot(ok)),
          Expanded(
            child: Wrap(
              spacing: 8,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              alignment: WrapAlignment.spaceBetween,
              children: [
                ConstrainedBox(
                  constraints: const BoxConstraints(minWidth: 160),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(label, style: const TextStyle(fontWeight: FontWeight.w600)),
                      if (detail.isNotEmpty) Text(detail, style: TextStyle(color: nx.text2, fontSize: 13)),
                    ],
                  ),
                ),
                ?action,
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// A row of small chips (badges).
class Badge0 extends StatelessWidget {
  const Badge0(this.text, {super.key, this.color, this.tooltip});
  final String text;
  final Color? color;
  final String? tooltip;
  @override
  Widget build(BuildContext context) {
    final c = color ?? Nx.of(context).muted;
    final w = Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      decoration: BoxDecoration(
        color: c.withValues(alpha: 0.12),
        borderRadius: BorderRadius.circular(6),
        border: Border.all(color: c.withValues(alpha: 0.35)),
      ),
      child: Text(
        text,
        style: TextStyle(fontSize: 11, color: c),
        overflow: TextOverflow.ellipsis,
      ),
    );
    return tooltip == null || tooltip!.isEmpty ? w : Tooltip(message: tooltip!, child: w);
  }
}

// ---------------------------------------------------------------- folder pickers

/// A folder on the machine the Neximus server runs on (GET /api/browse-folder: the folders of a path).
Future<String?> pickServerFolder(BuildContext context, {String initial = '', String title = 'Folder on the server'}) {
  return showDialog<String>(
    context: context,
    builder: (_) => _ServerFolders(initial: initial, title: title),
  );
}

class _ServerFolders extends StatefulWidget {
  const _ServerFolders({required this.initial, required this.title});
  final String initial, title;
  @override
  State<_ServerFolders> createState() => _ServerFoldersState();
}

class _ServerFoldersState extends State<_ServerFolders> {
  final _path = TextEditingController();
  String? _parent;
  List<Map<String, dynamic>> _folders = [];
  String? _error;
  bool _hidden = false;
  bool _loading = true;

  @override
  void initState() {
    super.initState();
    _open(widget.initial);
  }

  Future<void> _open(String p) async {
    setState(() => _loading = true);
    try {
      final r = asMap(await apiOf(context).get('/api/browse-folder', query: {'path': p, if (_hidden) 'hidden': '1'}));
      if (!mounted) return;
      setState(() {
        _path.text = str(r['path']);
        _parent = r['parent'] == null ? null : str(r['parent']);
        _folders = asMaps(r['folders']);
        _error = null;
        _loading = false;
      });
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = '$e';
          _loading = false;
        });
      }
    }
  }

  String _join(String dir, String name) => '${dir.endsWith('/') ? dir.substring(0, dir.length - 1) : dir}/$name';

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return AlertDialog(
      title: Text(widget.title),
      contentPadding: const EdgeInsets.fromLTRB(16, 12, 16, 0),
      content: SizedBox(
        width: 520,
        height: MediaQuery.sizeOf(context).height * 0.6,
        child: Column(
          children: [
            Row(
              children: [
                IconButton(icon: const Icon(Icons.arrow_upward), tooltip: 'Up', onPressed: _parent == null ? null : () => _open(_parent!)),
                Expanded(
                  child: TextField(
                    controller: _path,
                    style: const TextStyle(fontFamily: mono_, fontSize: 13),
                    onSubmitted: _open,
                    decoration: const InputDecoration(hintText: '/home/me/projects'),
                  ),
                ),
              ],
            ),
            CheckboxListTile(
              dense: true,
              contentPadding: EdgeInsets.zero,
              value: _hidden,
              title: const Text('Show hidden folders'),
              onChanged: (v) {
                _hidden = v == true;
                _open(_path.text);
              },
            ),
            if (_error != null)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Text(_error!, style: TextStyle(color: nx.bad)),
              ),
            Expanded(
              child: _loading
                  ? const LoadingView()
                  : _folders.isEmpty
                  ? Center(
                      child: Text('No folders here.', style: TextStyle(color: nx.muted)),
                    )
                  : ListView.builder(
                      itemCount: _folders.length,
                      itemBuilder: (_, i) => ListTile(
                        dense: true,
                        leading: Icon(Icons.folder, color: nx.warn),
                        title: Text(str(_folders[i]['name']), overflow: TextOverflow.ellipsis),
                        onTap: () => _open(_join(_path.text, str(_folders[i]['name']))),
                      ),
                    ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        FilledButton(onPressed: () => Navigator.pop(context, _path.text.trim()), child: const Text('Use this folder')),
      ],
    );
  }
}

/// The agents (id, name, folder, type) of the server, for the "agent folder" pickers.
Future<List<Map<String, dynamic>>> loadAgents(Api api) async {
  try {
    return asMaps(await api.get('/api/agents'));
  } catch (_) {
    return [];
  }
}
