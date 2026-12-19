// A fake Neximus server on 127.0.0.1 (a real dart:io HttpServer, so the app's own Api / HttpClient is used as is):
// canned JSON per path, 404 `{"error": "Not found"}` for the rest, WebSocket upgrades kept open and silent.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

/// What a route answers: a JSON value (status 200), a [Reply] for anything else, or a Future of either. A handler
/// may also write the response itself and return [handled].
typedef Handler = Object? Function(HttpRequest req, String body);

/// Returned by a handler that wrote and closed `req.response` itself (a slow stream, a custom upgrade).
const handled = Object();

class Reply {
  const Reply(this.status, this.body, {this.contentType = 'application/json', this.headers = const {}});
  final int status;
  /// a String is sent as is, a Uint8List as bytes; anything else as JSON
  final Object? body;
  final String contentType;
  final Map<String, String> headers;
}

/// A request the fake server received, with its body (for assertions).
class Seen {
  Seen(this.method, this.uri, this.headers, this.body);
  final String method;
  final Uri uri;
  final HttpHeaders headers;
  final String body;
}

class FakeServer {
  FakeServer._(this._server) : _port = _server.port;
  HttpServer _server;
  final int _port;
  bool _down = false;

  /// Exact paths ('GET /api/meta' or '/api/meta' for any method) and regex routes, first match wins.
  final Map<String, Handler> routes = {};
  final List<(RegExp, Handler)> patterns = [];

  /// Every request seen: "GET /api/meta?x=1".
  final List<String> log = [];
  /// The last requests in full (method, uri, headers, body).
  final List<Seen> seen = [];
  /// The answer to a WebSocket upgrade other than 101 (e.g. 401): null upgrades.
  int? refuseUpgrades;
  final List<WebSocket> _sockets = [];

  /// What /ws/events sends when it opens: `{type: KIND, KIND: value}` for each entry.
  Map<String, Object?> events = {};

  /// Called with every other WebSocket that opens (a terminal: the test sends its output).
  void Function(String path, Uri uri, WebSocket ws)? onSocket;
  /// What the app sent over its WebSockets (a terminal's `{t:"in"}`, `{t:"resize"}`), in order.
  final List<String> wsIn = [];

  String get url => 'http://127.0.0.1:$_port';

  static Future<FakeServer> start() async {
    final s = FakeServer._(await HttpServer.bind(InternetAddress.loopbackIPv4, 0));
    s._server.listen(s._handle);
    return s;
  }

  void json(String route, Object? value) => routes[route] = (_, _) => value;

  int get port => _port;
  bool get isDown => _down;

  /// The server goes away (its port refuses connections: the app sees "no answer"), its sockets close.
  Future<void> down() async {
    if (_down) return;
    _down = true;
    // (a socket whose client does not answer the close, e.g. one in a widget test's fake time: not waited for long)
    for (final s in [..._sockets]) {
      await s.close().timeout(const Duration(milliseconds: 200), onTimeout: () => null).catchError((_) {});
    }
    _sockets.clear();
    await _server.close(force: true);
  }

  /// The server is back, on the same port.
  Future<void> up() async {
    if (!_down) return;
    _server = await HttpServer.bind(InternetAddress.loopbackIPv4, _port);
    _server.listen(_handle);
    _down = false;
  }
  void pattern(String regex, Handler h) => patterns.add((RegExp('^$regex\$'), h));

  Future<void> _handle(HttpRequest req) async {
    final path = req.uri.path;
    log.add('${req.method} ${req.uri}');
    if (WebSocketTransformer.isUpgradeRequest(req)) {
      if (refuseUpgrades != null) {
        req.response.statusCode = refuseUpgrades!;
        req.response.write('{"error":"Log in first."}');
        await req.response.close();
        return;
      }
      try {
        final ws = await WebSocketTransformer.upgrade(req);
        _sockets.add(ws);
        if (path == '/ws/events') {
          events.forEach((kind, value) => ws.add(jsonEncode({'type': kind, kind: value})));
        } else {
          onSocket?.call(path, req.uri, ws);
        }
        ws.listen((m) => wsIn.add('$m'), onError: (_) {}, onDone: () => _sockets.remove(ws));
      } catch (_) {}
      return;
    }
    final body = await utf8.decoder.bind(req).join();
    seen.add(Seen(req.method, req.uri, req.headers, body));
    Handler? h = routes['${req.method} $path'] ?? routes[path];
    if (h == null) {
      for (final (re, ph) in patterns) {
        if (re.hasMatch('${req.method} $path') || re.hasMatch(path)) {
          h = ph;
          break;
        }
      }
    }
    Object? out;
    try {
      out = h == null ? const Reply(404, {'error': 'Not found'}) : h(req, body);
      if (out is Future) out = await out;
    } catch (e) {
      out = Reply(500, {'error': 'fake server: $e'});
    }
    if (identical(out, handled)) return;
    final reply = out is Reply ? out : Reply(200, out);
    final res = req.response;
    try {
      res.statusCode = reply.status;
      res.headers.contentType = ContentType.parse(reply.contentType);
      reply.headers.forEach(res.headers.set);
      final b = reply.body;
      if (b is Uint8List) {
        res.contentLength = b.length;
        res.add(b);
      } else {
        res.write(b is String ? b : (b == null ? '' : jsonEncode(b)));
      }
      await res.close();
    } catch (_) {
      // (the client went away)
    }
  }

  Future<void> close() async {
    for (final s in [..._sockets]) {
      await s.close().catchError((_) {});
    }
    if (!_down) await _server.close(force: true);
  }
}
