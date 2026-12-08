// Every menu against a server that answers 404 {"error": "Not found"} to every call (an older server, a path that
// moved): the menu must show an error view or its empty content, never throw, overflow or stay loading.
// The live lists of /ws/events are sent, empty (test/smoke/no_live_lists_test.dart: when they never come).
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/widgets.dart';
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
    server.events = emptyEventLists;
    await pairWith(server);
  });
  tearDownAll(() => server.close());
  setUp(resetPrefs);

  // (see test/features/linux_hosts_test.dart: LinuxHosts.loadMeta never notifies when /api/meta fails)
  for (final m in menus) {
    // (0.5.3: loadMeta notifies on failure too: Services, Cron and Firewall no longer wait forever)
    const String? bug = null;
    testWidgets('${m.key} (${m.title})${bug == null ? '' : ' [skipped, $bug]'}',
        (tester) => openMenu(tester, server, m, size: const Size(411, 891), content: false, tabs: false),
        skip: bug != null);
  }

  testWidgets('an error view offers Retry, which asks the server again', (tester) async {
    setScreen(tester, const Size(411, 891));
    final vault = menuOf('vault');
    await tester.pumpWidget(appFrame(Builder(builder: vault.builder), menuName: vault.title));
    await pumpIo(tester, done: loaded);
    expect(find.byType(ErrorView), findsOneWidget);
    expect(find.text('Not found'), findsOneWidget);
    final before = server.log.where((l) => l == 'GET /api/vault').length;
    server.json('GET /api/vault', <String, Object>{});
    await tester.tap(find.text('Retry'));
    await pumpIo(tester, done: () => find.byType(ErrorView).evaluate().isEmpty);
    expect(server.log.where((l) => l == 'GET /api/vault').length, before + 1);
    expect(find.byType(ErrorView), findsNothing);
    server.routes.clear();
    await unmount(tester);
  });
}
