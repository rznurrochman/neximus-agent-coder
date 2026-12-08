// lib/core/api.dart against a real HttpServer on 127.0.0.1: URLs, JSON in and out, error messages, the 401 that
// unpairs (refusesToken) and the 401 that does not, offline, timeouts, bytes, uploads, WebSockets, pairing calls.
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';

import '../support/fake_server.dart';

void main() {
  late FakeServer server;
  late Api api;
  var unauthorized = 0;

  setUpAll(() async {
    HttpOverrides.global = null;
    server = await FakeServer.start();
  });
  tearDownAll(() => server.close());

  setUp(() {
    server.routes.clear();
    server.patterns.clear();
    server.seen.clear();
    server.refuseUpgrades = null;
    unauthorized = 0;
    Api.onUnauthorized = () => unauthorized++;
    api = Api(server.url, 'nxd_secret');
  });
  tearDown(() => api.close());

  group('uri / normalizeUrl', () {
    test('joins the base path, the path and the query (values as text)', () {
      final a = Api('https://host.example:8443/nx', 't');
      final u = a.uri('/api/x', {'n': 3, 'b': true, 's': 'a b'});
      expect(u.scheme, 'https');
      expect(u.host, 'host.example');
      expect(u.port, 8443);
      expect(u.path, '/nx/api/x');
      expect(u.queryParameters, {'n': '3', 'b': 'true', 's': 'a b'});
      a.close();
    });

    test('no query: no "?"', () {
      final a = Api('http://h:1', 't');
      expect(a.uri('/api/x').toString(), 'http://h:1/api/x');
      expect(a.uri('/api/x', {}).toString(), 'http://h:1/api/x');
      a.close();
    });

    test('the token goes as a Bearer header', () {
      expect(api.headers, {'Authorization': 'Bearer nxd_secret'});
    });

    test('normalizeUrl adds http:// and drops trailing slashes and spaces', () {
      expect(normalizeUrl('host:4779'), 'http://host:4779');
      expect(normalizeUrl('  https://a.b/c///  '), 'https://a.b/c');
      expect(normalizeUrl('http://1.2.3.4:80/'), 'http://1.2.3.4:80');
    });
  });

  group('JSON answers', () {
    test('GET decodes a map / a list, sends the token and the query', () async {
      server.json('GET /api/m', {'a': 1});
      server.json('GET /api/l', [1, 2]);
      expect(await api.get('/api/m', query: {'q': 'x'}), {'a': 1});
      expect(await api.get('/api/l'), [1, 2]);
      expect(server.seen.first.headers.value('authorization'), 'Bearer nxd_secret');
      expect(server.seen.first.uri.queryParameters, {'q': 'x'});
    });

    test('an empty answer is null, a non-JSON one is the text', () async {
      server.routes['/api/empty'] = (_, _) => const Reply(204, '');
      server.routes['/api/text'] = (_, _) => const Reply(200, 'plain words', contentType: 'text/plain');
      expect(await api.get('/api/empty'), isNull);
      expect(await api.get('/api/text'), 'plain words');
    });

    test('POST / PUT / PATCH / DELETE send JSON bodies; a String body is sent as is', () async {
      server.pattern('(POST|PUT|PATCH|DELETE) /api/echo', (req, body) => {'method': req.method, 'type': req.headers.contentType?.mimeType, 'body': body, 'q': req.uri.queryParameters});
      expect(await api.post('/api/echo', {'x': 1}, {'k': 'v'}), {'method': 'POST', 'type': 'application/json', 'body': '{"x":1}', 'q': {'k': 'v'}});
      expect((await api.put('/api/echo', [1]))['body'], '[1]');
      expect((await api.patch('/api/echo', '{"raw":true}'))['body'], '{"raw":true}');
      expect(await api.delete('/api/echo', null, {'force': 1}), {'method': 'DELETE', 'type': null, 'body': '', 'q': {'force': '1'}});
    });
  });

  group('errors', () {
    Future<ApiError> fails(Future<dynamic> f) async {
      try {
        await f;
      } on ApiError catch (e) {
        return e;
      }
      fail('no ApiError');
    }

    test('the message of {error}, the status and the body', () async {
      server.routes['/api/x'] = (_, _) => const Reply(409, {'error': 'Name taken', 'field': 'name'});
      final e = await fails(api.get('/api/x'));
      expect(e.message, 'Name taken');
      expect('$e', 'Name taken');
      expect(e.status, 409);
      expect(e.data, {'error': 'Name taken', 'field': 'name'});
      expect(e.unauthorized, isFalse);
      expect(e.offline, isFalse);
    });

    test('{message} when there is no {error}; plain text; an empty body', () async {
      server.routes['/api/m'] = (_, _) => const Reply(400, {'message': 'Bad input'});
      server.routes['/api/t'] = (_, _) => const Reply(502, '  Bad gateway \n', contentType: 'text/plain');
      server.routes['/api/e'] = (_, _) => const Reply(500, '');
      expect((await fails(api.get('/api/m'))).message, 'Bad input');
      final t = await fails(api.get('/api/t'));
      expect(t.message, 'Bad gateway');
      expect(t.data, isNull);
      expect((await fails(api.get('/api/e'))).message, 'The server answered 500');
    });

    test('an unknown path: 404 with the server\'s words', () async {
      final e = await fails(api.get('/api/nothing-here'));
      expect(e.status, 404);
      expect(e.message, 'Not found');
    });

    test('no server: offline (status 0), "Cannot reach the server"', () async {
      final probe = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
      final port = probe.port;
      await probe.close();
      final dead = Api('http://127.0.0.1:$port', 't');
      final e = await fails(dead.get('/api/meta'));
      dead.close();
      expect(e.offline, isTrue);
      expect(e.message, startsWith('Cannot reach the server'));
    });

    test('a slow answer: "did not answer in time" after the timeout', () async {
      server.routes['/api/slow'] = (_, _) => Future<Object?>.delayed(const Duration(seconds: 2), () => {'late': true});
      final e = await fails(api.get('/api/slow', timeout: const Duration(milliseconds: 200)));
      expect(e.message, 'The server did not answer in time');
      expect(e.offline, isTrue);
    });
  });

  group('401', () {
    test('refusesToken: the guard\'s "Log in first." or a login page; not a handler\'s own 401', () {
      expect(Api.refusesToken('{"error":"Log in first."}'), isTrue);
      expect(Api.refusesToken('<html><body>login</body></html>'), isTrue);
      expect(Api.refusesToken(''), isTrue);
      expect(Api.refusesToken('{"error":"Log in first.","needsPassword":true}'), isFalse);
      expect(Api.refusesToken('{"error":"Wrong password"}'), isFalse);
      expect(Api.refusesToken('{}'), isFalse);
      // a JSON value that is not an object: not a handler's answer either
      expect(Api.refusesToken('[1]'), isTrue);
    });

    test('a revoked token: onUnauthorized is called, "no longer paired", status 401', () async {
      server.routes['/api/x'] = (_, _) => const Reply(401, {'error': 'Log in first.'});
      ApiError? err;
      try {
        await api.get('/api/x');
      } on ApiError catch (e) {
        err = e;
      }
      expect(unauthorized, 1);
      expect(err?.unauthorized, isTrue);
      expect(err?.message, 'This phone is no longer paired with the server');
    });

    test('the login page (HTML) of a server without the device token: unpairs too', () async {
      server.routes['/api/x'] = (_, _) => const Reply(401, '<!doctype html><title>Login</title>', contentType: 'text/html');
      await expectLater(api.get('/api/x'), throwsA(isA<ApiError>().having((e) => e.status, 'status', 401)));
      expect(unauthorized, 1);
    });

    test('a handler\'s 401 (SSH needs a password) keeps the pairing and its data', () async {
      server.routes['/api/ssh'] = (_, _) => const Reply(401, {'error': 'Password needed', 'needsPassword': true});
      ApiError? err;
      try {
        await api.post('/api/ssh', {});
      } on ApiError catch (e) {
        err = e;
      }
      expect(unauthorized, 0);
      expect(err?.message, 'Password needed');
      expect(err?.status, 401);
      expect((err?.data as Map)['needsPassword'], isTrue);
    });
  });

  group('bytes / upload', () {
    test('bytes() returns the body; an error answer throws with the server\'s message', () async {
      server.routes['/api/file'] = (_, _) => Reply(200, Uint8List.fromList([0, 1, 2, 255]), contentType: 'application/octet-stream');
      server.routes['POST /api/zip'] = (_, body) => Reply(200, utf8.encode('zip of $body'));
      server.routes['/api/gone'] = (_, _) => const Reply(410, {'error': 'Gone'});
      expect(await api.bytes('/api/file'), [0, 1, 2, 255]);
      expect(utf8.decode(await api.bytes('/api/zip', method: 'POST', body: {'p': 1})), 'zip of {"p":1}');
      await expectLater(api.bytes('/api/gone'), throwsA(isA<ApiError>().having((e) => e.message, 'message', 'Gone').having((e) => e.status, 'status', 410)));
    });

    test('upload() sends the raw bytes with the content type and extra headers', () async {
      server.routes['PUT /api/up'] = (req, body) => {'len': body.length, 'type': req.headers.contentType?.mimeType, 'x': req.headers.value('x-name'), 'auth': req.headers.value('authorization')};
      final r = await api.upload('/api/up', utf8.encode('hello'), method: 'PUT', contentType: 'text/plain', extraHeaders: {'X-Name': 'a.txt'});
      expect(r, {'len': 5, 'type': 'text/plain', 'x': 'a.txt', 'auth': 'Bearer nxd_secret'});
    });
  });

  group('ws', () {
    test('connects to ws:// of the server with the token', () async {
      final s = await api.ws('/ws/term', {'id': 'a1'});
      expect(server.log.last, 'GET /ws/term?id=a1');
      expect(s.readyState, WebSocket.open);
      await s.close();
    });

    // BUG lib/core/api.dart:148 (Api.ws) — `e.message.contains('401')`: dart:io's WebSocketException for a refused upgrade
    // says "Connection to '...' was not upgraded to websocket" without the status, so a revoked token on /ws/events
    // (or a terminal socket) never unpairs; Events keeps reconnecting every 30 s instead.
    test('a refused upgrade (401) unpairs', () async {
      server.refuseUpgrades = 401;
      await expectLater(api.ws('/ws/events'), throwsA(isA<ApiError>()));
      expect(unauthorized, 1, reason: 'the WebSocketException of a 401 upgrade must be recognised as a revoked token');
    });

    test('a refused upgrade (404) does not unpair', () async {
      server.refuseUpgrades = 404;
      await expectLater(api.ws('/ws/events'), throwsA(isA<ApiError>()));
      expect(unauthorized, 0);
    });
  });

  group('Pairing', () {
    test('pair posts the code, the name and replaces (only when given)', () async {
      server.routes['POST /api/devices/pair'] = (_, body) => {'token': 'nxd_new', 'device': {'id': 'd1', 'name': 'Phone'}, 'server': {'version': '1.0', 'apiVersion': 1}, 'got': jsonDecode(body)};
      final r = await Pairing.pair('127.0.0.1:${Uri.parse(server.url).port}/', 'ABCD', 'Phone');
      expect(r['token'], 'nxd_new');
      expect(r['got'], {'code': 'ABCD', 'name': 'Phone'});
      final r2 = await Pairing.pair(server.url, 'ABCD', 'Phone', replaces: 'hash');
      expect(r2['got'], {'code': 'ABCD', 'name': 'Phone', 'replaces': 'hash'});
    });

    test('login posts the password; a refused one throws its message', () async {
      server.routes['POST /api/devices/login'] = (_, body) => jsonDecode(body)['password'] == 'right' ? {'token': 't'} : const Reply(403, {'error': 'Wrong password.'});
      expect((await Pairing.login(server.url, 'right', 'Phone'))['token'], 't');
      await expectLater(Pairing.login(server.url, 'wrong', 'Phone'), throwsA(isA<ApiError>().having((e) => e.message, 'message', 'Wrong password.').having((e) => e.status, 'status', 403)));
    });
  });
}
