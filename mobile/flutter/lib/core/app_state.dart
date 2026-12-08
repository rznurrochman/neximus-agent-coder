// What the whole app shares: the paired server (kept in encrypted storage), the API, the live lists of /ws/events,
// the theme. Widgets read it with `AppState.of(context)` (it rebuilds them when it changes) or `AppState.read(context)`.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import '../offline/offline.dart';
import '../offline/offline_mode.dart';
import 'api.dart';

/// The server this phone is paired with.
class Server {
  Server({required this.url, required this.token, required this.deviceId, this.name = '', this.version = ''});
  final String url, token, deviceId, name, version;

  Map<String, dynamic> toJson() => {'url': url, 'token': token, 'deviceId': deviceId, 'name': name, 'version': version};
  static Server? fromJson(Map<String, dynamic>? j) => (j == null || (j['url'] ?? '') == '' || (j['token'] ?? '') == '')
      ? null
      : Server(url: j['url'], token: j['token'], deviceId: j['deviceId'] ?? '', name: j['name'] ?? '', version: j['version'] ?? '');
  String get host => Uri.tryParse(url)?.host ?? url;
}

class AppState extends ChangeNotifier with WidgetsBindingObserver {
  AppState._();
  static final AppState instance = AppState._();

  static const _storage = FlutterSecureStorage();

  Server? server;
  Api? api;
  ThemeMode themeMode = ThemeMode.system;
  bool loaded = false;
  /// the app is shown (not in the background): polling and live sockets only then
  bool foreground = true;

  late final Events events = Events(this);

  static AppState of(BuildContext context) => context.dependOnInheritedWidgetOfExactType<_AppScope>()!.notifier!;
  static AppState read(BuildContext context) => context.getInheritedWidgetOfExactType<_AppScope>()!.notifier!;

  Future<void> load() async {
    WidgetsBinding.instance.addObserver(this);
    try {
      final s = await _storage.read(key: 'server');
      server = s == null ? null : Server.fromJson((jsonDecode(s) as Map).cast<String, dynamic>());
      final t = await _storage.read(key: 'theme');
      themeMode = ThemeMode.values.firstWhere((m) => m.name == t, orElse: () => ThemeMode.system);
    } catch (_) {}
    _connect();
    loaded = true;
    notifyListeners();
  }

  void _connect() {
    api?.close();
    // (the offline mode follows the paired server: its stores, and whether it can be reached)
    unawaited(OfflineMode.attach(server));
    api = server == null ? null : Api(server!.url, server!.token);
    Api.onUnauthorized = () => SchedulerBinding.instance.addPostFrameCallback((_) => unpaired());
    events.restart();
  }

  Future<void> paired(Server s) async {
    server = s;
    await _storage.write(key: 'server', value: jsonEncode(s.toJson()));
    _connect();
    notifyListeners();
  }

  /// The server refused the token, or the user disconnected: back to pairing.
  Future<void> unpaired() async {
    if (server == null) return;
    server = null;
    await _storage.delete(key: 'server');
    _connect();
    notifyListeners();
    // (what was kept for offline goes with the pairing: the Vault's copy, the notes, the answers)
    await OfflineMode.forget();
  }

  Future<void> setTheme(ThemeMode m) async {
    themeMode = m;
    await _storage.write(key: 'theme', value: m.name);
    notifyListeners();
  }

  /// The device's name, sent when pairing.
  static String deviceName() => Platform.localHostname.isEmpty ? 'Android' : Platform.localHostname;

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final fg = state == AppLifecycleState.resumed;
    if (fg == foreground) return;
    foreground = fg;
    Offline.instance.setForeground(fg);
    if (!fg) OfflineMode.flush();
    events.restart();
    notifyListeners();
  }
}

/// Puts the state above the app.
class AppScope extends StatelessWidget {
  const AppScope({super.key, required this.child});
  final Widget child;
  @override
  Widget build(BuildContext context) => _AppScope(notifier: AppState.instance, child: child);
}

class _AppScope extends InheritedNotifier<AppState> {
  const _AppScope({required super.notifier, required super.child});
}

/// The live lists of the server's `/ws/events` (`{type: KIND, KIND: value}`): agents, publish, linux, monitor,
/// docker, podman, sql, vaultRequests, tasks, todos, notes, clis, konsole, accounts, local, servers, transfers.
/// Open while the app is in the foreground and paired; reconnects with a growing delay. Offline (lib/offline/) it
/// does not try (the offline mode's probe brings it back), and the lists keep their last value, kept on the phone
/// and read back at the start (lib/offline/offline_mode.dart OfflineEvents).
class Events {
  Events(this._app);
  final AppState _app;
  final Map<String, dynamic> _last = {};
  final Map<String, ValueNotifier<dynamic>> _notifiers = {};
  WebSocket? _socket;
  Timer? _retry;
  int _attempt = 0;
  final ValueNotifier<bool> connected = ValueNotifier(false);

  /// The latest value of a list (null before the server sent it).
  dynamic operator [](String kind) => _last[kind];

  /// A notifier of one list: `ValueListenableBuilder(valueListenable: events.watch('agents'), ...)`.
  ValueNotifier<dynamic> watch(String kind) => _notifiers.putIfAbsent(kind, () => ValueNotifier(_last[kind]));

  /// Called with each list the server sends (the offline mode keeps them).
  static void Function(String kind, dynamic value)? onValue;

  /// A list kept on the phone (the start, offline): set unless the server sent it already.
  void restore(String kind, dynamic value) {
    if (_last[kind] != null) return;
    _last[kind] = value;
    _notifiers[kind]?.value = value;
  }

  /// A list changed on the phone (offline changes of Notes): shown like the server's, not kept as the server's.
  void setLocal(String kind, dynamic value) {
    _last[kind] = value;
    _notifiers[kind]?.value = value;
  }

  void restart() {
    _retry?.cancel();
    _socket?.close();
    _socket = null;
    connected.value = false;
    if (_app.api != null && _app.foreground) _open();
  }

  Future<void> _open() async {
    final api = _app.api;
    if (api == null || !_app.foreground || Offline.instance.isOffline(api.baseUrl)) return;
    try {
      final s = await api.ws('/ws/events');
      if (!identical(api, _app.api) || !_app.foreground) {
        s.close();
        return;
      }
      _socket = s;
      _attempt = 0;
      connected.value = true;
      s.listen((msg) {
        if (msg is! String) return;
        try {
          final v = jsonDecode(msg);
          if (v is Map && v['type'] is String) {
            final kind = v['type'] as String;
            _last[kind] = v[kind];
            _notifiers[kind]?.value = v[kind];
            onValue?.call(kind, v[kind]);
          }
        } catch (_) {}
      }, onDone: _lost, onError: (_) => _lost(), cancelOnError: true);
    } catch (_) {
      _lost();
    }
  }

  void _lost() {
    _socket = null;
    connected.value = false;
    final api = _app.api;
    if (api == null || !_app.foreground || Offline.instance.isOffline(api.baseUrl)) return;
    _attempt++;
    _retry?.cancel();
    _retry = Timer(Duration(seconds: _attempt < 5 ? 1 << _attempt : 30), _open);
  }
}
