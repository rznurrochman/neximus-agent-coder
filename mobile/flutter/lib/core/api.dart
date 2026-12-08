// The paired server's API: JSON over HTTP(S) and WebSockets, with the device token (`Authorization: Bearer nxd_…`).
// Every menu talks to the server through `Api.of(context)` (or the `api` global once paired).
//
// Offline mode (lib/offline/): a call of the paired server that gets no answer at all turns the app offline
// (lib/offline/offline.dart); while offline, calls do not wait for the network: the phone answers them
// (lib/offline/local_api.dart: Notes and the Vault kept on the phone, the phone's own SSH connections, the last
// answer of a GET) or they fail at once as offline. Every answer of the server is kept for that (`observe`).
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import '../offline/local_api.dart';
import '../offline/offline.dart';
import 'offline_hooks.dart';

/// An answer of the server that is not a success (or no answer at all).
class ApiError implements Exception {
  ApiError(this.message, {this.status = 0, this.data, this.noAnswer = false});
  final String message;
  /// the server could not be reached at all (no connection, it broke off, a tunnel's "bad gateway"): this turns
  /// the app offline. Not for an answer that came too late (the server is there, but slow).
  final bool noAnswer;
  /// the error's JSON body (its extra fields: needsPassword, hostKey...), when there is one
  final dynamic data;
  /// the HTTP status (0: no answer: offline, timeout, refused)
  final int status;
  bool get unauthorized => status == 401;
  bool get offline => status == 0;
  @override
  String toString() => message;
}

class Api {
  Api(this.baseUrl, this.token) : _client = HttpClient() {
    _client.connectionTimeout = const Duration(seconds: 15);
    _client.idleTimeout = const Duration(seconds: 30);
  }

  /// "https://host[:port][/prefix]", without the trailing slash
  final String baseUrl;
  final String token;
  final HttpClient _client;

  /// Called when the server refuses the token (revoked): the app goes back to pairing.
  static void Function()? onUnauthorized;

  Uri uri(String path, [Map<String, dynamic>? query]) {
    final base = Uri.parse(baseUrl);
    final q = query?.map((k, v) => MapEntry(k, '$v'));
    return base.replace(path: '${base.path}$path', queryParameters: (q == null || q.isEmpty) ? null : q);
  }

  Map<String, String> get headers => {'Authorization': 'Bearer $token'};

  Future<dynamic> get(String path, {Map<String, dynamic>? query, Duration timeout = const Duration(seconds: 60)}) =>
      _send('GET', path, query: query, timeout: timeout);
  Future<dynamic> post(String path, [Object? body, Map<String, dynamic>? query]) => _send('POST', path, body: body, query: query);
  Future<dynamic> put(String path, [Object? body]) => _send('PUT', path, body: body);
  Future<dynamic> patch(String path, [Object? body]) => _send('PATCH', path, body: body);
  Future<dynamic> delete(String path, [Object? body, Map<String, dynamic>? query]) => _send('DELETE', path, body: body, query: query);

  /// A request whose answer is bytes (a file download); [method] and a JSON [body] for a POST that answers a file.
  /// Offline: only what the phone can give live (LocalRoutes.http, e.g. a file over its own SSH connection); a
  /// download is never kept.
  Future<Uint8List> bytes(String path, {Map<String, dynamic>? query, String method = 'GET', Object? body}) async {
    final off = Offline.instance;
    if (off.isOffline(baseUrl) && !OfflineApi.isDirect) return _localBytes(method, path, query, body);
    try {
      final r = await _open(method, path, query: query, body: body);
      final data = await r.fold<BytesBuilder>(BytesBuilder(), (b, d) => b..add(d));
      final text = r.statusCode >= 400 ? utf8.decode(data.toBytes(), allowMalformed: true) : '';
      if (off.covers(baseUrl) && isGatewayError(r.statusCode, text)) throw ApiError('Cannot reach the server (it answered ${r.statusCode})', noAnswer: true);
      off.answered(baseUrl);
      if (r.statusCode >= 400) throw ApiError(_message(text, r.statusCode), status: r.statusCode);
      return data.toBytes();
    } on ApiError catch (e) {
      if (!e.noAnswer || !off.covers(baseUrl)) rethrow;
      off.noAnswer(baseUrl);
      if (OfflineApi.isDirect) rethrow;
      return _localBytes(method, path, query, body);
    }
  }

  static Future<Uint8List> _localBytes(String method, String path, Map<String, dynamic>? query, Object? body) async {
    final a = await LocalRoutes.http?.call(method, path, query, body);
    if (a == null) throw ApiError('Offline: downloads wait for the server.', status: 0);
    if (!a.ok) throw OfflineApi.errorOf(a);
    final d = a.data;
    if (d is Uint8List) return d;
    if (d is List<int>) return Uint8List.fromList(d);
    return Uint8List.fromList(utf8.encode(d is String ? d : jsonEncode(d)));
  }

  /// Sends raw bytes (an upload) as the request body.
  /// Offline: only what the phone can take live (LocalRoutes.http with the bytes as the body).
  Future<dynamic> upload(String path, List<int> data, {Map<String, dynamic>? query, String method = 'POST', String contentType = 'application/octet-stream', Map<String, String>? extraHeaders}) async {
    final off = Offline.instance;
    Future<dynamic> local() async {
      final a = await LocalRoutes.http?.call(method, path, query, data);
      if (a == null) throw readOnlyError();
      if (!a.ok) throw OfflineApi.errorOf(a);
      return a.data;
    }

    if (off.isOffline(baseUrl) && !OfflineApi.isDirect) return local();
    try {
      final HttpClientRequest req;
      try {
        req = await _connect(method, uri(path, query)).timeout(const Duration(seconds: 20), onTimeout: () => throw ApiError('The server did not answer', noAnswer: true));
      } on SocketException catch (e) {
        throw ApiError('Cannot reach the server (${e.osError?.message ?? e.message})', noAnswer: true);
      }
      headers.forEach(req.headers.set);
      extraHeaders?.forEach(req.headers.set);
      req.headers.contentType = ContentType.parse(contentType);
      req.contentLength = data.length;
      req.add(data);
      return await _read(await req.close());
    } on ApiError catch (e) {
      if (!e.noAnswer || !off.covers(baseUrl)) rethrow;
      off.noAnswer(baseUrl);
      if (OfflineApi.isDirect) rethrow;
      return local();
    }
  }

  /// The error of a change while offline.
  static ApiError readOnlyError() => ApiError('Offline: read-only until the server is back', status: 0);

  /// An answer that is not the server's but a proxy's saying the server is not there (a Cloudflare Tunnel whose
  /// server is down: 502, 503, 504, 52x with a page, not the server's JSON).
  static bool isGatewayError(int status, String text) {
    if (!(status == 502 || status == 503 || status == 504 || (status >= 520 && status <= 530))) return false;
    final v = _json(text);
    return !(v is Map && (v['error'] != null || v['message'] != null));
  }

  /// Opens a connection; for the paired server, it gives up as soon as the app turns offline (another call found
  /// out), so no call waits for the network's timeout then.
  Future<HttpClientRequest> _connect(String method, Uri u) {
    final open = _client.openUrl(method, u);
    final off = Offline.instance;
    if (!off.covers(baseUrl)) return open;
    final c = Completer<HttpClientRequest>();
    open.then((r) {
      if (c.isCompleted) {
        r.abort();
      } else {
        c.complete(r);
      }
    }, onError: (Object e, StackTrace st) {
      if (!c.isCompleted) c.completeError(e, st);
    });
    off.wentOffline.then((_) {
      if (!c.isCompleted) c.completeError(ApiError('Cannot reach the server', noAnswer: true));
    });
    return c.future;
  }

  Future<HttpClientResponse> _open(String method, String path, {Object? body, Map<String, dynamic>? query, Duration timeout = const Duration(seconds: 60)}) async {
    try {
      final req = await _connect(method, uri(path, query));
      headers.forEach(req.headers.set);
      if (body != null) {
        final data = utf8.encode(body is String ? body : jsonEncode(body));
        req.headers.contentType = ContentType.json;
        req.contentLength = data.length;
        req.add(data);
      }
      return await req.close().timeout(timeout);
    } on TimeoutException {
      throw ApiError('The server did not answer in time');
    } on SocketException catch (e) {
      throw ApiError('Cannot reach the server (${e.osError?.message ?? e.message})', noAnswer: true);
    } on HandshakeException catch (e) {
      throw ApiError('Secure connection failed: ${e.message}', noAnswer: true);
    } on HttpException catch (e) {
      throw ApiError(e.message, noAnswer: true);
    }
  }

  Future<dynamic> _send(String method, String path, {Object? body, Map<String, dynamic>? query, Duration timeout = const Duration(seconds: 60)}) async {
    final off = Offline.instance;
    // offline: the phone answers at once (the sync of the offline changes always asks the server)
    if (off.isOffline(baseUrl) && !OfflineApi.isDirect) return OfflineApi.answer(method, path, query, body);
    try {
      final r = await _open(method, path, body: body, query: query, timeout: timeout);
      if (off.covers(baseUrl) && r.statusCode >= 500) {
        final text = await r.transform(utf8.decoder).join();
        if (isGatewayError(r.statusCode, text)) throw ApiError('Cannot reach the server (it answered ${r.statusCode})', noAnswer: true);
        off.answered(baseUrl);
        throw ApiError(_message(text, r.statusCode), status: r.statusCode, data: _json(text));
      }
      final v = await _read(r);
      if (off.covers(baseUrl)) {
        off.answered(baseUrl);
        OfflineApi.observe(method, path, query, body, v);
      }
      return v;
    } on ApiError catch (e) {
      if (!off.covers(baseUrl)) rethrow;
      if (!e.noAnswer) {
        // (an error of the server is an answer: it is there)
        if (e.status != 0) off.answered(baseUrl);
        rethrow;
      }
      off.noAnswer(baseUrl);
      if (OfflineApi.isDirect) rethrow;
      return OfflineApi.answer(method, path, query, body);
    }
  }

  Future<dynamic> _read(HttpClientResponse r) async {
    final text = await r.transform(utf8.decoder).join();
    if (r.statusCode == 401 && refusesToken(text)) {
      onUnauthorized?.call();
      throw ApiError('This phone is no longer paired with the server', status: 401);
    }
    if (r.statusCode >= 400) throw ApiError(_message(text, r.statusCode), status: r.statusCode, data: _json(text));
    if (text.isEmpty) return null;
    try {
      return jsonDecode(text);
    } catch (_) {
      return text;
    }
  }

  /// A 401 that refuses the device token (the server's guard: "Log in first.", or its login page), not one of a
  /// handler (an SSH login that needs a password, a wrong sudo password: `{error, needsPassword...}`).
  static bool refusesToken(String text) {
    final v = _json(text);
    if (v is Map) return v['error'] == 'Log in first.' && v.length == 1;
    return true;
  }

  static dynamic _json(String text) {
    try {
      return jsonDecode(text);
    } catch (_) {
      return null;
    }
  }

  /// The words of an error answer: its JSON's "error" (or message), else the text, else the status.
  static String messageOf(String text, int status) => _message(text, status);

  static String _message(String text, int status) {
    try {
      final v = jsonDecode(text);
      if (v is Map && v['error'] != null) return '${v['error']}';
      if (v is Map && v['message'] != null) return '${v['message']}';
    } catch (_) {}
    return text.trim().isEmpty ? 'The server answered $status' : text.trim();
  }

  /// A WebSocket to `path` (ws:// or wss:// of the server), logged in with the token. The upgrade is asked by hand
  /// (then `WebSocket.fromUpgradedSocket`): dart:io's WebSocket.connect hides the status of a refused upgrade, and a
  /// 401 for a revoked token must unpair the phone, as the HTTP calls do.
  /// Offline: fails at once (ApiError offline); a terminal then asks LocalRoutes.ws (lib/core/terminal.dart).
  Future<WebSocket> ws(String path, [Map<String, dynamic>? query]) async {
    final off = Offline.instance;
    if (off.isOffline(baseUrl)) throw ApiError('Offline: the server cannot be reached', noAnswer: true);
    try {
      final s = await _ws(path, query);
      off.answered(baseUrl);
      return s;
    } on ApiError catch (e) {
      if (e.noAnswer) {
        off.noAnswer(baseUrl);
      } else if (e.status != 0) {
        off.answered(baseUrl);
      }
      rethrow;
    }
  }

  Future<WebSocket> _ws(String path, Map<String, dynamic>? query) async {
    final u = uri(path, query);
    final client = HttpClient()..connectionTimeout = const Duration(seconds: 15);
    try {
      final key = base64.encode(List<int>.generate(16, (_) => _random.nextInt(256)));
      final req = await client.openUrl('GET', u).timeout(const Duration(seconds: 15));
      headers.forEach(req.headers.set);
      req.headers
        ..set(HttpHeaders.connectionHeader, 'Upgrade')
        ..set(HttpHeaders.upgradeHeader, 'websocket')
        ..set('Sec-WebSocket-Version', '13')
        ..set('Sec-WebSocket-Key', key);
      final r = await req.close().timeout(const Duration(seconds: 15));
      if (r.statusCode != HttpStatus.switchingProtocols) {
        final text = await r.transform(utf8.decoder).join().timeout(const Duration(seconds: 10), onTimeout: () => '');
        if (r.statusCode == 401 && refusesToken(text)) {
          onUnauthorized?.call();
          throw ApiError('This phone is no longer paired with the server', status: 401);
        }
        if (Offline.instance.covers(baseUrl) && isGatewayError(r.statusCode, text)) throw ApiError('Cannot reach the server (it answered ${r.statusCode})', noAnswer: true);
        throw ApiError(_message(text, r.statusCode), status: r.statusCode, data: _json(text));
      }
      final socket = await r.detachSocket();
      // (the socket is the WebSocket's now: the client lets go of it)
      client.close();
      final s = WebSocket.fromUpgradedSocket(socket, serverSide: false);
      s.pingInterval = const Duration(seconds: 25);
      return s;
    } on TimeoutException {
      client.close(force: true);
      throw ApiError('The server did not answer', noAnswer: true);
    } on SocketException catch (e) {
      client.close(force: true);
      throw ApiError('Cannot reach the server (${e.osError?.message ?? e.message})', noAnswer: true);
    } on HandshakeException catch (e) {
      client.close(force: true);
      throw ApiError('Secure connection failed: ${e.message}', noAnswer: true);
    } on HttpException catch (e) {
      client.close(force: true);
      throw ApiError('The connection broke off (${e.message})', noAnswer: true);
    } on ApiError {
      client.close(force: true);
      rethrow;
    }
  }

  static final _random = Random.secure();

  void close() => _client.close(force: true);
}

/// Pairing calls, before there is a token.
class Pairing {
  /// POST /api/devices/pair {code, name, replaces?} → {token, device: {id, name}, server: {version, apiVersion}}
  static Future<Map<String, dynamic>> pair(String url, String code, String name, {String? replaces}) =>
      _post(url, '/api/devices/pair', {'code': code, 'name': name, 'replaces': ?replaces});

  /// POST /api/devices/login {password, name} → the same (a `neximus --serve` server with its admin password)
  static Future<Map<String, dynamic>> login(String url, String password, String name) =>
      _post(url, '/api/devices/login', {'password': password, 'name': name});

  static Future<Map<String, dynamic>> _post(String url, String path, Map<String, dynamic> body) async {
    final api = Api(normalizeUrl(url), '');
    try {
      final c = HttpClient()..connectionTimeout = const Duration(seconds: 15);
      final req = await c.postUrl(api.uri(path));
      final data = utf8.encode(jsonEncode(body));
      req.headers.contentType = ContentType.json;
      req.contentLength = data.length;
      req.add(data);
      final r = await req.close().timeout(const Duration(seconds: 30));
      final text = await r.transform(utf8.decoder).join();
      c.close();
      if (r.statusCode >= 400) throw ApiError(Api._message(text, r.statusCode), status: r.statusCode);
      return (jsonDecode(text) as Map).cast<String, dynamic>();
    } on SocketException catch (e) {
      throw ApiError('Cannot reach ${api.baseUrl} (${e.osError?.message ?? e.message})');
    } on TimeoutException {
      throw ApiError('${api.baseUrl} did not answer');
    }
  }
}

/// "host:4779" → "http://host:4779"; no trailing slash.
String normalizeUrl(String url) {
  var u = url.trim();
  if (!u.contains('://')) u = 'http://$u';
  while (u.endsWith('/')) {
    u = u.substring(0, u.length - 1);
  }
  return u;
}
