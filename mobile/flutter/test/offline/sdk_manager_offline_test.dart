// The Android SDK Manager offline (lib/features/help/sdk_page.dart): its listing is a GET kept on the phone like
// every menu's data, so the page shows it while the server cannot be reached (with a note); Reload asks for the kept
// list (not sdkmanager again); Apply, Update all and Save are POSTs and fail at once with a clear message.
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/features/help/sdk_page.dart';
import 'package:neximus/offline/cache_store.dart';
import 'package:neximus/offline/offline.dart';

import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';
import '../support/sdk_fixtures.dart';
import 'support.dart';

void main() {
  late FakeServer server;

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
  });
  tearDownAll(() => server.close());

  setUp(() async {
    await resetPrefs();
    SdkManagerPage.resetRemembered();
    server.routes.clear();
    server.patterns.clear();
    installFixtures(server);
    server.events = {...eventLists}..remove('notes');
    server.routes['GET /api/deps/android'] = (_, _) => listing();
    await pairOffline(server);
  });
  tearDown(unpairOffline);

  for (final (size, dark) in const [(Size(320, 568), true), (Size(1280, 800), false)]) {
    testWidgets('kept list shown offline, changes refused clearly (${size.width.toInt()} dp ${dark ? 'dark' : 'light'})', (tester) async {
      // online once: the listing is kept
      await tester.runAsync(() async {
        await AppState.instance.api!.get('/api/deps/android');
        await until(() async => await OfflineCache.instance.get('/api/deps/android') != null);
        await server.down();
        await fails(AppState.instance.api!.get('/api/anything'));
        expect(Offline.instance.offline, isTrue);
      });
      setScreen(tester, size);
      await tester.pumpWidget(appFrame(const SdkManagerPage(), brightness: dark ? Brightness.dark : Brightness.light));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('sdk-row-api:36')).evaluate().isNotEmpty);
      expect(find.byKey(const ValueKey('sdk-row-api:36')), findsOneWidget);
      expect(find.textContaining('Offline: the list kept on the phone'), findsOneWidget);

      // Reload while offline: the kept list (sdkmanager is not asked)
      await tester.tap(find.byTooltip('Reload the list (asks sdkmanager)'));
      await pumpIo(tester, rounds: 10);
      expect(find.byType(ErrorWidget), findsNothing);
      expect(find.byKey(const ValueKey('sdk-row-api:36')), findsOneWidget);

      // a tick is fine; Apply says why it cannot
      final r35 = find.byKey(const ValueKey('sdk-row-api:35'));
      await tester.scrollUntilVisible(r35, 150, scrollable: find.descendant(of: find.byKey(const PageStorageKey('sdk-list-true')), matching: find.byType(Scrollable)).first);
      await tester.tap(find.descendant(of: r35, matching: find.byType(Checkbox)));
      await tester.pump();
      await tester.tap(find.widgetWithText(FilledButton, 'Apply'));
      await pumpIo(tester, rounds: 10);
      expect(find.textContaining('Offline: the SDK Manager changes the server\'s SDK'), findsOneWidget);
      expect(find.byKey(const ValueKey('sdk-accept')), findsNothing, reason: 'no plan sheet');

      // Settings: Save refused the same way
      await tester.tap(find.text('Settings'));
      await tester.pumpAndSettle();
      expect(find.textContaining('Offline: the settings are saved on the server'), findsOneWidget);
      await tester.ensureVisible(find.byKey(const ValueKey('sdk-save')));
      await tester.tap(find.byKey(const ValueKey('sdk-save')));
      await pumpIo(tester, rounds: 10);
      expect(find.textContaining('Offline: the SDK Manager changes the server\'s SDK'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await unmount(tester);
      await tester.runAsync(server.up);
    });
  }
}
