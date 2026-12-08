// Help › Dependencies › Android SDK Manager (lib/features/help/sdk_manager.dart, sdk_page.dart) against the shapes of
// src/server/pages_infra/sdk.rs / src/vms/avd/pkgs.rs: the rows of the SDK Platforms and SDK Tools tabs (summary and
// package details, obsolete hidden, search), the checkbox cycles (install, remove, update, a group's newest), the
// bottom bar, Apply → plan → the confirm sheet (licence text, "I accept" required) → apply with acceptLicences, a
// running sdk-* job with Cancel and the reload when it ends, canManage false (the note, no ticks), Settings saved,
// the button of the Dependencies tab, at 320 / 411 / 1280 dp in dark and light.
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/features/help/deps_tab.dart';
import 'package:neximus/features/help/sdk_manager.dart';
import 'package:neximus/features/help/sdk_page.dart';

import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';
import '../support/sdk_fixtures.dart';

SdkManager manager([Map<String, dynamic>? l]) => SdkManager(Api('http://127.0.0.1:9', 't'))..take(l ?? listing());

SdkRow rowOf(List<SdkSection> s, String key) => s.expand((x) => x.rows).firstWhere((r) => r.key == key);

void main() {
  group('rows', () {
    test('SDK Platforms: one row per Android version; obsolete hidden; details list every package by version', () {
      final c = manager();
      final s = c.platformSections();
      expect(s.single.rows.map((r) => r.key), ['api:36', 'api:35']);
      final r36 = rowOf(s, 'api:36');
      expect(r36.title, 'Android 16 (API 36)');
      expect(r36.members.map((p) => p.path), ['platforms;android-36'], reason: 'the box is the SDK Platform');
      expect(r36.related.length, 3, reason: 'the status counts every package of the version');
      // a version whose platform is not installed but an image is: the box is off (natural false)
      expect(c.value(rowOf(s, 'api:35')), isFalse);
      expect(c.value(r36), isTrue);

      final all = c.platformSections(hideObsolete: false);
      expect(all.single.rows.map((r) => r.key), contains('api:9'));

      final d = c.platformSections(details: true);
      expect(d.map((x) => x.title), ['Android 16 (API 36)', 'Android 15 (API 35)']);
      expect(d.first.rows.map((r) => r.key), ['platforms;android-36', 'sources;android-36', 'system-images;android-36;google_apis;x86_64']);
    });

    test('SDK Tools: build-tools, NDK, CMake, command-line tools one row each; details every version', () {
      final c = manager();
      final s = c.toolSections();
      expect(s.single.rows.map((r) => r.key), ['kind:build-tools', 'kind:ndk', 'kind:cmdline-tools', 'emulator', 'platform-tools', 'extras;google;usb_driver']);
      final bt = rowOf(s, 'kind:build-tools');
      expect(bt.target.path, 'build-tools;36.0.0', reason: 'the newest');
      expect(bt.group, isTrue);
      expect(c.value(bt), isNull, reason: 'an older version installed: partly (an update)');
      expect(rowOf(s, 'kind:cmdline-tools').target.path, 'cmdline-tools;latest');
      final d = c.toolSections(details: true);
      expect(d.map((x) => x.title), ['Android SDK Build-Tools', 'NDK (Side by side)', 'Android SDK Command-line Tools', 'Android Emulator', 'Android SDK Platform-Tools', 'Extras']);
      expect(d.first.rows.length, 2);
    });

    test('search', () {
      final c = manager();
      expect(c.toolSections(query: 'usb').single.rows.map((r) => r.key), ['extras;google;usb_driver']);
      expect(c.platformSections(query: 'android 15').single.rows.map((r) => r.key), ['api:35']);
      expect(c.platformSections(details: true, query: 'x86_64').expand((s) => s.rows).length, 2);
      expect(c.toolSections(query: 'nothing like it').single.rows, isEmpty);
    });
  });

  group('checkboxes', () {
    test('not installed: tick installs, untick forgets', () {
      final c = manager();
      final r = rowOf(c.platformSections(), 'api:35');
      c.tap(r);
      expect(c.value(r), isTrue);
      expect(c.installList, ['platforms;android-35']);
      expect(c.downloadSize.bytes, 60 * mb);
      c.tap(r);
      expect(c.value(r), isFalse);
      expect(c.hasChanges, isFalse);
    });

    test('installed: untick removes, tick keeps', () {
      final c = manager();
      final r = rowOf(c.platformSections(), 'api:36');
      c.tap(r);
      expect(c.value(r), isFalse);
      expect(c.removeList, ['platforms;android-36']);
      c.tap(r);
      expect(c.value(r), isTrue);
      expect(c.hasChanges, isFalse);
    });

    test('an update: update → remove → as it was', () {
      final c = manager();
      final r = rowOf(c.toolSections(), 'platform-tools');
      expect(c.value(r), isNull);
      c.tap(r);
      expect(c.value(r), isTrue);
      expect(c.installList, ['platform-tools']);
      expect(c.change(r.target), 'update');
      c.tap(r);
      expect(c.value(r), isFalse);
      expect(c.removeList, ['platform-tools']);
      expect(c.installList, isEmpty);
      c.tap(r);
      expect(c.value(r), isNull);
      expect(c.hasChanges, isFalse);
    });

    test('a group: install the newest (keeping the old), remove every installed version, back', () {
      final c = manager();
      final r = rowOf(c.toolSections(), 'kind:build-tools');
      c.tap(r);
      expect(c.installList, ['build-tools;36.0.0']);
      expect(c.removeList, isEmpty);
      expect(c.value(r), isTrue);
      c.tap(r);
      expect(c.installList, isEmpty);
      expect(c.removeList, ['build-tools;35.0.0']);
      expect(c.value(r), isFalse);
      c.tap(r);
      expect(c.hasChanges, isFalse);
      expect(c.value(r), isNull);
      // details and summary share the ticks
      final one = rowOf(c.toolSections(details: true), 'build-tools;35.0.0');
      c.tap(one);
      expect(c.removeList, ['build-tools;35.0.0']);
      expect(c.value(r), isFalse);
    });

    test('download size: known and unknown; Reset; a new listing forgets what is done', () {
      final c = manager();
      c.tap(rowOf(c.toolSections(), 'kind:ndk'));
      c.tap(rowOf(c.toolSections(), 'extras;google;usb_driver'));
      expect(c.downloadSize, (bytes: 8 * mb, unknown: 1));
      c.reset();
      expect(c.hasChanges, isFalse);
      c.tap(rowOf(c.toolSections(), 'extras;google;usb_driver'));
      final l = listing();
      (l['packages'] as List).last['installed'] = '13';
      c.take(l);
      expect(c.hasChanges, isFalse, reason: 'installed meanwhile');
    });

    test('a job that ends is told once, and only after the first listing', () {
      final c = manager(listing(jobs: [
        {'id': 'old', 'kind': 'sdk-apply', 'title': 'Old', 'done': true, 'ok': true, 'text': 'Done'},
      ]));
      final said = <String>[];
      c.onMessage = (t, _) => said.add(t);
      c.take(listing(jobs: [
        {'id': 'old', 'kind': 'sdk-apply', 'title': 'Old', 'done': true, 'ok': true, 'text': 'Done'},
        {'id': 'j1', 'kind': 'sdk-apply', 'title': 'Installing 1 SDK package(s)', 'done': false, 'percent': 10, 'text': 'Downloading'},
        {'id': 'img', 'kind': 'image-install', 'title': 'Image', 'done': false},
      ]));
      expect(c.jobs.map((j) => j['id']), ['old', 'j1'], reason: 'only sdk-* jobs');
      expect(c.jobRunning, isTrue);
      expect(said, isEmpty);
    });
  });

  group('page', () {
    late FakeServer server;
    late Map<String, dynamic> current;
    List<Map<String, dynamic>> jobs = [];

    setUpAll(() async {
      await mockPlatform();
      server = await FakeServer.start();
      installFixtures(server);
      server.events = emptyEventLists;
      await pairWith(server);
    });
    tearDownAll(() => server.close());

    setUp(() {
      SdkManagerPage.resetRemembered();
      current = listing();
      jobs = [];
      server.routes.remove('GET /api/deps/android');
      server.routes['GET /api/deps/android'] = (_, _) => {...current, 'jobs': jobs};
      server.routes['GET /api/avd/jobs'] = (_, _) => {'jobs': jobs};
      server.routes['POST /api/deps/android/plan'] = (_, body) {
        final b = jsonDecode(body) as Map;
        final install = [for (final x in b['install'] as List) '$x'];
        return {
          'install': install,
          'remove': b['remove'],
          'also': install.any((p) => p.startsWith('system-images')) ? ['emulator'] : [],
          'download': install.length * 60 * mb,
          'unknownSizes': 0,
          'frees': 0,
          'licences': install.any((p) => p.startsWith('system-images'))
              ? [
                  {'id': 'android-sdk-preview-license', 'text': 'Android SDK Preview License Agreement\n1. Introduction', 'accepted': false},
                ]
              : [],
          'warnings': (b['remove'] as List).isEmpty ? [] : ['adb goes with platform-tools: the AVD Manager cannot reach devices without it.'],
        };
      };
      server.routes['POST /api/deps/android/apply'] = (_, _) {
        jobs = [
          {'id': 'j1', 'kind': 'sdk-apply', 'title': 'Installing 1 SDK package(s)', 'target': 'x', 'percent': 40, 'text': 'Downloading', 'done': false, 'ok': false, 'error': null, 'cancelled': false, 'started': 1, 'finished': null},
        ];
        return {'ok': true, 'id': 'j1'};
      };
      server.routes['POST /api/deps/android/settings'] = (_, _) => {'ok': true};
      server.seen.clear();
      server.log.clear();
    });

    Future<void> open(WidgetTester tester, Size size, Brightness b) async {
      setScreen(tester, size);
      await tester.pumpWidget(appFrame(const SdkManagerPage(), brightness: b));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('sdk-row-api:36')).evaluate().isNotEmpty);
      expect(find.byKey(const ValueKey('sdk-row-api:36')), findsOneWidget);
    }

    Seen? lastPost(String path) => server.seen.where((s) => s.method == 'POST' && s.uri.path == path).lastOrNull;

    for (final (size, dark) in const [(Size(320, 568), true), (Size(411, 891), false), (Size(1280, 800), true), (Size(1280, 800), false)]) {
      testWidgets('tick, Apply, the plan, the licence, the job, at ${size.width.toInt()} dp ${dark ? 'dark' : 'light'}', (tester) async {
        await open(tester, size, dark ? Brightness.dark : Brightness.light);
        expect(find.text('Android 16 (API 36)'), findsOneWidget);
        expect(find.text('Android 2.3 (API 9)'), findsNothing, reason: 'obsolete hidden');
        expect(find.textContaining('1 update'), findsOneWidget);
        // details: every package of the versions
        await tester.tap(find.byKey(const ValueKey('sdk-details-p')));
        await tester.pump();
        final img = find.byKey(const ValueKey('sdk-row-system-images;android-36;google_apis;x86_64'));
        await tester.scrollUntilVisible(img, 150, scrollable: find.descendant(of: find.byKey(const PageStorageKey('sdk-list-true')), matching: find.byType(Scrollable)).first);
        await tester.ensureVisible(img);
        await tester.pumpAndSettle();
        await tester.tap(find.descendant(of: img, matching: find.byType(Checkbox)));
        await tester.pump();
        expect(find.byKey(const ValueKey('sdk-summary')), findsOneWidget);
        expect((tester.widget<Text>(find.byKey(const ValueKey('sdk-summary')))).data, startsWith('1 to install (~'));
        await tester.drag(find.byKey(const PageStorageKey('sdk-list-true')), const Offset(0, 2000));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const ValueKey('sdk-details-p')));
        await tester.pump();

        // Apply → the plan
        await tester.tap(find.widgetWithText(FilledButton, 'Apply'));
        await pumpIo(tester, done: () => find.byKey(const ValueKey('sdk-accept')).evaluate().isNotEmpty);
        await tester.pumpAndSettle();
        expect(jsonDecode(lastPost('/api/deps/android/plan')!.body), {'install': ['system-images;android-36;google_apis;x86_64'], 'remove': []});
        expect(find.text('Licences to accept'), findsOneWidget);
        expect(find.text('emulator'), findsOneWidget, reason: 'the dependency added');
        // the full text, opened
        await tester.tap(find.text('android-sdk-preview-license'));
        await tester.pumpAndSettle();
        expect(find.textContaining('1. Introduction'), findsOneWidget);
        // OK needs "I accept"
        final ok = find.byKey(const ValueKey('sdk-plan-ok'));
        await tester.ensureVisible(ok);
        expect(tester.widget<FilledButton>(ok).onPressed, isNull);
        await tester.ensureVisible(find.byKey(const ValueKey('sdk-accept')));
        await tester.tap(find.byKey(const ValueKey('sdk-accept')));
        await tester.pump();
        expect(tester.widget<FilledButton>(ok).onPressed, isNotNull);
        await tester.tap(ok);
        await pumpIo(tester, done: () => find.byKey(const ValueKey('sdk-job-j1')).evaluate().isNotEmpty);
        expect(jsonDecode(lastPost('/api/deps/android/apply')!.body),
            {'install': ['system-images;android-36;google_apis;x86_64'], 'remove': [], 'acceptLicences': true});
        // the running job, with Cancel; Apply is off while it runs
        expect(find.text('Installing 1 SDK package(s)'), findsOneWidget);
        expect(find.textContaining('40%'), findsOneWidget);
        expect(find.widgetWithText(TextButton, 'Cancel'), findsOneWidget);
        expect(find.textContaining('Tick packages'), findsOneWidget, reason: 'the ticks went with the Apply');

        // the job ends → told, the list asked again
        final before = server.log.where((l) => l.startsWith('GET /api/deps/android')).length;
        jobs = [
          {...jobs.first, 'done': true, 'ok': true, 'percent': 100, 'text': 'Done: 1 package(s)', 'finished': 2},
        ];
        current = listing();
        (current['packages'] as List)[2]['installed'] = '7';
        await pumpIo(tester, rounds: 60, done: () => server.log.where((l) => l.startsWith('GET /api/deps/android')).length > before);
        expect(server.log.where((l) => l.startsWith('GET /api/deps/android')).length, greaterThan(before));
        await tester.pump();
        expect(find.widgetWithText(TextButton, 'Close'), findsOneWidget);

        // the other tabs open without trouble
        await tester.tap(find.text('SDK Tools'));
        await tester.pumpAndSettle();
        expect(find.byKey(const ValueKey('sdk-row-kind:build-tools')), findsOneWidget);
        await tester.tap(find.text('Settings'));
        await tester.pumpAndSettle();
        expect(find.byKey(const ValueKey('sdk-path')), findsOneWidget);
        expect(tester.takeException(), isNull);
        await unmount(tester);
      });
    }

    testWidgets('a removal: its warning in the plan, no licence asked', (tester) async {
      await open(tester, const Size(411, 891), Brightness.dark);
      await tester.tap(find.text('SDK Tools'));
      await tester.pumpAndSettle();
      // platform-tools: update → remove
      await tester.tap(find.byKey(const ValueKey('sdk-row-platform-tools')));
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('sdk-row-platform-tools')));
      await tester.pump();
      expect((tester.widget<Text>(find.byKey(const ValueKey('sdk-summary')))).data, '1 to remove');
      await tester.tap(find.widgetWithText(FilledButton, 'Apply'));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('sdk-plan-ok')).evaluate().isNotEmpty);
      await tester.pumpAndSettle();
      expect(find.textContaining('adb goes with platform-tools'), findsOneWidget);
      expect(find.byKey(const ValueKey('sdk-accept')), findsNothing);
      await tester.tap(find.byKey(const ValueKey('sdk-plan-ok')));
      await pumpIo(tester, done: () => lastPost('/api/deps/android/apply') != null);
      expect(jsonDecode(lastPost('/api/deps/android/apply')!.body), {'install': [], 'remove': ['platform-tools'], 'acceptLicences': false});
      await unmount(tester);
    });

    testWidgets('Reset clears the ticks', (tester) async {
      await open(tester, const Size(320, 568), Brightness.light);
      await tester.tap(find.byKey(const ValueKey('sdk-row-api:35')));
      await tester.pump();
      expect((tester.widget<Text>(find.byKey(const ValueKey('sdk-summary')))).data, startsWith('1 to install'));
      await tester.tap(find.widgetWithText(TextButton, 'Reset'));
      await tester.pump();
      expect(find.textContaining('Tick packages'), findsOneWidget);
      await unmount(tester);
    });

    testWidgets('canManage false: the note, no checkbox, no Apply', (tester) async {
      current = listing(canManage: false, note: 'sdkmanager (Android command-line tools) is missing: only the installed packages are shown.');
      await open(tester, const Size(320, 568), Brightness.dark);
      expect(find.textContaining('sdkmanager (Android command-line tools) is missing'), findsOneWidget);
      final box = tester.widget<Checkbox>(find.descendant(of: find.byKey(const ValueKey('sdk-row-api:36')), matching: find.byType(Checkbox)));
      expect(box.onChanged, isNull);
      // a tap shows the details instead
      final r35 = find.byKey(const ValueKey('sdk-row-api:35'));
      await tester.scrollUntilVisible(r35, 150, scrollable: find.descendant(of: find.byKey(const PageStorageKey('sdk-list-true')), matching: find.byType(Scrollable)).first);
      await tester.tap(r35);
      await tester.pumpAndSettle();
      expect(find.textContaining('platforms;android-35'), findsOneWidget, reason: 'the packages of the version');
      expect(tester.takeException(), isNull);
      await unmount(tester);
    });

    testWidgets('Settings: validated, then saved', (tester) async {
      await open(tester, const Size(411, 891), Brightness.light);
      await tester.tap(find.text('Settings'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byKey(const ValueKey('sdk-path')), 'relative/sdk');
      await tester.tap(find.text('HTTP'));
      await tester.pump();
      await tester.ensureVisible(find.byKey(const ValueKey('sdk-save')));
      await tester.tap(find.byKey(const ValueKey('sdk-save')));
      await tester.pumpAndSettle();
      expect(find.text('A full path, starting with /'), findsOneWidget);
      expect(find.text('Give the proxy host'), findsOneWidget);
      expect(lastPost('/api/deps/android/settings'), isNull);
      await tester.enterText(find.byKey(const ValueKey('sdk-path')), '/opt/android-sdk');
      await tester.enterText(find.byKey(const ValueKey('sdk-proxy-host')), 'proxy.lan');
      await tester.enterText(find.byKey(const ValueKey('sdk-proxy-port')), '3128');
      await tester.ensureVisible(find.byKey(const ValueKey('sdk-save')));
      await tester.tap(find.byKey(const ValueKey('sdk-save')));
      await pumpIo(tester, done: () => lastPost('/api/deps/android/settings') != null);
      expect(jsonDecode(lastPost('/api/deps/android/settings')!.body),
          {'sdkPath': '/opt/android-sdk', 'channel': 0, 'proxy': 'http', 'proxyHost': 'proxy.lan', 'proxyPort': 3128, 'noHttps': false});
      await unmount(tester);
    });

    testWidgets('Dependencies: the button opens the SDK Manager', (tester) async {
      setScreen(tester, const Size(320, 640));
      await tester.pumpWidget(appFrame(const Scaffold(body: DepsTab())));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('open-sdk-manager')).evaluate().isNotEmpty);
      await tester.ensureVisible(find.byKey(const ValueKey('open-sdk-manager')));
      await tester.tap(find.byKey(const ValueKey('open-sdk-manager')));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('sdk-row-api:36')).evaluate().isNotEmpty);
      expect(find.text('Android SDK Manager'), findsWidgets);
      expect(find.byKey(const ValueKey('sdk-row-api:36')), findsOneWidget);
      expect(tester.takeException(), isNull);
      await unmount(tester);
    });
  });
}
