// Calls whose error answers carry more than a message (the Linux menus: `needsSudo`, `hostKey`, `output`): the
// status and the decoded body, so a page can ask for the sudo password or a host key and send the call again.
// Shared by Services, Cron Jobs, Firewall and Monitor (imported relatively).
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import '../../core/api.dart';
import '../../offline/local_api.dart';
import '../../offline/offline.dart';

class RawResult {
  RawResult(this.status, this.data);
  final int status;
  final dynamic data;
  bool get ok => status >= 200 && status < 300;
  Map<String, dynamic> get map => data is Map ? (data as Map).cast<String, dynamic>() : <String, dynamic>{};
  String get error {
    final m = map;
    if (m['error'] != null) return '${m['error']}';
    if (data is String && (data as String).trim().isNotEmpty) return (data as String).trim();
    return 'The server answered $status';
  }
}

final HttpClient _client = HttpClient()
  ..connectionTimeout = const Duration(seconds: 15)
  ..idleTimeout = const Duration(seconds: 30);

/// One request; never throws for an HTTP error (only when there is no answer at all).
///
/// Offline (lib/offline/): the phone answers (its own SSH connections through LocalRoutes.http, else the last answer
/// kept of a GET), or it throws the offline error at once.
Future<RawResult> rawCall(Api api, String method, String path, {Object? body, Map<String, dynamic>? query, Duration timeout = const Duration(seconds: 120)}) async {
  final off = Offline.instance;
  if (off.isOffline(api.baseUrl)) return _local(method, path, query, body);
  try {
    final r = await _rawCall(api, method, path, body: body, query: query, timeout: timeout);
    if (off.covers(api.baseUrl)) {
      // (a tunnel's page instead of the server's JSON: the server is not there)
      if (r.data is! Map && Api.isGatewayError(r.status, r.data is String ? r.data as String : '')) throw ApiError('Cannot reach the server (it answered ${r.status})', noAnswer: true);
      off.answered(api.baseUrl);
      if (r.ok) OfflineApi.observe(method, path, query, body, r.data);
    }
    return r;
  } on ApiError catch (e) {
    if (!e.noAnswer || !off.covers(api.baseUrl)) rethrow;
    off.noAnswer(api.baseUrl);
    return _local(method, path, query, body);
  }
}

Future<RawResult> _local(String method, String path, Map<String, dynamic>? query, Object? body) async {
  final a = await OfflineApi.local(method, path, query, body);
  if (a == null) throw method == 'GET' ? ApiError('Offline: the server cannot be reached, and this was not kept on the phone.', status: 0) : Api.readOnlyError();
  return RawResult(a.status, a.data);
}

Future<RawResult> _rawCall(Api api, String method, String path, {Object? body, Map<String, dynamic>? query, required Duration timeout}) async {
  try {
    final req = await _client.openUrl(method, api.uri(path, query));
    api.headers.forEach(req.headers.set);
    if (body != null) {
      final data = utf8.encode(jsonEncode(body));
      req.headers.contentType = ContentType.json;
      req.contentLength = data.length;
      req.add(data);
    }
    final r = await req.close().timeout(timeout);
    final text = await r.transform(utf8.decoder).join();
    if (r.statusCode == 401) {
      Api.onUnauthorized?.call();
      throw ApiError('This phone is no longer paired with the server', status: 401);
    }
    dynamic data;
    if (text.isNotEmpty) {
      try {
        data = jsonDecode(text);
      } catch (_) {
        data = text;
      }
    }
    return RawResult(r.statusCode, data);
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

/// A list of maps from a JSON value (anything else: empty).
List<Map<String, dynamic>> mapList(dynamic v) =>
    v is List ? v.whereType<Map>().map((e) => e.cast<String, dynamic>()).toList() : <Map<String, dynamic>>[];

/// A map from a JSON value (anything else: empty).
Map<String, dynamic> asMap(dynamic v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};

/// A list of strings from a JSON value.
List<String> strList(dynamic v) => v is List ? v.map((e) => '$e').toList() : <String>[];

double numOf(dynamic v, [double fallback = 0]) => v is num ? v.toDouble() : (double.tryParse('${v ?? ''}') ?? fallback);
