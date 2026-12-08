// The offline mode's core (lib/offline/offline.dart, local_api.dart, cache_store.dart, offline_mode.dart and its use
// in lib/core/api.dart, lib/features/services/linux_api.dart): a call without an answer turns the app offline, then
// GETs come from the phone's encrypted cache at once, changes fail as read-only, LocalRoutes (the phone's SSH) go
// first; HTTP errors of the server do not turn it offline, a tunnel's "bad gateway" does; the probe brings it back;
// the live lists of /ws/events are kept and read back; the cache's limits; unpairing wipes it all.
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/core/offline_hooks.dart';
import 'package:neximus/features/services/linux_api.dart';
import 'package:neximus/offline/cache_store.dart';
import 'package:neximus/offline/offline.dart';
import 'package:neximus/offline/offline_mode.dart';
import 'package:neximus/offline/secure_box.dart';

import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';
import 'support.dart';

void main() {
  late FakeServer server;
  Api api() => AppState.instance.api!;

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
    server.events = {'agents': agents};
  });
  tearDownAll(() => server.close());

  setUp(() async {
    server.routes.clear();
    server.patterns.clear();
    server.seen.clear();
    await pairOffline(server);
  });
  tearDown(unpairOffline);

  /// A GET answered online, then kept (the cache writes after the answer).
  Future<void> online(String path, Object value) async {
    server.json('GET $path', value);
    expect(await api().get(path), value);
    await until(() async => (await OfflineCache.instance.get(path)) != null);
  }

  test('no answer: offline at once; GETs from the cache, others offline or read-only, without waiting', () async {
    await online('/api/docker/containers', [{'id': 'c1'}]);
    expect(Offline.instance.offline, isFalse);
    expect(Offline.instance.lastContact, isNotNull);
    var changes = 0;
    void count() => changes++;
    Offline.instance.addListener(count);
    await server.down();
    final sw = Stopwatch()..start();
    // the first call finds out (connection refused) and is answered from the cache
    expect(await api().get('/api/docker/containers'), [{'id': 'c1'}]);
    expect(Offline.instance.offline, isTrue);
    expect(Offline.instance.since, isNotNull);
    expect(changes, greaterThan(0));
    // a GET never opened before
    final e = await fails(api().get('/api/podman/containers'));
    expect(e.offline, isTrue);
    expect(e.message, contains('not kept on the phone'));
    // a change: read-only
    final w = await fails(api().post('/api/docker/containers/c1/start', {}));
    expect(w.message, 'Offline: read-only until the server is back');
    expect(w.offline, isTrue);
    final d = await fails(api().delete('/api/docker/containers/c1'));
    expect(d.message, 'Offline: read-only until the server is back');
    // a download: never kept
    final b = await fails(api().bytes('/api/files/download', query: {'path': '/x'}));
    expect(b.message, contains('downloads wait for the server'));
    // a WebSocket fails at once too
    expect((await fails(api().ws('/ws/term', {'id': 'a1'}))).offline, isTrue);
    expect(sw.elapsed, lessThan(const Duration(seconds: 2)));
    Offline.instance.removeListener(count);

    // the probe: still away, then back
    expect(await Offline.instance.probe(), isFalse);
    expect(Offline.instance.offline, isTrue);
    await server.up();
    server.json('GET /api/meta', meta);
    var back = 0;
    Offline.instance.onBackOnline.add(() async => back++);
    expect(await Offline.instance.probe(), isTrue);
    expect(Offline.instance.offline, isFalse);
    expect(back, 1);
    // online again: from the server
    server.json('GET /api/docker/containers', [{'id': 'c2'}]);
    expect(await api().get('/api/docker/containers'), [{'id': 'c2'}]);
  });

  test('HTTP errors of the server do not turn the app offline; a tunnel\'s bad gateway does', () async {
    server.routes['/api/x'] = (_, _) => const Reply(500, {'error': 'Broken'});
    server.routes['/api/y'] = (_, _) => const Reply(404, {'error': 'Not found'});
    server.routes['/api/z'] = (_, _) => const Reply(503, {'error': 'Busy'});
    expect((await fails(api().get('/api/x'))).status, 500);
    expect((await fails(api().get('/api/y'))).status, 404);
    expect((await fails(api().get('/api/z'))).message, 'Busy');
    expect(Offline.instance.offline, isFalse);
    // Cloudflare's page for a tunnel whose server is down
    await online('/api/monitor', {'cpu': 3});
    server.routes['GET /api/monitor'] = (_, _) => const Reply(502, '<html>Bad gateway</html>', contentType: 'text/html');
    expect(await api().get('/api/monitor'), {'cpu': 3});
    expect(Offline.instance.offline, isTrue);
  });

  test('offline: LocalRoutes.http answers first (the phone\'s SSH); its errors are ApiErrors with their data', () async {
    await online('/api/linux/hosts', {'hosts': ['cached']});
    await server.down();
    await fails(api().post('/api/anything', {}));
    expect(Offline.instance.offline, isTrue);
    final asked = <String>[];
    LocalRoutes.http = (method, path, query, body) async {
      asked.add('$method $path');
      if (path == '/api/linux/hosts') return const LocalAnswer(200, {'hosts': ['live']});
      if (path == '/api/ssh/run') return const LocalAnswer(401, {'error': 'Wrong password', 'needsPassword': true});
      if (path == '/api/files/raw') return LocalAnswer(200, Uint8List.fromList([1, 2, 3]));
      return null;
    };
    expect(await api().get('/api/linux/hosts'), {'hosts': ['live']});
    final e = await fails(api().post('/api/ssh/run', {'cmd': 'ls'}));
    expect((e.status, e.message, (e.data as Map)['needsPassword']), (401, 'Wrong password', true));
    expect(await api().bytes('/api/files/raw'), [1, 2, 3]);
    // rawCall (Services, Cron, Firewall, Monitor): the status and data as they are
    final r = await rawCall(api(), 'POST', '/api/ssh/run', body: {});
    expect((r.status, r.map['needsPassword']), (401, true));
    LocalRoutes.http = null;
    final c = await rawCall(api(), 'GET', '/api/linux/hosts');
    expect(c.status, 200);
    expect(c.data, {'hosts': ['cached']});
    expect((await fails(rawCall(api(), 'POST', '/api/linux/x'))).message, 'Offline: read-only until the server is back');
    expect(asked, contains('POST /api/ssh/run'));
  });

  test('rawCall: no answer turns the app offline, then the cache answers', () async {
    server.json('GET /api/cron/jobs', [{'id': 'j1'}]);
    final r = await rawCall(api(), 'GET', '/api/cron/jobs');
    expect(r.data, [{'id': 'j1'}]);
    await until(() async => (await OfflineCache.instance.get('/api/cron/jobs')) != null);
    await server.down();
    final again = await rawCall(api(), 'GET', '/api/cron/jobs');
    expect(again.status, 200);
    expect(again.data, [{'id': 'j1'}]);
    expect(Offline.instance.offline, isTrue);
  });

  test('the Vault and the offline calls are never in the generic cache; queries are part of the key', () async {
    server.json('GET /api/vault', {'items': []});
    server.json('GET /api/files/list', {'path': '/a'});
    await api().get('/api/vault');
    await api().get('/api/files/list', query: {'path': '/a', 'host': 'local'});
    await until(() async => (await OfflineCache.instance.get('/api/files/list?host=local&path=/a')) != null);
    expect(await OfflineCache.instance.get('/api/vault'), isNull);
    expect(await OfflineCache.instance.get('/api/files/list'), isNull);
  });

  test('the cache is encrypted, skips big answers, keeps the recently used under its cap, holds back quick rewrites', () async {
    final c = OfflineCache.instance;
    await c.put('/api/secret', {'token': 'TOPSECRET-123456'});
    await c.settle();
    final files = c.dir!.listSync(recursive: true).whereType<File>().toList();
    expect(files, isNotEmpty);
    for (final f in files) {
      expect(latin1.decode(f.readAsBytesSync()).contains('TOPSECRET'), isFalse, reason: f.path);
    }
    expect((await c.get('/api/secret'))!.data, {'token': 'TOPSECRET-123456'});
    expect(secureStore['offline.cacheKey'], isNotNull);

    final (maxEntry, maxTotal) = (OfflineCache.maxEntry, OfflineCache.maxTotal);
    addTearDown(() {
      OfflineCache.maxEntry = maxEntry;
      OfflineCache.maxTotal = maxTotal;
    });
    OfflineCache.maxEntry = 200;
    await c.put('/api/big', {'x': 'y' * 500});
    expect(await c.get('/api/big'), isNull);
    OfflineCache.maxEntry = maxEntry;
    // three entries fit; the least recently used goes
    final one = (await (SecureBox('offline.cacheKey')).seal(utf8.encode(jsonEncode({'v': 'a' * 100})))).length;
    await c.clearAnswers();
    OfflineCache.maxTotal = one * 3;
    await c.put('/api/a', {'v': 'a' * 100});
    await c.put('/api/b', {'v': 'b' * 100});
    await c.put('/api/c', {'v': 'c' * 100});
    await c.get('/api/a');
    await c.put('/api/d', {'v': 'd' * 100});
    expect(await c.get('/api/b'), isNull);
    expect(await c.get('/api/a'), isNotNull);
    expect(await c.get('/api/d'), isNotNull);
    // a second answer of a call within 30 s: held back (served from memory), written when the server goes away
    await c.put('/api/d', {'v': 'newer'});
    expect((await c.get('/api/d'))!.data, {'v': 'newer'});
    await c.flush();
    await c.settle();
    await c.open(OfflineCache.serverKey(server.url, 'dev1'));
    expect((await c.get('/api/d'))!.data, {'v': 'newer'});
  });

  test('the live lists of /ws/events are kept (encrypted) and read back at the start', () async {
    await until(() => AppState.instance.events['agents'] is List);
    OfflineEvents.remember('monitor', {'cpu': 42, 'secret': 'EVENT-SECRET'});
    OfflineEvents.flush();
    await OfflineEvents.settle();
    final f = File('${OfflineCache.instance.dir!.path}/events.bin');
    expect(f.existsSync(), isTrue);
    expect(latin1.decode(f.readAsBytesSync()).contains('EVENT-SECRET'), isFalse);
    // a new start: the lists come back from the phone before the server sends them
    await OfflineEvents.restore();
    expect(OfflineEvents.timeOf('monitor'), isNotNull);
    expect(AppState.instance.events['monitor'], {'cpu': 42, 'secret': 'EVENT-SECRET'});
    expect(AppState.instance.events.watch('monitor').value, {'cpu': 42, 'secret': 'EVENT-SECRET'});
    expect((AppState.instance.events['agents'] as List).length, agents.length);
  });

  test('unpairing wipes what was kept; another server has its own folder', () async {
    await online('/api/docker/containers', [{'id': 'c1'}]);
    final dir = OfflineCache.instance.dir!;
    expect(dir.existsSync(), isTrue);
    expect(OfflineCache.serverKey('http://a', 'd'), isNot(OfflineCache.serverKey('http://b', 'd')));
    await unpairOffline();
    expect(dir.existsSync(), isFalse);
    expect(Offline.instance.url, isNull);
    await pairOffline(server);
    expect(await OfflineCache.instance.get('/api/docker/containers'), isNull);
  });

  test('a call of another address (not the paired server) never goes offline', () async {
    final probe = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    final port = probe.port;
    await probe.close();
    final other = Api('http://127.0.0.1:$port', 't');
    final e = await fails(other.get('/api/meta'));
    other.close();
    expect(e.message, startsWith('Cannot reach the server'));
    expect(e.noAnswer, isTrue);
    expect(Offline.instance.offline, isFalse);
  });
}
