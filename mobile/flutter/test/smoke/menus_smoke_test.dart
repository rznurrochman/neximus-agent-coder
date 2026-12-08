// Opens every menu of lib/shell/menus.dart against the fake server (test/support/fixtures.dart: the Rust handlers'
// shapes, a few items in the main lists), on a phone (411×891) and a tablet (1280×800), dark and light: the loading
// view must give way to the content (no error view), with no exception and no overflow; then every tab of the menu
// is opened too (a tab may show an error view for an endpoint without a canned answer, but must not throw).
// Then the edge sizes of CONVENTIONS.md (a 320 dp phone, a phone in landscape), where the known bugs are skipped.
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/shell/menus.dart';

import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';
import '../support/smoke.dart';

const sizes = {'phone': Size(411, 891), 'tablet': Size(1280, 800)};
const edgeSizes = {'small phone': Size(320, 568), 'landscape phone': Size(891, 411)};

/// Bugs these tests found (lib/ is not changed here): menu key + size name → why it is skipped.
const knownBugs = <String, String>{
  // (0.5.3: the quick actions scroll at 320 dp; EmptyState scrolls in a short box)
};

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
  setUp(resetPrefs);

  for (final size in sizes.entries) {
    for (final brightness in Brightness.values) {
      group('${size.key} ${brightness.name}', () {
        for (final m in menus) {
          testWidgets('${m.key} (${m.title})', (tester) => openMenu(tester, server, m, size: size.value, brightness: brightness));
        }
      });
    }
  }

  for (final size in edgeSizes.entries) {
    group(size.key, () {
      for (final m in menus) {
        final bug = knownBugs['${m.key}|${size.key}'];
        // (testWidgets' skip is a bool: the reason goes in the name)
        testWidgets('${m.key} (${m.title})${bug == null ? '' : ' [skipped, $bug]'}', (tester) => openMenu(tester, server, m, size: size.value), skip: bug != null);
      }
    });
  }
}
