// lib/core/update.dart (the app's update, checked only when asked) and lib/features/settings/server_update.dart,
// against a fake GitHub (the fake server answering /repos/<repo>/releases/latest and the assets) and the fake Neximus
// server: versions compared (a "-beta" older than the plain one), SHA256SUMS read, a newer release with its notes,
// size and APK, the same version, 404 (no release), 403 / 429 (rate limit), GitHub unreachable → the paired server's
// offer (/api/meta android), the download into <cache>/updates checked against SHA256SUMS (match, mismatch, no
// SHA256SUMS, not listed, cancelled), the installer handed the file; the panel of Settings at 320 dp; "Check server
// update" (server: the command; desktop: its own Settings; 404).
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/core/update.dart';
import 'package:neximus/features/settings/server_update.dart';

import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';

const repoPath = '/repos/rznurrochman/neximus-agent-coder/releases/latest';

void main() {
  late FakeServer server;
  final apk = Uint8List.fromList(List.generate(300 * 1024, (i) => (i * 7) % 251));
  final apkSha = sha256.convert(apk).toString();

  Map<String, Object?> release({String tag = 'v0.6.0', bool withApk = true, bool withSums = true}) => {
        'tag_name': tag,
        'name': 'Neximus ${tag.substring(1)}',
        'body': '## What is new\n\n- **SDK Manager** in Help\n- Faster sync',
        'html_url': 'https://github.com/rznurrochman/neximus-agent-coder/releases/tag/$tag',
        'published_at': '2026-12-09T10:00:00Z',
        'assets': [
          if (withApk) {'name': 'neximus-android-${tag.substring(1)}.apk', 'size': apk.length, 'browser_download_url': '${server.url}/dl/app.apk'},
          if (withSums) {'name': 'SHA256SUMS', 'size': 200, 'browser_download_url': '${server.url}/dl/SHA256SUMS'},
          {'name': 'Neximus-${tag.substring(1)}-x86_64.AppImage', 'size': 1, 'browser_download_url': '${server.url}/dl/x.AppImage'},
          {'name': 'neximus-server-${tag.substring(1)}-linux-x86_64.tar.gz', 'size': 1, 'browser_download_url': '${server.url}/dl/s.tar.gz'},
        ],
      };

  void sums(String text) => server.routes['GET /dl/SHA256SUMS'] = (_, _) => Reply(200, text, contentType: 'text/plain');

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
    await pairWith(server);
  });
  tearDownAll(() => server.close());

  setUp(() {
    resetNative();
    server.routes.clear();
    server.patterns.clear();
    installFixtures(server);
    server.log.clear();
    AppUpdate.githubApi = server.url;
    server.json('GET $repoPath', release());
    server.routes['GET /dl/app.apk'] = (_, _) => Reply(200, apk, contentType: 'application/octet-stream');
    sums('$apkSha  neximus-android-0.6.0.apk\n0000000000000000000000000000000000000000000000000000000000000000  other.tar.gz\n');
  });

  Api api() => Api(server.url, 'nxd_test');

  group('versions and sums', () {
    test('compareVersions', () {
      expect(AppUpdate.compareVersions('0.6.0', '0.5.2'), 1);
      expect(AppUpdate.compareVersions('v0.5.10', '0.5.9'), 1);
      expect(AppUpdate.compareVersions('0.5.2', '0.5.2'), 0);
      expect(AppUpdate.compareVersions('0.5.2+5002', '0.5.2'), 0);
      expect(AppUpdate.compareVersions('0.6.0-beta', '0.6.0'), -1);
      expect(AppUpdate.compareVersions('0.6.0-beta', '0.5.9'), 1);
      expect(AppUpdate.compareVersions('1.0', '1.0.0'), 0);
    });

    test('parseSums', () {
      final s = AppUpdate.parseSums('${'A' * 64}  neximus-android-0.6.0.apk\n${'b' * 64} *dist/SHA-x.tar.gz\nnot a line\n');
      expect(s, {'neximus-android-0.6.0.apk': 'a' * 64, 'SHA-x.tar.gz': 'b' * 64});
    });
  });

  group('check', () {
    test('a newer release on GitHub, with the headers GitHub asks for', () async {
      final r = await AppUpdate.check(api: api());
      expect(r.state, 'newer');
      expect(r.source, 'github');
      expect(r.version, '0.6.0');
      expect(r.current, '0.5.2');
      expect(r.apkName, 'neximus-android-0.6.0.apk');
      expect(r.size, apk.length);
      expect(r.sumsUrl, endsWith('/dl/SHA256SUMS'));
      expect(r.notes, contains('SDK Manager'));
      final seen = server.seen.firstWhere((s) => s.uri.path == repoPath);
      expect(seen.headers.value('accept'), 'application/vnd.github+json');
      expect(seen.headers.value('user-agent'), 'Neximus-Agent-Coder');
    });

    test('the same version, and a beta of it: up to date', () async {
      server.json('GET $repoPath', release(tag: 'v0.5.2'));
      expect((await AppUpdate.check(api: api())).state, 'current');
      server.json('GET $repoPath', release(tag: 'v0.5.2-beta'));
      expect((await AppUpdate.check(api: api())).state, 'current');
    });

    test('404: no release yet (the server is not asked)', () async {
      server.routes.remove('GET $repoPath');
      final r = await AppUpdate.check(api: api());
      expect(r.state, 'none');
      expect(server.log.where((l) => l.startsWith('GET /api/meta')), isEmpty);
    });

    test('403 and 429: the rate limit is said', () async {
      for (final code in [403, 429]) {
        server.routes['GET $repoPath'] = (_, _) => Reply(code, {'message': 'API rate limit exceeded'});
        final r = await AppUpdate.check(api: api());
        expect(r.state, 'error');
        expect(r.error, contains('rate limit'));
      }
    });

    test('GitHub unreachable: the paired server\'s offer (by versionCode), as before', () async {
      AppUpdate.githubApi = 'http://127.0.0.1:1';
      server.json('GET /api/meta', {
        ...meta,
        'android': {'version': '0.6.0', 'versionCode': 6000, 'size': 30 * 1024 * 1024, 'sha256': 'x'},
      });
      var r = await AppUpdate.check(api: api());
      expect((r.state, r.source, r.version, r.size), ('newer', 'server', '0.6.0', 30 * 1024 * 1024));
      server.json('GET /api/meta', {...meta, 'android': {'version': '0.5.2', 'versionCode': 5002}});
      r = await AppUpdate.check(api: api());
      expect((r.state, r.source), ('current', 'server'));
      // a 5xx of GitHub counts as unreachable too
      AppUpdate.githubApi = server.url;
      server.routes['GET $repoPath'] = (_, _) => const Reply(502, 'bad gateway', contentType: 'text/html');
      r = await AppUpdate.check(api: api());
      expect(r.source, 'server');
      // neither: an error
      AppUpdate.githubApi = 'http://127.0.0.1:1';
      r = await AppUpdate.check(api: Api('http://127.0.0.1:1', 't'));
      expect(r.state, 'error');
      expect(r.error, contains('GitHub cannot be reached'));
    });
  });

  group('download', () {
    Future<List<String>> updatesDir() async {
      final d = Directory('${tempDir.path}/updates');
      return d.existsSync() ? d.listSync().map((f) => f.path.split('/').last).toList() : <String>[];
    }

    test('downloaded into <cache>/updates, checked, handed to the installer', () async {
      final r = await AppUpdate.check(api: api());
      final progress = <int>[];
      final f = await AppUpdate.downloadApk(r, onProgress: (got, total) {
        progress.add(got);
        expect(total, apk.length);
      });
      expect(f.path, '${tempDir.path}/updates/neximus-android-0.6.0.apk');
      expect(f.readAsBytesSync(), apk);
      expect(progress.last, apk.length);
      nativeAnswers['installApk'] = (_) => 'started';
      expect(await AppUpdate.install(f), 'started');
      expect(nativeCalls.last.method, 'installApk');
      expect((nativeCalls.last.arguments as Map)['path'], f.path);
    });

    test('a SHA-256 mismatch: refused, the file deleted', () async {
      sums('${'0' * 64}  neximus-android-0.6.0.apk\n');
      final r = await AppUpdate.check(api: api());
      await expectLater(AppUpdate.downloadApk(r), throwsA(predicate((e) => '$e'.contains('does not match SHA256SUMS'))));
      expect(await updatesDir(), isEmpty);
    });

    test('no SHA256SUMS in the release, or the APK not listed: refused before downloading', () async {
      server.json('GET $repoPath', release(withSums: false));
      var r = await AppUpdate.check(api: api());
      await expectLater(AppUpdate.downloadApk(r), throwsA(predicate((e) => '$e'.contains('no SHA256SUMS'))));
      server.json('GET $repoPath', release());
      sums('${'0' * 64}  something-else.apk\n');
      r = await AppUpdate.check(api: api());
      await expectLater(AppUpdate.downloadApk(r), throwsA(predicate((e) => '$e'.contains('does not list'))));
      expect(server.log.where((l) => l.contains('/dl/app.apk')), isEmpty);
    });

    test('Cancel: stops, nothing kept', () async {
      final r = await AppUpdate.check(api: api());
      final c = UpdateCancel();
      await expectLater(AppUpdate.downloadApk(r, cancel: c, onProgress: (_, _) => c.cancel()), throwsA(isA<UpdateCancelled>()));
      expect(await updatesDir(), isEmpty);
    });
  });

  group('panels', () {
    Future<void> pumpPanel(WidgetTester tester, Widget panel, {Brightness b = Brightness.dark}) async {
      setScreen(tester, const Size(320, 640));
      await tester.pumpWidget(appFrame(Scaffold(body: ListView(padding: const EdgeInsets.all(12), children: [panel])), brightness: b));
    }

    testWidgets('Check for updates → the new version, its notes, Update → downloaded, checked, the installer', (tester) async {
      nativeAnswers['installApk'] = (_) => 'permission';
      await pumpPanel(tester, const AppUpdatePanel());
      expect(find.text('Check for updates'), findsOneWidget);
      expect(server.log.where((l) => l.contains('/repos/')), isEmpty, reason: 'nothing before the tap');
      await tester.tap(find.byKey(const ValueKey('update-check')));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('update-go')).evaluate().isNotEmpty);
      expect(find.textContaining('Neximus 0.6.0 is available (300 KB)'), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('update-notes')));
      await tester.pumpAndSettle();
      expect(find.textContaining('Faster sync'), findsOneWidget);
      await tester.ensureVisible(find.byKey(const ValueKey('update-go')));
      await tester.tap(find.byKey(const ValueKey('update-go')));
      await pumpIo(tester, rounds: 80, done: () => find.byKey(const ValueKey('update-install')).evaluate().isNotEmpty);
      expect(find.textContaining('Allow Neximus to install apps'), findsOneWidget);
      expect(nativeCalls.where((c) => c.method == 'installApk'), hasLength(1));
      expect(tester.takeException(), isNull);
      await unmount(tester);
    });

    testWidgets('a mismatch: the error, no installer', (tester) async {
      sums('${'0' * 64}  neximus-android-0.6.0.apk\n');
      await pumpPanel(tester, const AppUpdatePanel(), b: Brightness.light);
      await tester.tap(find.byKey(const ValueKey('update-check')));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('update-go')).evaluate().isNotEmpty);
      await tester.tap(find.byKey(const ValueKey('update-go')));
      await pumpIo(tester, rounds: 80, done: () => find.textContaining('does not match SHA256SUMS').evaluate().isNotEmpty);
      expect(find.textContaining('does not match SHA256SUMS'), findsOneWidget);
      expect(nativeCalls.where((c) => c.method == 'installApk'), isEmpty);
      await unmount(tester);
    });

    testWidgets('404 and up to date', (tester) async {
      server.routes.remove('GET $repoPath');
      await pumpPanel(tester, const AppUpdatePanel());
      await tester.tap(find.byKey(const ValueKey('update-check')));
      await pumpIo(tester, done: () => find.textContaining('No release').evaluate().isNotEmpty);
      expect(find.text('No release has been published on GitHub yet.'), findsOneWidget);
      server.json('GET $repoPath', release(tag: 'v0.5.2'));
      await tester.tap(find.byKey(const ValueKey('update-check')));
      await pumpIo(tester, done: () => find.textContaining('Up to date').evaluate().isNotEmpty);
      expect(find.textContaining('Up to date: 0.5.2 is the newest release'), findsOneWidget);
      await unmount(tester);
    });

    testWidgets('Check server update: a server package → the command; the desktop → its own Settings; 404', (tester) async {
      server.json('GET /api/update', {
        'current': '0.5.4',
        'newer': true,
        'error': null,
        'kind': 'server',
        'latest': {'version': '0.5.5', 'name': 'Neximus 0.5.5', 'notes': '', 'url': 'https://github.com/x', 'published': '2026-12-09'},
        'command': 'curl -fsSL https://github.com/rznurrochman/neximus-agent-coder/releases/download/v0.5.5/install.sh | sudo bash',
      });
      await pumpPanel(tester, const ServerUpdatePanel(), b: Brightness.light);
      await tester.tap(find.byKey(const ValueKey('server-update-check')));
      await pumpIo(tester, done: () => find.byKey(const ValueKey('server-update-copy')).evaluate().isNotEmpty);
      expect(find.textContaining('Neximus 0.5.5 is available for the server (now 0.5.4)'), findsOneWidget);
      expect(find.textContaining('it needs sudo'), findsOneWidget);
      expect(find.textContaining('| sudo bash'), findsOneWidget);

      server.json('GET /api/update', {'current': '0.5.4', 'newer': true, 'kind': 'desktop', 'latest': {'version': '0.5.5'}});
      await tester.tap(find.byKey(const ValueKey('server-update-check')));
      await pumpIo(tester, done: () => find.textContaining('desktop app').evaluate().isNotEmpty);
      expect(find.textContaining('it updates itself from its Settings › Version'), findsOneWidget);
      expect(find.byKey(const ValueKey('server-update-copy')), findsNothing);

      server.json('GET /api/update', {'current': '0.5.5', 'newer': false, 'kind': 'server'});
      await tester.tap(find.byKey(const ValueKey('server-update-check')));
      await pumpIo(tester, done: () => find.textContaining('up to date').evaluate().isNotEmpty);
      expect(find.text('The server is up to date (0.5.5).'), findsOneWidget);

      server.routes.remove('GET /api/update');
      await tester.tap(find.byKey(const ValueKey('server-update-check')));
      await pumpIo(tester, done: () => find.textContaining('cannot check').evaluate().isNotEmpty);
      expect(find.textContaining('This server cannot check for updates yet'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await unmount(tester);
    });
  });

  test('(the fake release has no text the fake server cannot write)', () => expect(utf8.encode(jsonEncode(release())).every((b) => b < 128), isTrue));
}
