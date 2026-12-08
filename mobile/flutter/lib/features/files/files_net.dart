// The Files menu's calls beyond plain JSON: requests that may need root on the server machine (403 `needsSudo`: the
// sudo password is asked, sent to /api/local/sudo and the request repeated, as web/js/sudo.js), raw byte bodies
// (text saves, upload chunks with the 409 `size` resume), and downloads with progress.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/download.dart';
import '../../core/widgets.dart';
import '../../offline/local_api.dart';
import '../../offline/offline.dart';
import '../ssh/remote_call.dart';

final HttpClient _client = HttpClient()
  ..connectionTimeout = const Duration(seconds: 15)
  ..idleTimeout = const Duration(seconds: 30);

/// Who the server runs as and whether root is at hand (`/ws/events` "local", /api/meta's `local`).
class LocalStatus {
  const LocalStatus({this.user = '', this.root = false, this.hasSudo = false, this.sudoTyped = false});
  final String user;
  final bool root, hasSudo, sudoTyped;
  static LocalStatus from(dynamic v) => v is Map
      ? LocalStatus(user: '${v['user'] ?? ''}', root: v['root'] == true, hasSudo: v['hasSudo'] == true, sudoTyped: v['sudoTyped'] == true)
      : const LocalStatus();
}

/// Asks the sudo password of the server's user until it is right (POST /api/local/sudo) or cancelled.
Future<bool> askLocalSudo(BuildContext context, String message, {String user = ''}) async {
  var note = message;
  while (true) {
    if (!context.mounted) return false;
    final pw = await prompt(context, 'sudo password',
        hint: '$note\nPassword of ${user.isEmpty ? 'your user' : user} on the server (kept in its memory only)', obscure: true);
    if (pw == null) return false;
    try {
      await rawCall('POST', '/api/local/sudo', body: {'password': pw});
      return true;
    } on RemoteError catch (e) {
      note = e.message;
    }
  }
}

/// A JSON call that may need root on the server machine: a 403 `needsSudo` asks the sudo password and sends again.
Future<dynamic> sudoCall(BuildContext context, String method, String path, {Object? body, Map<String, dynamic>? query, String user = ''}) async {
  for (var attempt = 0;; attempt++) {
    try {
      return await rawCall(method, path, body: body, query: query);
    } on RemoteError catch (e) {
      if (e.status == 403 && e.data['needsSudo'] == true && attempt < 3 && context.mounted) {
        if (await askLocalSudo(context, e.message, user: user)) continue;
        throw RemoteError('Cancelled: this needs root.');
      }
      rethrow;
    }
  }
}

/// A raw byte body (octet-stream) with the error fields kept.
Future<dynamic> rawBytes(String method, String path, List<int> data, {Map<String, dynamic>? query}) async {
  final api = AppState.instance.api;
  if (api == null) throw RemoteError('Not paired with a server');
  // offline: the phone's own SFTP connection (lib/offline/ssh) takes it
  if (Offline.instance.isOffline(api.baseUrl)) return _offlineBytes(method, path, data, query);
  HttpClientResponse r;
  try {
    final req = await _client.openUrl(method, api.uri(path, query));
    api.headers.forEach(req.headers.set);
    req.headers.contentType = ContentType.binary;
    req.contentLength = data.length;
    req.add(data);
    r = await req.close().timeout(const Duration(minutes: 5));
  } on TimeoutException {
    throw RemoteError('The server did not answer in time');
  } on SocketException catch (e) {
    throw RemoteError('Cannot reach the server (${e.osError?.message ?? e.message})');
  } on HttpException catch (e) {
    throw RemoteError(e.message);
  }
  final text = await r.transform(utf8.decoder).join();
  dynamic v;
  try {
    v = text.isEmpty ? null : jsonDecode(text);
  } catch (_) {
    v = text;
  }
  if (r.statusCode >= 400) {
    final m = v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
    throw RemoteError('${m['error'] ?? (text.trim().isEmpty ? 'The server answered ${r.statusCode}' : text.trim())}', status: r.statusCode, data: m);
  }
  return v;
}

/// A raw-body call answered on the phone while the server is offline (RemoteError as the server's would be).
Future<dynamic> _offlineBytes(String method, String path, List<int> data, Map<String, dynamic>? query) async {
  final a = await OfflineApi.local(method, path, query, data);
  if (a == null) throw RemoteError(Api.readOnlyError().message);
  if (a.status >= 400) {
    final m = a.data is Map ? (a.data as Map).cast<String, dynamic>() : <String, dynamic>{};
    throw RemoteError('${m['error'] ?? 'Failed (${a.status})'}', status: a.status, data: m);
  }
  return a.data;
}

/// Saves text with PUT (the editor); as root the sudo password is asked when needed.
Future<void> saveText(BuildContext context, String path, Map<String, dynamic> query, String text, {String user = ''}) async {
  for (var attempt = 0;; attempt++) {
    try {
      await rawBytes('PUT', path, utf8.encode(text), query: query);
      return;
    } on RemoteError catch (e) {
      if (e.status == 403 && e.data['needsSudo'] == true && attempt < 3 && context.mounted) {
        if (await askLocalSudo(context, e.message, user: user)) continue;
        throw RemoteError('Cancelled: this needs root.');
      }
      rethrow;
    }
  }
}

// ---------------------------------------------------------------- jobs of this phone

/// An upload from this phone (chunks to the server's staging folder) or a download to it.
class DeviceJob {
  DeviceJob({required this.id, required this.name, required this.where, required this.upload, this.total = 0, this.dir = false});
  final String id, name, where;
  final bool upload, dir;
  int bytes = 0, total;
  /// running, placing, done, error, cancelled
  String state = 'running';
  String? error;
  final DateTime started = DateTime.now();
  bool cancelled = false;
  HttpClientRequest? _req;
  Download? _dl;

  void cancel() {
    cancelled = true;
    _req?.abort();
    _dl?.cancel();
  }

  double get rate {
    final s = DateTime.now().difference(started).inMilliseconds / 1000;
    return s > 0.5 ? bytes / s : 0;
  }
}

/// The phone's own uploads/downloads, shown with the server's transfers.
class DeviceJobs extends ChangeNotifier {
  DeviceJobs._();
  static final DeviceJobs instance = DeviceJobs._();
  final List<DeviceJob> list = [];
  void add(DeviceJob j) {
    list.insert(0, j);
    if (list.length > 30) list.removeLast();
    notifyListeners();
  }

  void changed() => notifyListeners();
  void remove(DeviceJob j) {
    list.remove(j);
    notifyListeners();
  }

  void clearFinished() {
    list.removeWhere((j) => j.state != 'running' && j.state != 'placing');
    notifyListeners();
  }

  int get active => list.where((j) => j.state == 'running' || j.state == 'placing').length;
}

String randomBatch() {
  final r = Random.secure();
  return List.generate(16, (_) => r.nextInt(256).toRadixString(16).padLeft(2, '0')).join();
}

const chunkSize = 8 * 1024 * 1024;

/// Sends one file (its byte stream) to the staging batch in chunks: PUT /api/uploads/BATCH?rel=&offset=. A 409 with
/// the size the server has goes on from there (only forward: a stream does not go back).
Future<void> uploadStream(DeviceJob job, String batch, String rel, Stream<List<int>> stream, int size) async {
  final api = AppState.instance.api;
  if (api == null) throw RemoteError('Not paired with a server');
  var offset = 0;
  var skip = 0; // bytes the server already has (after a 409)
  final buf = BytesBuilder(copy: false);

  Future<void> send(Uint8List piece) async {
    while (true) {
      if (job.cancelled) throw RemoteError('Cancelled');
      if (Offline.instance.isOffline(api.baseUrl)) {
        // offline: the phone's own SFTP connection keeps the staged piece (same offsets and 409 as the server)
        final a = await OfflineApi.local('PUT', '/api/uploads/$batch', {'rel': rel, 'offset': offset}, piece);
        if (a == null) throw RemoteError(Api.readOnlyError().message);
        final m = a.data is Map ? (a.data as Map).cast<String, dynamic>() : <String, dynamic>{};
        if (a.status == 409 && m['size'] is num) {
          final have = (m['size'] as num).toInt();
          if (have < offset) throw RemoteError('${m['error'] ?? 'The upload went out of step'}');
          final extra = have - offset;
          job.bytes += extra.clamp(0, piece.length);
          offset = have;
          if (extra >= piece.length) {
            skip = extra - piece.length;
            return;
          }
          piece = Uint8List.sublistView(piece, extra);
          continue;
        }
        if (a.status >= 400) throw RemoteError('${m['error'] ?? 'Failed (${a.status})'}', status: a.status, data: m);
        offset += piece.length;
        job.bytes += piece.length;
        DeviceJobs.instance.changed();
        return;
      }
      final req = await _client.openUrl('PUT', api.uri('/api/uploads/$batch', {'rel': rel, 'offset': offset}));
      job._req = req;
      api.headers.forEach(req.headers.set);
      req.headers.contentType = ContentType.binary;
      req.contentLength = piece.length;
      req.add(piece);
      final r = await req.close();
      job._req = null;
      final text = await r.transform(utf8.decoder).join();
      Map<String, dynamic> m = {};
      try {
        final v = jsonDecode(text);
        if (v is Map) m = v.cast<String, dynamic>();
      } catch (_) {}
      if (r.statusCode == 409 && m['size'] is num) {
        final have = (m['size'] as num).toInt();
        if (have < offset) throw RemoteError('${m['error'] ?? 'The upload went out of step'}');
        // the server has more than this piece's start: drop what it has
        final extra = have - offset;
        job.bytes += extra.clamp(0, piece.length);
        offset = have;
        if (extra >= piece.length) {
          skip = extra - piece.length;
          return;
        }
        piece = Uint8List.sublistView(piece, extra);
        continue;
      }
      if (r.statusCode >= 400) throw RemoteError('${m['error'] ?? 'The server answered ${r.statusCode}'}', status: r.statusCode, data: m);
      offset += piece.length;
      job.bytes += piece.length;
      DeviceJobs.instance.changed();
      return;
    }
  }

  await for (final data in stream) {
    if (job.cancelled) throw RemoteError('Cancelled');
    var d = data;
    if (skip > 0) {
      final n = min(skip, d.length);
      skip -= n;
      d = d.sublist(n);
      if (d.isEmpty) continue;
    }
    buf.add(d);
    while (buf.length >= chunkSize) {
      final all = buf.takeBytes();
      await send(Uint8List.sublistView(all, 0, chunkSize));
      if (all.length > chunkSize) buf.add(Uint8List.sublistView(all, chunkSize));
    }
  }
  if (buf.length > 0 || size == 0) await send(buf.takeBytes());
}

/// Downloads a file (or a folder as .tar.gz) streamed to a file in the app's cache (core/download.dart: never whole
/// in memory), with the job's progress; throws RemoteError (also when cancelled).
Future<File> downloadToCache(DeviceJob job, String path, Map<String, dynamic> query, String name) async {
  final api = AppState.instance.api;
  if (api == null) throw RemoteError('Not paired with a server');
  final dl = Download();
  job._dl = dl;
  void progress() {
    final (got, total) = dl.progress.value;
    job.bytes = got;
    if (total > 0) job.total = total;
    DeviceJobs.instance.changed();
  }

  dl.progress.addListener(progress);
  try {
    final f = await downloadTo(api, path, query: query, name: name, download: dl);
    if (f == null || job.cancelled) throw RemoteError('Cancelled');
    return f;
  } on ApiError catch (e) {
    var msg = e.message;
    try {
      final v = jsonDecode(msg);
      if (v is Map && v['error'] != null) msg = '${v['error']}';
    } catch (_) {}
    throw RemoteError(msg.trim().isEmpty ? 'The server answered ${e.status}' : msg, status: e.status);
  } finally {
    dl.progress.removeListener(progress);
    job._dl = null;
  }
}

/// "1.2 MB/s"
String humanRate(num? n) => n == null || n <= 0 ? '0 B/s' : '${humanBytes(n)}/s';
