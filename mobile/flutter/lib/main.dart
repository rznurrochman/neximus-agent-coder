// Neximus for Android: a client of a paired Neximus server (docs/flutter-app.md).
import 'dart:async';

import 'package:app_links/app_links.dart';
import 'package:flutter/material.dart';

import 'core/app_state.dart';
import 'core/lock.dart';
import 'core/native.dart';
import 'core/prefs.dart';
import 'core/share.dart';
import 'core/theme.dart';
import 'core/transfers.dart';
import 'offline/ssh/offline_ssh.dart';
import 'pairing/pair_page.dart';
import 'shell/home.dart';
import 'shell/menus.dart';
import 'shell/splash.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  Native.init();
  // (the preferences first: the offline mode reads them as soon as the paired server is known)
  await Prefs.load();
  await AppState.instance.load();
  await _keepOldPairing();
  await AppLock.load();
  await OfflineSsh.init();
  runApp(const AppScope(child: NeximusApp()));
}

/// The update from the 0.4.x app: it kept its server and token in the Android preferences, which the Kotlin side
/// still has; the phone stays paired without a new scan.
Future<void> _keepOldPairing() async {
  final app = AppState.instance;
  if (app.server != null) return;
  final s = await Native.storedServer();
  final url = '${s?['url'] ?? ''}';
  final token = '${s?['token'] ?? ''}';
  if (url.isEmpty || token.isEmpty) return;
  await app.paired(Server(url: url, token: token, deviceId: '${s?['deviceId'] ?? ''}', name: '${s?['name'] ?? ''}'));
}

/// The menu a tapped notification leads to: by the event's kind (agent.* → Workspace, vault.* → Vault, guard /
/// monitor → Monitor, publish → Publish, tasks → Background tasks) or the target the Kotlin side made.
String? menuOfNotification(Map<String, dynamic> e) {
  final type = '${e['type'] ?? ''}';
  final target = '${e['target'] ?? ''}';
  if (type.startsWith('agent.') || target.startsWith('agent:')) return type == 'agent.limit' && !target.startsWith('agent:') ? 'accounts' : 'agents';
  if (type.startsWith('vault.') || target.startsWith('vault-request:')) return 'vault';
  if (type == 'guard' || type == 'monitor') return 'monitor';
  if (type == 'publish') return 'publish';
  if (type == 'tasks') return 'tasks';
  if (target.startsWith('view:')) {
    final v = target.substring(5);
    if (v == 'guard') return 'monitor';
    if (menus.any((m) => m.key == v)) return v;
  }
  return null;
}

class NeximusApp extends StatefulWidget {
  const NeximusApp({super.key});
  @override
  State<NeximusApp> createState() => _NeximusAppState();
}

class _NeximusAppState extends State<NeximusApp> {
  final _nav = GlobalKey<NavigatorState>();
  StreamSubscription? _links;
  StreamSubscription? _native;
  String? _pendingLink;
  String? _lastLink;

  @override
  void initState() {
    super.initState();
    final links = AppLinks();
    links.getInitialLink().then((u) => u == null ? null : _link(u.toString()));
    _links = links.uriLinkStream.listen((u) => _link(u.toString()));
    // what Android tells: tapped notifications, shares, a revoked device (then the events kept since the start)
    _native = Native.events.listen(_nativeEvent);
    Native.ready();
    // the notification service follows the paired server
    AppState.instance.addListener(_syncNative);
    _syncNative();
  }

  String? _lastServer;
  void _syncNative() {
    final s = AppState.instance.server;
    final key = s == null ? null : '${s.url}|${s.token}';
    if (key == _lastServer) return;
    _lastServer = key;
    Native.setServer(s?.url, s?.token, s?.deviceId);
  }

  void _nativeEvent(Map<String, dynamic> e) {
    switch (e['kind']) {
      case 'notificationTap' when e['target'] == 'transfers':
        // (a download of the app: its list)
        WidgetsBinding.instance.addPostFrameCallback((_) {
          final ctx = _nav.currentContext;
          if (ctx != null && ctx.mounted) showTransfers(ctx);
        });
      case 'notificationTap':
        final menu = menuOfNotification(e);
        // the item too: an agent ("agent:ID") or a Vault request ("vault-request:ID"); the menu takes it
        final target = '${e['target'] ?? ''}';
        final item = target.contains(':') && !target.startsWith('view:') ? target.substring(target.indexOf(':') + 1) : null;
        if (menu != null && AppState.instance.server != null) Shell.show(menu, target: item);
      case 'share':
        // (after the frame: a cold start builds the shell first)
        WidgetsBinding.instance.addPostFrameCallback((_) {
          final ctx = _nav.currentContext;
          if (ctx != null && ctx.mounted) openShareSheet(ctx, e);
        });
      case 'unpaired':
        AppState.instance.unpaired();
    }
  }

  /// A `neximus://pair` link: pair (again) with it.
  void _link(String url) {
    if (parsePairLink(url) == null) return;
    // (app_links gives the link that started the app twice: getInitialLink and the stream; a second page would pair
    // again with the code the first one used, and stay over the app with "code used")
    if (url == _lastLink) return;
    _lastLink = url;
    final nav = _nav.currentState;
    if (nav == null) {
      _pendingLink = url;
      return;
    }
    nav.push(MaterialPageRoute(builder: (_) => PairPage(initialLink: url)));
  }

  @override
  void dispose() {
    _links?.cancel();
    _native?.cancel();
    AppState.instance.removeListener(_syncNative);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final app = AppState.of(context);
    return MaterialApp(
      title: 'Neximus',
      navigatorKey: _nav,
      debugShowCheckedModeBanner: false,
      theme: buildTheme(Brightness.light),
      darkTheme: buildTheme(Brightness.dark),
      themeMode: app.themeMode,
      // the app lock covers every page (lib/core/lock.dart)
      builder: (context, child) => AppLock(child: child ?? const SizedBox.shrink()),
      home: !app.loaded
          ? Splash(onDone: () {}, waitForServer: false)
          : app.server == null
              ? PairPage(key: const ValueKey('pair'), initialLink: _takePending())
              // (the splash until the server answers, over the shell that loads behind it)
              : const SplashOver(key: ValueKey('shell'), child: Shell()),
    );
  }

  String? _takePending() {
    final l = _pendingLink;
    _pendingLink = null;
    return l;
  }
}
