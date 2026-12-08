// lib/features/services/linux_host.dart: the machine of Services / Cron Jobs / Firewall. Its /api/meta load must
// tell its listeners when it is done (the pages show "Loading…" while `metaLoading`), and the machine list.
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/features/services/linux_host.dart';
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
  });
  tearDownAll(() => server.close());

  test('machines: "This machine" first when the server runs on Linux, then the SSH servers only', () {
    final h = LinuxHosts.instance;
    h.meta = {'linuxLocal': true};
    final list = h.machines([
      {'id': 's1', 'name': 'VPS', 'protocol': 'ssh'},
      {'id': 'r1', 'name': 'PC', 'protocol': 'rdp'},
      {'id': 's2', 'name': 'Old'},
    ]);
    expect(list.map((m) => m['id']), ['local', 's1', 's2']);
    h.meta = {'linuxLocal': false};
    expect(h.machines(null), isEmpty);
    h.meta = null;
  });

  // BUG lib/features/services/linux_host.dart:34-45 (loadMeta): on success it notifies (line 39) while
  // `_metaLoading` is still true (reset in `finally`, line 43), and on failure it never notifies. The pages build
  // "This machine" / the picked host only when `!metaLoading`, so Services, Cron Jobs and Firewall can stay on
  // "Loading…" until some other change (an /ws/events list) rebuilds them; with /api/meta failing, forever.
  test('loadMeta: the listeners hear the end of the load, with metaLoading false', () async {
    final h = LinuxHosts.instance;
    final api = Api(server.url, 't');
    for (final ok in [true, false]) {
      server.routes.clear();
      if (ok) server.json('GET /api/meta', meta);
      h.meta = null;
      final seen = <bool>[];
      void l() => seen.add(h.metaLoading);
      h.addListener(l);
      await h.loadMeta(api);
      h.removeListener(l);
      expect(h.metaLoading, isFalse);
      expect(seen, isNotEmpty, reason: ok ? 'success' : 'failure: nobody is told the load ended');
      expect(seen.last, isFalse, reason: ok ? 'success: notified while metaLoading was still true' : 'failure');
    }
    api.close();
  });

  // (the same bug seen from the page: linux_host.dart:306 shows LoadingView while metaLoading)
  testWidgets('Services: /api/meta failing → not an endless spinner', (tester) async {
    await tester.runAsync(() async {
      server.routes.clear();
      server.events = emptyEventLists;
      await pairWith(server);
    });
    LinuxHosts.instance.meta = null;
    await openMenu(tester, server, menuOf('services'), size: const Size(411, 891), content: false, tabs: false);
  });
}
