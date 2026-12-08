// The Android side (Kotlin, mobile/flutter/android/app/src/main/kotlin/id/neximus/agentcoder/MainActivity.kt):
// channel "neximus/native". Every call has a fallback, so the app still runs if the Kotlin side lacks a method.
//
// Methods (Dart → Kotlin):
//   ready                                  Dart listens: the events kept since the start are sent now
//   deviceName → "Maker Model"            appVersion → {version, versionCode, sdk}
//   setServer {url, token, deviceId}      the notification service follows this server (null url: stops)
//   storedServer → {url, token, deviceId, name}?   the server the 0.4.x app was paired with (kept by the update)
//   notifyPrefs → {enabled, background, kinds: {kind: bool}, permission}
//   setNotifyPrefs {enabled?, background?, kinds?} → the same     (which notification kinds are shown)
//   lockPrefs → {enabled, afterSeconds, vault, available}   setLockPrefs {...} → the same
//   openUrl {url}                         shareText {text, subject?, title?}      shareDone {id}
//   notificationSettings                  (Android's notification settings of the app)
//   askNotifications → bool               (asks for the permission on Android 13+; whether they are on)
//   setLastAgent {id, name}               the app icon's dynamic shortcut "last agent" ("" id: removed)
//   installApk {path} → "started" | "permission" | "error"   an APK of <cache>/updates to Android's installer
//                                         ("permission": the setting to allow installs from Neximus was opened)
// Events (Kotlin → Dart, method "event" on the same channel): {kind: "notificationTap", target, type, data},
// {kind: "share", id, text?, subject?, files: [{name, mime, size, path}]}, {kind: "unpaired"}.
// The home-screen widget, the Quick Settings tile and the app icon's shortcuts arrive as notificationTap too
// (target "agent:<id>", "view:konsole", "view:vault", "vault-request:<id>", "transfers"; none: just the app).
// (`neximus://pair` links come through app_links, lib/main.dart.)
import 'dart:async';
import 'dart:convert';

import 'package:crypto/crypto.dart';
import 'package:flutter/services.dart';

class Native {
  static const channel = MethodChannel('neximus/native');
  static final _events = StreamController<Map<String, dynamic>>.broadcast();

  /// What Android tells the app: tapped notifications, shared text/files, a revoked device.
  static Stream<Map<String, dynamic>> get events => _events.stream;

  static void init() {
    channel.setMethodCallHandler((call) async {
      if (call.method == 'event' && call.arguments is Map) {
        _events.add(_map(call.arguments as Map));
      }
      return null;
    });
  }

  /// Dart listens to [events]: Android sends what it kept since the start (a cold start from a notification or a
  /// share). Call once a listener is attached.
  static Future<void> ready() => call('ready');

  static Map<String, dynamic> _map(Map m) => m.map((k, v) => MapEntry('$k', v is Map ? _map(v) : (v is List ? v.map((e) => e is Map ? _map(e) : e).toList() : v)));

  static Future<T?> call<T>(String method, [Object? args]) async {
    try {
      return await channel.invokeMethod<T>(method, args);
    } on MissingPluginException {
      return null;
    } on PlatformException {
      return null;
    }
  }

  static Future<String> deviceName() async => (await call<String>('deviceName')) ?? 'Android phone';

  static Future<({String version, int code})> appVersion() async {
    final m = await call<Map>('appVersion');
    return (version: '${m?['version'] ?? ''}', code: (m?['versionCode'] as num?)?.toInt() ?? 0);
  }

  /// The sha256 (hex) of a token, as the server keeps it: a rescan replaces this device.
  static Future<String> tokenHash(String token) async => sha256.convert(utf8.encode(token)).toString();

  static Future<void> setServer(String? url, String? token, String? deviceId) =>
      call('setServer', {'url': url, 'token': token, 'deviceId': deviceId});

  /// The server the previous (0.4.x) app was paired with, kept in the Android preferences.
  static Future<Map<String, dynamic>?> storedServer() async {
    final m = await call<Map>('storedServer');
    return m == null ? null : _map(m);
  }

  static Future<void> openUrl(String url) => call('openUrl', {'url': url});

  /// Back on the first page: the app goes to the background, kept as it is (Android's Home); closes it without the
  /// Kotlin side.
  static Future<void> moveToBack() async {
    final r = await call<bool>('moveToBack');
    if (r != true) await SystemNavigator.pop();
  }

  static Future<void> shareText(String text, {String? subject, String? title}) =>
      call('shareText', {'text': text, 'subject': ?subject, 'title': ?title});

  /// A share was sent or discarded: Android deletes its copies.
  static Future<void> shareDone(String id) => call('shareDone', {'id': id});

  static Future<void> notificationSettings() => call('notificationSettings');

  static String? _lastAgent;

  /// An agent's page was opened: the app icon's long-press menu offers it ("last agent"). Only a change is sent.
  static Future<void> setLastAgent(String id, String name) async {
    final key = '$id\n$name';
    if (key == _lastAgent) return;
    _lastAgent = key;
    await call('setLastAgent', {'id': id, 'name': name});
  }

  /// Hands an APK of the app's cache (`<cache>/updates`) to Android's package installer (lib/core/update.dart): "started",
  /// "permission" (Android's "install unknown apps" setting was opened first) or "error"; null without the Kotlin side.
  static Future<String?> installApk(String path) => call<String>('installApk', {'path': path});

  static Future<bool> askNotifications() async => (await call<bool>('askNotifications')) ?? false;

  static Future<NotifyPrefs> notifyPrefs() async => NotifyPrefs.from(await call<Map>('notifyPrefs'));

  static Future<NotifyPrefs> setNotifyPrefs({bool? enabled, bool? background, Map<String, bool>? kinds}) async =>
      NotifyPrefs.from(await call<Map>('setNotifyPrefs', {'enabled': ?enabled, 'background': ?background, 'kinds': ?kinds}));

  static Future<LockPrefs> lockPrefs() async => LockPrefs.from(await call<Map>('lockPrefs'));

  static Future<LockPrefs> setLockPrefs({bool? enabled, int? afterSeconds, bool? vault}) async =>
      LockPrefs.from(await call<Map>('setLockPrefs', {'enabled': ?enabled, 'afterSeconds': ?afterSeconds, 'vault': ?vault}));
}

/// The notification kinds of the server's /ws/notify the user can turn off, with their labels.
const notifyKinds = <String, String>{
  'agent.waiting': 'An agent waits for you',
  'agent.exited': 'An agent stopped on its own',
  'agent.limit': 'An account hit its usage limit',
  'vault.request': 'An agent asks the Vault',
  'guard': 'Guard events',
  'monitor': 'Monitor alerts',
  'publish': 'Publish flow notifications',
  'tasks': 'Background tasks finished / failed',
};

class NotifyPrefs {
  const NotifyPrefs({this.enabled = true, this.background = true, this.kinds = const {}, this.permission = true, this.known = false});
  final bool enabled, background;
  final Map<String, bool> kinds;
  /// Android lets the app show notifications
  final bool permission;
  /// the Kotlin side answered (false: not on Android / an old build)
  final bool known;

  bool kind(String k) => kinds[k] ?? true;

  static NotifyPrefs from(Map? m) {
    if (m == null) return const NotifyPrefs();
    final kinds = <String, bool>{};
    final k = m['kinds'];
    if (k is Map) k.forEach((key, v) => kinds['$key'] = v == true);
    return NotifyPrefs(enabled: m['enabled'] != false, background: m['background'] != false, kinds: kinds, permission: m['permission'] != false, known: true);
  }
}

class LockPrefs {
  const LockPrefs({this.enabled = false, this.afterSeconds = 60, this.vault = false, this.available = true, this.known = false});
  /// the app lock: fingerprint / face / the device's PIN to open the app
  final bool enabled;
  /// lock after this long in the background (0, 30, 60, 300)
  final int afterSeconds;
  /// confirm before a Vault value is shown or copied
  final bool vault;
  /// the phone has a screen lock (else the lock cannot work)
  final bool available;
  final bool known;

  static const afterChoices = <int, String>{0: 'At once', 30: '30 seconds', 60: '1 minute', 300: '5 minutes'};

  static LockPrefs from(Map? m) {
    if (m == null) return const LockPrefs();
    return LockPrefs(
      enabled: m['enabled'] == true,
      afterSeconds: (m['afterSeconds'] as num?)?.toInt() ?? 60,
      vault: m['vault'] == true,
      available: m['available'] != false,
      known: true,
    );
  }
}
