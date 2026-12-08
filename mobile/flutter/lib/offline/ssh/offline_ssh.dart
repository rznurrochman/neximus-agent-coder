// Direct SSH from the phone while the server is offline: the phone keeps the server's SSH hosts with their
// passwords and keys (GET /api/offline/ssh, when Settings > This phone allows it: at the start, every 30 minutes
// while the app is shown, and on "Sync now"), encrypted on the phone (ssh_store.dart). While the server cannot be
// reached, the SSH menus' calls and terminals are answered by the phone's own SSH connections (offline_core.dart,
// through LocalRoutes of lib/core/offline_hooks.dart); back online, everything goes through the server again.
//
// `OfflineSsh.init()` is called once from main.dart.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../../core/app_state.dart';
import '../../core/offline_hooks.dart';
import '../../core/prefs.dart';
import '../offline.dart';
import 'offline_core.dart';
import 'ssh_store.dart';

/// How the last sync went (Settings shows it).
class SshSyncState {
  const SshSyncState({this.busy = false, this.at, this.error, this.hosts = 0});
  final bool busy;
  final DateTime? at;
  final String? error;
  final int hosts;
}

class OfflineSsh {
  static final core = OfflineSshCore(push: _push);
  static final ValueNotifier<SshSyncState> state = ValueNotifier(const SshSyncState());
  static const _every = Duration(minutes: 30);
  static Timer? _timer;
  static bool _inited = false;
  static String? _url;

  /// Settings > This phone: "Keep SSH hosts and their passwords/keys on this phone for offline use" (default on).
  static bool get enabled => Prefs.flag('offline.sshHosts') ?? true;

  static Future<void> init() async {
    if (_inited) return;
    _inited = true;
    LocalRoutes.http = core.http;
    LocalRoutes.ws = core.ws;
    await SshStore.instance.load();
    _url = AppState.instance.server?.url;
    _checkSource();
    _publish();
    AppState.instance.addListener(_appChanged);
    Offline.instance.onOffline.add(_wentOffline);
    Offline.instance.onBackOnline.add(_backOnline);
    _timer?.cancel();
    _timer = Timer.periodic(_every, (_) {
      if (AppState.instance.foreground) unawaited(sync());
    });
    unawaited(sync());
  }

  /// The copy of another server (the phone was paired again elsewhere, or unpaired) is not kept.
  static void _checkSource() {
    final s = SshStore.instance;
    final url = AppState.instance.server?.url;
    if (s.hasData && (url == null || s.source != AppState.instance.api?.baseUrl)) unawaited(s.clear().then((_) => _publish()));
  }

  static void _appChanged() {
    final url = AppState.instance.server?.url;
    if (url != _url) {
      _url = url;
      core.onlineAgain();
      _checkSource();
      if (url != null) unawaited(sync());
    }
  }

  /// The server stopped answering: the SSH page and the Linux menus list the servers of /ws/events, so the
  /// phone's copy is shown when none was kept.
  static void _wentOffline() {
    if (core.ready && AppState.instance.events['servers'] == null) _push('servers', core.serverViews());
  }

  /// Back online: the server takes over, the next offline session asks for the fingerprint again, a fresh copy.
  static Future<void> _backOnline() async {
    core.onlineAgain();
    SshStore.instance.lock();
    await sync();
  }

  static void _push(String kind, dynamic value) {
    final api = AppState.instance.api;
    if (api == null || !Offline.instance.isOffline(api.baseUrl)) return;
    AppState.instance.events.setLocal(kind, value);
  }

  static void _publish({String? error, bool busy = false}) {
    final s = SshStore.instance;
    final at = s.exportedAt;
    state.value = SshSyncState(busy: busy, at: at == null ? null : DateTime.fromMillisecondsSinceEpoch(at), error: error, hosts: s.servers.where((x) => x.usable).length);
  }

  /// Turns keeping the hosts on or off; off deletes the phone's copy at once.
  static Future<void> setEnabled(bool on) async {
    await Prefs.setFlag('offline.sshHosts', on);
    if (on) {
      await sync();
    } else {
      core.onlineAgain();
      await SshStore.instance.clear();
      _publish();
    }
  }

  static bool _syncing = false;

  /// Takes the server's export now (when allowed and the server answers). Null: done, else why not.
  static Future<String?> sync() async {
    final api = AppState.instance.api;
    if (api == null || !enabled || _syncing) return null;
    if (Offline.instance.isOffline(api.baseUrl)) return 'The server cannot be reached now: the copy on the phone stays as it is.';
    _syncing = true;
    _publish(busy: true);
    final client = HttpClient()..connectionTimeout = const Duration(seconds: 15);
    String? error;
    try {
      // (straight to the server: never through the offline cache, which keeps answers unencrypted)
      final req = await client.getUrl(api.uri('/api/offline/ssh')).timeout(const Duration(seconds: 20));
      api.headers.forEach(req.headers.set);
      final r = await req.close().timeout(const Duration(seconds: 60));
      final text = await r.transform(utf8.decoder).join();
      if (r.statusCode == 404) {
        error = 'The server is older than this app: update it to keep its SSH hosts on the phone.';
      } else if (r.statusCode >= 400) {
        String msg = 'The server answered ${r.statusCode}';
        try {
          final v = jsonDecode(text);
          if (v is Map && v['error'] != null) msg = '${v['error']}';
        } catch (_) {}
        error = msg;
      } else {
        final v = jsonDecode(text);
        if (v is! Map || v['servers'] is! List) {
          error = 'The server sent no SSH hosts.';
        } else if (enabled && identical(api, AppState.instance.api)) {
          await SshStore.instance.keep(v.cast<String, dynamic>(), api.baseUrl);
        }
      }
    } catch (e) {
      error = e is TimeoutException ? 'The server did not answer in time.' : 'Could not reach the server ($e).';
    } finally {
      client.close(force: true);
      _syncing = false;
    }
    _publish(error: error);
    return error;
  }
}
