// Shared test setup: the platform channels the app touches at start (neximus/native, flutter_secure_storage,
// path_provider, shared_preferences), a paired AppState pointing at a FakeServer, and a pump that lets the real
// socket I/O of the fake server happen (testWidgets runs in a fake-time zone).
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/core/prefs.dart';
import 'package:neximus/core/theme.dart';
import 'package:neximus/core/widgets.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'fake_server.dart';

/// Calls the app made to the Kotlin side (neximus/native), for assertions.
final List<MethodCall> nativeCalls = [];
/// Answers of the Kotlin side per method, over the defaults (a test sets them; cleared by [resetNative]).
final Map<String, Object? Function(dynamic args)> nativeAnswers = {};
/// Calls to share_plus (Android's share sheet).
final List<MethodCall> shareCalls = [];

void resetNative() {
  nativeCalls.clear();
  nativeAnswers.clear();
  shareCalls.clear();
}
final Map<String, String> secureStore = {};
late Directory tempDir;

/// Mocks every platform channel the app uses at start; call from setUpAll (after the binding exists).
Future<void> mockPlatform() async {
  TestWidgetsFlutterBinding.ensureInitialized();
  // flutter_test answers every HttpClient with 400 unless the overrides are removed: the fake server is real.
  HttpOverrides.global = null;
  tempDir = await Directory.systemTemp.createTemp('nx_flutter_test');
  final m = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  m.setMockMethodCallHandler(const MethodChannel('neximus/native'), (call) async {
    nativeCalls.add(call);
    final answer = nativeAnswers[call.method];
    if (answer != null) return answer(call.arguments);
    switch (call.method) {
      case 'deviceName':
        return 'Test Phone';
      case 'appVersion':
        return {'version': '0.5.2', 'versionCode': 5002, 'sdk': 34};
      case 'notifyPrefs':
      case 'setNotifyPrefs':
        return {'enabled': true, 'background': true, 'kinds': <String, bool>{}, 'permission': true};
      case 'lockPrefs':
      case 'setLockPrefs':
        return {'enabled': false, 'afterSeconds': 60, 'vault': false, 'available': true};
    }
    return null;
  });
  m.setMockMethodCallHandler(const MethodChannel('plugins.it_nomads.com/flutter_secure_storage'), (call) async {
    final args = (call.arguments as Map?) ?? const {};
    final key = '${args['key']}';
    switch (call.method) {
      case 'read':
        return secureStore[key];
      case 'write':
        secureStore[key] = '${args['value']}';
        return null;
      case 'delete':
        secureStore.remove(key);
        return null;
      case 'readAll':
        return Map<String, String>.from(secureStore);
      case 'deleteAll':
        secureStore.clear();
        return null;
      case 'containsKey':
        return secureStore.containsKey(key);
    }
    return null;
  });
  m.setMockMethodCallHandler(const MethodChannel('plugins.flutter.io/path_provider'), (call) async => tempDir.path);
  m.setMockMethodCallHandler(const MethodChannel('dev.fluttercommunity.plus/share'), (call) async {
    shareCalls.add(call);
    return 'dev.fluttercommunity.plus/share/unavailable';
  });
  await resetPrefs();
  await loadAppFonts();
}

/// Forgets what the menus remembered (the tab, the picked host...): each test starts like a fresh install.
Future<void> resetPrefs() async {
  SharedPreferences.setMockInitialValues({});
  await Prefs.load();
}

/// The app's real fonts (pubspec.yaml), so text is measured as on a phone (the test font is wider: every glyph a
/// square) and an overflow found is a real one.
Future<void> loadAppFonts() async {
  const fonts = {
    'Inter': ['assets/fonts/Inter.ttf', 'assets/fonts/Inter-Medium.ttf'],
    'Exo2': ['assets/fonts/Exo2-SemiBold.ttf'],
    'JetBrainsMono': ['assets/fonts/JetBrainsMono-Regular.ttf', 'assets/fonts/JetBrainsMono-Bold.ttf'],
  };
  for (final e in fonts.entries) {
    final loader = FontLoader(e.key);
    for (final f in e.value) {
      loader.addFont(rootBundle.load(f));
    }
    await loader.load();
  }
}

/// Pairs the app with [server] and opens the live-events socket (in the real zone: call it from setUpAll, so no
/// timer of the socket belongs to a test's fake time).
Future<void> pairWith(FakeServer server) async {
  final app = AppState.instance;
  app.api?.close();
  app.server = Server(url: server.url, token: 'nxd_test', deviceId: 'dev1', name: 'test');
  app.api = Api(server.url, 'nxd_test');
  app.loaded = true;
  app.events.restart();
  for (var i = 0; i < 200 && !app.events.connected.value; i++) {
    await Future<void>.delayed(const Duration(milliseconds: 10));
  }
  // (the first lists arrive right after the upgrade)
  await Future<void>.delayed(const Duration(milliseconds: 100));
}

/// Unmounts the page and lets the HttpClients' idle-connection timers (30 s, created in the test's fake time) run
/// out, so the test ends without pending timers.
Future<void> unmount(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 20)));
  await tester.pump(const Duration(seconds: 31));
  await tester.pump(const Duration(seconds: 31));
}

/// A MaterialApp with the app's themes and state around [child], as the shell puts a menu.
Widget appFrame(Widget child, {Brightness brightness = Brightness.dark, String menuName = ''}) => AppScope(
      child: MaterialApp(
        debugShowCheckedModeBanner: false,
        theme: buildTheme(Brightness.light),
        darkTheme: buildTheme(Brightness.dark),
        themeMode: brightness == Brightness.dark ? ThemeMode.dark : ThemeMode.light,
        home: MenuName(name: menuName, child: child),
      ),
    );

/// Sets the logical screen size of the test view.
void setScreen(WidgetTester tester, Size size) {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
}

/// Pumps frames while letting real I/O (the fake server's sockets) run, until [done] holds or [rounds] pass.
Future<void> pumpIo(WidgetTester tester, {bool Function()? done, int rounds = 40, Duration step = const Duration(milliseconds: 15)}) async {
  for (var i = 0; i < rounds; i++) {
    await tester.runAsync(() => Future<void>.delayed(step));
    await tester.pump(const Duration(milliseconds: 50));
    if (done != null && done()) {
      // a few more frames: the content builds, its own follow-up calls answer
      for (var k = 0; k < 4; k++) {
        await tester.runAsync(() => Future<void>.delayed(step));
        await tester.pump(const Duration(milliseconds: 50));
      }
      return;
    }
  }
}
