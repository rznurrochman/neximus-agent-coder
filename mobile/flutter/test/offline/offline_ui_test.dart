// What the user sees of the offline mode: the banner of the app's frame (phone 320 / 411, tablet, light and dark,
// Retry, the changes waiting, the conflicts and their list), the shell showing the kept agents offline, and the
// agents' terminals: their output kept online, shown read-only offline with "[offline — last output from <time>]",
// the phone's own terminal (LocalRoutes.ws) used first, and a new connection when the server is back.
import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/core/offline_hooks.dart';
import 'package:neximus/core/terminal.dart';
import 'package:neximus/offline/cache_store.dart';
import 'package:neximus/offline/offline.dart';
import 'package:neximus/offline/offline_widgets.dart';
import 'package:neximus/offline/sync.dart';
import 'package:neximus/shell/home.dart';

import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';
import 'support.dart';

/// A terminal the phone opened itself (what lib/offline/ssh gives through LocalRoutes.ws).
class FakeLink implements TermLink {
  final _c = StreamController<dynamic>();
  final sent = <String>[];
  @override
  Stream<dynamic> get stream => _c.stream;
  @override
  void add(String message) => sent.add(message);
  @override
  Future<void> close() => _c.close();
  @override
  int? get closeCode => null;
  void out(String text) => _c.add(jsonEncode({'t': 'out', 'd': text}));
}

void main() {
  late FakeServer server;

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
  });
  tearDownAll(() => server.close());

  setUp(() async {
    await resetPrefs();
    server.routes.clear();
    server.patterns.clear();
    installFixtures(server);
    // (no notes: their texts would be fetched in the background right while a test takes the server down, and
    // dart:io reports a connection reset in the middle of a connect as an error of the test's zone)
    server.events = {...eventLists}..remove('notes');
    server.onSocket = null;
    await pairOffline(server);
  });
  tearDown(unpairOffline);

  Future<void> goOffline(WidgetTester tester) => tester.runAsync(() async {
        await server.down();
        await fails(AppState.instance.api!.get('/api/anything'));
        expect(Offline.instance.offline, isTrue);
      });

  /// Pumps (real I/O and frames) until [ok] holds: the writes started by the widgets finish in the test's zone.
  Future<void> pumpUntil(WidgetTester tester, Future<bool> Function() ok) async {
    for (var i = 0; i < 200; i++) {
      await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 15)));
      await tester.pump(const Duration(milliseconds: 20));
      if (await tester.runAsync(ok) == true) return;
    }
    fail('timed out');
  }

  String screen(WidgetTester tester) => tester.state<ServerTerminalState>(find.byType(ServerTerminal)).terminal.buffer.getText();

  for (final (size, dark) in const [(Size(320, 568), true), (Size(411, 891), false), (Size(1280, 800), true)]) {
    testWidgets('the banner at ${size.width.toInt()} dp (${dark ? 'dark' : 'light'}): offline, Retry, changes waiting, conflicts', (tester) async {
      setScreen(tester, size);
      await tester.pumpWidget(appFrame(
        OfflineFrame(child: Scaffold(appBar: AppBar(title: const Text('Docker')), body: const Center(child: Text('the menu')))),
        brightness: dark ? Brightness.dark : Brightness.light,
      ));
      expect(find.byKey(const ValueKey('offline-banner')), findsNothing);
      await goOffline(tester);
      await tester.pump();
      expect(find.textContaining('Offline · showing data from '), findsOneWidget);
      expect(find.text('Docker'), findsOneWidget, reason: 'the menu stays under it');
      expect(find.text('Retry'), findsOneWidget);
      // Retry: still away
      await tester.tap(find.text('Retry'));
      await pumpIo(tester, done: () => !Offline.instance.probing);
      expect(find.textContaining('Offline · '), findsOneWidget);
      // back: the banner goes (the probe in the real zone: the live events reconnect then)
      await tester.runAsync(() async {
        await server.up();
        await Offline.instance.probe();
      });
      await tester.pump();
      expect(find.byKey(const ValueKey('offline-banner')), findsNothing);
      // conflicts met by a sync: a banner until cleared, with their list
      OfflineSync.instance.conflicts = [
        {'kind': 'note', 'name': 'A rather long note title that has to fit somehow on a small phone', 'reason': 'Changed on the server meanwhile: both kept.', 'copy': 'A rather long note title (from phone, 2026-12-06 10:42)', 'at': DateTime.now().millisecondsSinceEpoch},
      ];
      OfflineSync.instance.changed();
      await tester.pump();
      expect(find.text('1 sync conflict · both versions kept'), findsOneWidget);
      await tester.tap(find.text('Show'));
      await tester.pumpAndSettle();
      expect(find.text('Sync conflicts'), findsOneWidget);
      expect(find.textContaining('(from phone, 2026-12-06 10:42)'), findsOneWidget);
      await tester.tap(find.text('Clear'));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('offline-banner')), findsNothing);
      expect(tester.takeException(), isNull);
      await unmount(tester);
    });
  }

  testWidgets('the shell offline: the banner over the Workspace, its agents from the phone', (tester) async {
    setScreen(tester, const Size(411, 891));
    await tester.runAsync(() => until(() => AppState.instance.events['agents'] is List));
    await goOffline(tester);
    await tester.pumpWidget(appFrame(const Shell()));
    await pumpIo(tester, done: () => find.text('Web app').evaluate().isNotEmpty);
    expect(find.textContaining('Offline · showing data from '), findsOneWidget);
    expect(find.text('Web app'), findsWidgets);
    expect(tester.takeException(), isNull);
    Offline.instance.stopProbes();
    await unmount(tester);
  });

  testWidgets('an agent\'s output is kept online, shown read-only offline, and live again when the server is back', (tester) async {
    setScreen(tester, const Size(411, 891));
    server.onSocket = (path, uri, ws) {
      if (path == '/ws/term') ws.add(jsonEncode({'t': 'replay', 'd': 'live output 42\r\n'}));
    };
    await tester.pumpWidget(appFrame(const Scaffold(body: ServerTerminal(key: ValueKey('t1'), path: '/ws/term', query: {'id': 'a1'}))));
    await pumpIo(tester, done: () => screen(tester).contains('live output 42'));
    expect(screen(tester), contains('live output 42'));
    // left: what it showed is kept (encrypted, per agent)
    await tester.pumpWidget(const SizedBox());
    await pumpUntil(tester, () async => '${(await OfflineCache.instance.get('term:/ws/term?id=a1'))?.data}'.contains('live output 42'));

    await goOffline(tester);
    await tester.pumpWidget(appFrame(const Scaffold(body: ServerTerminal(key: ValueKey('t2'), path: '/ws/term', query: {'id': 'a1'}))));
    await pumpIo(tester, done: () => find.textContaining('Offline · last output from ').evaluate().isNotEmpty);
    expect(screen(tester), contains('live output 42'));
    expect(screen(tester), contains('[offline — last output from '));
    expect(find.text('Retry'), findsOneWidget);
    // another agent, nothing kept
    await tester.pumpWidget(appFrame(const Scaffold(body: ServerTerminal(key: ValueKey('t3'), path: '/ws/term', query: {'id': 'a2'}))));
    await pumpIo(tester, done: () => find.text('Offline: the server cannot be reached').evaluate().isNotEmpty);
    expect(find.text('Offline: the server cannot be reached'), findsOneWidget);

    // the server is back: it connects again by itself, the server's screen replaces the kept one
    await tester.pumpWidget(appFrame(const Scaffold(body: ServerTerminal(key: ValueKey('t4'), path: '/ws/term', query: {'id': 'a1'}))));
    await pumpIo(tester, done: () => find.textContaining('Offline · last output').evaluate().isNotEmpty);
    server.onSocket = (path, uri, ws) {
      if (path == '/ws/term') ws.add(jsonEncode({'t': 'replay', 'd': 'fresh screen\r\n'}));
    };
    await tester.runAsync(() async {
      await server.up();
      await Offline.instance.probe();
    });
    await pumpIo(tester, done: () => screen(tester).contains('fresh screen'));
    expect(find.textContaining('Offline · '), findsNothing);
    expect(screen(tester), isNot(contains('[offline — last output')));
    expect(tester.takeException(), isNull);
    await unmount(tester);
  });

  testWidgets('offline, the phone\'s own terminal (LocalRoutes.ws) comes first', (tester) async {
    setScreen(tester, const Size(411, 891));
    final link = FakeLink();
    LocalRoutes.ws = (path, query) async => path == '/ws/ssh' ? link : null;
    await goOffline(tester);
    await tester.pumpWidget(appFrame(const Scaffold(body: ServerTerminal(key: ValueKey('t5'), path: '/ws/ssh', query: {'id': 's1'}))));
    await pumpIo(tester, done: () => link.sent.isNotEmpty);
    link.out('direct ssh prompt \$ ');
    await pumpIo(tester, done: () => screen(tester).contains('direct ssh prompt'));
    expect(find.textContaining('Offline'), findsNothing);
    // what is typed goes to the phone's link, in the server's protocol
    expect(jsonDecode(link.sent.first)['t'], 'resize');
    LocalRoutes.ws = null;
    Offline.instance.stopProbes();
    await unmount(tester);
  });
}
