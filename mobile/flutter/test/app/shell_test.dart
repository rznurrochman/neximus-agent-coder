// The paired app's frame (lib/shell/home.dart) against the fake server: the bottom bar + Menu grid on a phone, the
// rail on a small tablet, the drawer on a large one; every menu opened through it; the update banner of
// lib/core/update.dart (manual only: nothing on start); menu targets.
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/update.dart';
import 'package:neximus/core/widgets.dart';
import 'package:neximus/shell/home.dart';
import 'package:neximus/shell/menus.dart';

import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';
import '../support/smoke.dart';

void main() {
  late FakeServer server;

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
    installFixtures(server);
    server.events = eventLists;
    await pairWith(server);
  });
  tearDownAll(() => server.close());
  setUp(() async {
    await resetPrefs();
    installFixtures(server);
  });

  Future<void> pumpShell(WidgetTester tester, Size size) async {
    setScreen(tester, size);
    await tester.pumpWidget(appFrame(const Shell()));
    await pumpIo(tester, done: loaded);
  }

  // the update is checked only when asked (Settings › This phone): not on start, not on resume, no banner
  testWidgets('a newer app on the server: no automatic check, no banner (manual only)', (tester) async {
    AppUpdate.githubApi = server.url;
    server.json('GET /api/meta', {
      ...meta,
      'android': {'version': '0.6.0', 'versionCode': 6000, 'size': 30 * 1024 * 1024, 'sha256': 'x'},
    });
    server.log.clear();
    await pumpShell(tester, const Size(411, 891));
    // (to the background and back: nothing is checked on resume either)
    for (final st in const [AppLifecycleState.inactive, AppLifecycleState.hidden, AppLifecycleState.paused, AppLifecycleState.hidden, AppLifecycleState.inactive, AppLifecycleState.resumed]) {
      tester.binding.handleAppLifecycleStateChanged(st);
    }
    await pumpIo(tester, rounds: 30);
    expect(find.byType(MaterialBanner), findsNothing);
    expect(server.log.where((l) => l.contains('/repos/') || l.contains('download-link')), isEmpty);
    await unmount(tester);
  });

  testWidgets('phone: bottom bar; Menu shows every menu by group, searchable; a tile opens its menu', (tester) async {
    await pumpShell(tester, const Size(411, 891));
    expect(find.byType(NavigationBar), findsOneWidget);
    expect(find.text('Workspace'), findsWidgets);
    await tester.tap(find.text('Menu'));
    await tester.pumpAndSettle();
    expect(find.byType(MenuGrid), findsOneWidget);
    for (final g in groups.take(2)) {
      expect(find.text(g.toUpperCase()), findsOneWidget);
    }
    await tester.enterText(find.widgetWithText(TextField, 'Search menus'), 'redis');
    await tester.pump();
    final grid = find.byType(MenuGrid);
    expect(find.descendant(of: grid, matching: find.text('Redis & MongoDB')), findsOneWidget);
    expect(find.descendant(of: grid, matching: find.text('Docker')), findsNothing);
    await tester.tap(find.text('Redis & MongoDB'));
    await pumpIo(tester, done: loaded);
    expect(find.byType(MenuGrid), findsNothing);
    expect(find.byType(LoadingView), findsNothing);
    await unmount(tester);
  });

  for (final size in const [Size(411, 891), Size(800, 1280), Size(1280, 800)]) {
    testWidgets('${size.width.toInt()}×${size.height.toInt()}: every menu opens through Shell.show, one after another', (tester) async {
      await pumpShell(tester, size);
      if (size.width >= 1024) {
        expect(find.text('NEXIMUS'), findsOneWidget, reason: 'the permanent drawer');
      } else if (size.width >= 600) {
        expect(find.byType(NavigationRail), findsOneWidget);
      }
      for (final m in menus) {
        Shell.show(m.key);
        await tester.pump();
        await pumpIo(tester, done: loaded, rounds: 20);
        expect(find.byType(LoadingView), findsNothing, reason: m.key);
      }
      await unmount(tester);
    });
  }

  testWidgets('tablet: the drawer opens a menu with a tap', (tester) async {
    await pumpShell(tester, const Size(1280, 800));
    await tester.tap(find.widgetWithText(ListTile, 'SSH Keys'));
    await pumpIo(tester, done: loaded);
    final tile = tester.widget<ListTile>(find.widgetWithText(ListTile, 'SSH Keys'));
    expect(tile.selected, isTrue);
    await unmount(tester);
  });

  test('menu targets are taken once', () {
    Shell.setTarget('vault', 'req1');
    expect(Shell.targets.value, containsPair('vault', 'req1'));
    expect(Shell.takeTarget('vault'), 'req1');
    expect(Shell.takeTarget('vault'), isNull);
  });
}
