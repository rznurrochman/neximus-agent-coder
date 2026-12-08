// Pairing and unpairing, end to end against the fake server: the pairing page (code or password), what is kept
// (flutter_secure_storage), and a revoked token (401 "Log in first.") sending the app back to pairing.
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/pairing/pair_page.dart';

import '../support/fake_server.dart';
import '../support/harness.dart';

void main() {
  late FakeServer server;

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
  });
  tearDownAll(() => server.close());

  setUp(() {
    server.routes.clear();
    server.seen.clear();
    secureStore.clear();
    AppState.instance
      ..server = null
      ..api = null;
  });

  /// Unpairs (closes the live socket and its timers) and lets the idle HTTP timers run out.
  Future<void> leave(WidgetTester tester) async {
    await tester.runAsync(() => AppState.instance.unpaired());
    await unmount(tester);
  }

  for (final size in const [Size(320, 568), Size(411, 891), Size(1280, 800)]) {
    testWidgets('the page fits ${size.width.toInt()}×${size.height.toInt()}; Connect without a code says what is missing', (tester) async {
      setScreen(tester, size);
      await tester.pumpWidget(appFrame(const PairPage()));
      expect(find.text('Scan QR code'), findsOneWidget);
      await tester.ensureVisible(find.text('Connect'));
      await tester.tap(find.text('Connect'));
      await tester.pump();
      expect(find.text('Type the server address and the code.'), findsOneWidget);
      await unmount(tester);
    });
  }

  testWidgets('a pairing code: POST /api/devices/pair, the server kept in secure storage', (tester) async {
    setScreen(tester, const Size(411, 891));
    server.routes['POST /api/devices/pair'] = (_, body) => {
          'token': 'nxd_paired',
          'device': {'id': 'dev7', 'name': 'Test Phone'},
          'server': {'version': '9.9.9', 'apiVersion': 1},
        };
    await tester.pumpWidget(appFrame(const PairPage()));
    await tester.enterText(find.widgetWithText(TextField, 'Server address'), '${server.url}/');
    await tester.enterText(find.widgetWithText(TextField, 'Pairing code'), ' 123456 ');
    await tester.ensureVisible(find.text('Connect'));
    await tester.tap(find.text('Connect'));
    await pumpIo(tester, done: () => AppState.instance.server != null);

    final s = AppState.instance.server!;
    expect((s.url, s.token, s.deviceId, s.name, s.version), (server.url, 'nxd_paired', 'dev7', 'Test Phone', '9.9.9'));
    expect(AppState.instance.api?.baseUrl, server.url);
    expect(secureStore['server'], contains('nxd_paired'));
    final sent = server.seen.firstWhere((r) => r.uri.path == '/api/devices/pair');
    expect(sent.body, '{"code":"123456","name":"Test Phone"}', reason: 'the code trimmed, the device name from Android, no `replaces` on a first pairing');
    await leave(tester);
    expect(secureStore.containsKey('server'), isFalse);
  });

  testWidgets('a refused code shows the server\'s words', (tester) async {
    setScreen(tester, const Size(411, 891));
    server.routes['POST /api/devices/pair'] = (_, _) => const Reply(403, {'error': 'This code expired. Show a new one.'});
    await tester.pumpWidget(appFrame(const PairPage()));
    await tester.enterText(find.widgetWithText(TextField, 'Server address'), server.url);
    await tester.enterText(find.widgetWithText(TextField, 'Pairing code'), '000000');
    await tester.ensureVisible(find.text('Connect'));
    await tester.tap(find.text('Connect'));
    await pumpIo(tester, done: () => find.textContaining('This code expired').evaluate().isNotEmpty);
    expect(find.textContaining('This code expired'), findsOneWidget);
    expect(AppState.instance.server, isNull);
    await unmount(tester);
  });

  testWidgets('the server\'s password instead: POST /api/devices/login', (tester) async {
    setScreen(tester, const Size(411, 891));
    server.routes['POST /api/devices/login'] = (_, _) => {
          'token': 'nxd_pw',
          'device': {'id': 'd2', 'name': 'Test Phone'},
          'server': {'version': '9.9.9'},
        };
    await tester.pumpWidget(appFrame(const PairPage()));
    await tester.ensureVisible(find.text('Use the server\'s password instead'));
    await tester.tap(find.text('Use the server\'s password instead'));
    await tester.pump();
    await tester.enterText(find.widgetWithText(TextField, 'Server address'), server.url);
    await tester.enterText(find.widgetWithText(TextField, 'Password of the server'), 'secret');
    await tester.ensureVisible(find.text('Connect'));
    await tester.tap(find.text('Connect'));
    await pumpIo(tester, done: () => AppState.instance.server != null);
    expect(AppState.instance.server?.token, 'nxd_pw');
    expect(server.seen.firstWhere((r) => r.uri.path == '/api/devices/login').body, '{"password":"secret","name":"Test Phone"}');
    await leave(tester);
  });

  testWidgets('a pairing link (neximus://pair) pairs at once', (tester) async {
    setScreen(tester, const Size(411, 891));
    server.routes['POST /api/devices/pair'] = (_, body) => {'token': 'nxd_link', 'device': {'id': 'd3'}};
    final link = 'neximus://pair?u=${Uri.encodeComponent(server.url)}&c=LINK42';
    await tester.pumpWidget(appFrame(PairPage(initialLink: link)));
    await pumpIo(tester, done: () => AppState.instance.server != null);
    expect(AppState.instance.server?.token, 'nxd_link');
    // (only the pairing call: once paired, the offline mode may take its copy of the Vault)
    expect(server.seen.where((r) => r.uri.path == '/api/devices/pair').single.body, contains('"code":"LINK42"'));
    await leave(tester);
  });

  testWidgets('a revoked token (401 "Log in first.") unpairs the app after the frame', (tester) async {
    await tester.runAsync(() => AppState.instance.paired(Server(url: server.url, token: 'nxd_old', deviceId: 'd', name: 'n')));
    expect(secureStore['server'], contains('nxd_old'));
    server.routes['/api/agents'] = (_, _) => const Reply(401, {'error': 'Log in first.'});
    await tester.pumpWidget(appFrame(const SizedBox()));
    Object? error;
    await tester.runAsync(() async {
      try {
        await AppState.instance.api!.get('/api/agents');
      } catch (e) {
        error = e;
      }
    });
    expect('$error', 'This phone is no longer paired with the server');
    expect(AppState.instance.server, isNotNull, reason: 'unpaired after the frame');
    await tester.pump();
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 50)));
    expect(AppState.instance.server, isNull);
    expect(AppState.instance.api, isNull);
    expect(secureStore.containsKey('server'), isFalse);
    await unmount(tester);
  });

  testWidgets('a handler\'s own 401 (a wrong sudo password) keeps the pairing', (tester) async {
    await tester.runAsync(() => AppState.instance.paired(Server(url: server.url, token: 'nxd_keep', deviceId: 'd', name: 'n')));
    server.routes['/api/x'] = (_, _) => const Reply(401, {'error': 'Wrong password.', 'needsSudo': true});
    await tester.pumpWidget(appFrame(const SizedBox()));
    await tester.runAsync(() => AppState.instance.api!.get('/api/x').catchError((_) => null));
    await tester.pump();
    expect(AppState.instance.server?.token, 'nxd_keep');
    await leave(tester);
  });
}
