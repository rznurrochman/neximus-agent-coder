// The menus when /ws/events connects but never brings its lists (WebSockets cut by a proxy, an older server): the
// HTTP answers are there (fixtures), the live lists are not. A menu must end in content or an error, never spin
// forever. (Its own isolate: no list of an earlier connection is remembered.)
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/shell/menus.dart';

import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';
import '../support/smoke.dart';

/// Menus that wait for a list of /ws/events with no fallback.
const knownBugs = <String, String>{
  // (0.5.3: Monitor reads GET /api/monitor when the live list does not come)
};

void main() {
  late FakeServer server;

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
    installFixtures(server);
    server.events = {};
    await pairWith(server);
  });
  tearDownAll(() => server.close());
  setUp(resetPrefs);

  for (final m in menus) {
    final bug = knownBugs[m.key];
    testWidgets('${m.key} (${m.title})${bug == null ? '' : ' [skipped, $bug]'}',
        (tester) => openMenu(tester, server, m, size: const Size(411, 891), content: false, tabs: false),
        skip: bug != null);
  }
}
