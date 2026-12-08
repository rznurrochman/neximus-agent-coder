// Downloads from the server streamed to a file in the app's cache (never whole in memory: a volume backup, a database
// dump or a big log can be GBs), with progress and cancel; then the user saves it to Downloads or shares it.
//
//   final f = await downloadFile(context, '/api/docker/volumes/x/backup', name: 'x.tar.gz');   // a progress dialog
//   if (f != null) await saveOrShare(context, f);
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:path_provider/path_provider.dart';
import 'package:share_plus/share_plus.dart';

import '../offline/local_api.dart';
import '../offline/offline.dart';
import 'api.dart';
import 'app_state.dart';
import 'native.dart';
import 'widgets.dart';

/// A download in progress: bytes so far, total (0: unknown), cancel. It also keeps what a broken download needs to go
/// on from where it stopped (server 0.5.3's single files: `Accept-Ranges` and an `ETag`): its partial file and version.
class Download {
  final ValueNotifier<(int, int)> progress = ValueNotifier((0, 0));
  bool _cancelled = false;
  HttpClientResponse? _response;
  /// the file being written (kept after a broken connection when the server can resume it)
  File? partial;
  /// the server's version of the file (sent back as If-Range: a changed file starts again from the start)
  String? etag;
  bool _ranges = false;

  bool get cancelled => _cancelled;

  /// A broken download can go on from [partial] instead of starting again.
  bool get canResume => !_cancelled && _ranges && etag != null && partial != null && partial!.existsSync() && partial!.lengthSync() > 0;

  /// Forgets the partial file (a retry from the start).
  Future<void> discard() async {
    final f = partial;
    partial = null;
    etag = null;
    _ranges = false;
    if (f != null) await f.delete().catchError((_) => f);
  }

  void cancel() {
    _cancelled = true;
    _response?.detachSocket().then((s) => s.destroy()).catchError((_) {});
  }
}

/// No byte for this long: the connection is taken as broken (a phone that changed networks keeps a dead socket).
const _stall = Duration(seconds: 45);

/// The file name the server gives (Content-Disposition), else [fallback].
/// A download answered on the phone while the server is offline (its own SFTP connection: lib/offline/ssh).
Future<File?> _offlineDownload(String path, Map<String, dynamic>? query, String method, Object? body, String name, Download dl, String? subdir) async {
  final a = await OfflineApi.local(method, path, query, body);
  if (a == null) throw ApiError('Offline: this download needs the server', status: 0);
  if (a.status >= 400) throw ApiError(a.data is Map ? '${(a.data as Map)['error'] ?? 'Failed (${a.status})'}' : 'Failed (${a.status})', status: a.status, data: a.data);
  final bytes = a.data is List<int> ? a.data as List<int> : utf8.encode(a.data is String ? a.data as String : jsonEncode(a.data));
  if (dl.partial != null) await dl.discard();
  final dir = Directory('${(await getTemporaryDirectory()).path}/downloads${subdir == null ? '' : '/$subdir'}');
  await dir.create(recursive: true);
  final file = File('${dir.path}/${name.replaceAll(RegExp(r'[/\\\x00]'), '_')}');
  await file.writeAsBytes(bytes, flush: true);
  dl.progress.value = (bytes.length, bytes.length);
  return file;
}

String _nameOf(HttpClientResponse r, String fallback) {
  final cd = r.headers.value('content-disposition') ?? '';
  final m = RegExp(r'''filename\*?=(?:UTF-8'')?"?([^";]+)"?''', caseSensitive: false).firstMatch(cd);
  final n = m == null ? fallback : Uri.decodeComponent(m.group(1)!);
  return n.replaceAll(RegExp(r'[/\\\x00]'), '_');
}

/// Streams `method path` of the server to a file in the cache. Throws ApiError; null when cancelled.
/// [subdir]: a folder of its own in the cache (downloads running together that share a name do not mix).
/// When [download] holds a resumable partial file (a GET that broke off), only the rest is asked for (Range +
/// If-Range); a server that answers the whole file again (it changed, or cannot resume) starts it over.
Future<File?> downloadTo(Api api, String path,
    {Map<String, dynamic>? query, String method = 'GET', Object? body, String name = 'download', Download? download, String? subdir}) async {
  final dl = download ?? Download();
  if (Offline.instance.isOffline(api.baseUrl)) return _offlineDownload(path, query, method, body, name, dl, subdir);
  final client = HttpClient()..connectionTimeout = const Duration(seconds: 15);
  final resumeFrom = method == 'GET' && dl.canResume ? dl.partial!.lengthSync() : 0;
  File? file;
  try {
    final req = await client.openUrl(method, api.uri(path, query));
    api.headers.forEach(req.headers.set);
    if (resumeFrom > 0) {
      req.headers.set(HttpHeaders.rangeHeader, 'bytes=$resumeFrom-');
      req.headers.set(HttpHeaders.ifRangeHeader, dl.etag!);
    }
    if (body != null) {
      req.headers.contentType = ContentType.json;
      req.write(body is String ? body : jsonEncode(body));
    }
    final r = await req.close();
    dl._response = r;
    if (r.statusCode >= 400) {
      final text = await r.transform(const SystemEncoding().decoder).join();
      throw ApiError(Api.messageOf(text, r.statusCode), status: r.statusCode);
    }
    final resumed = resumeFrom > 0 && r.statusCode == 206;
    if (resumed) {
      file = dl.partial!;
    } else {
      if (dl.partial != null) await dl.discard();
      final dir = Directory('${(await getTemporaryDirectory()).path}/downloads${subdir == null ? '' : '/$subdir'}');
      await dir.create(recursive: true);
      file = File('${dir.path}/${_nameOf(r, name)}');
    }
    dl.partial = file;
    dl.etag = r.headers.value(HttpHeaders.etagHeader) ?? (resumed ? dl.etag : null);
    dl._ranges = method == 'GET' && (r.headers.value(HttpHeaders.acceptRangesHeader) ?? '').contains('bytes');
    final sink = file.openWrite(mode: resumed ? FileMode.append : FileMode.write);
    final start = resumed ? resumeFrom : 0;
    final total = r.contentLength > 0 ? start + r.contentLength : 0;
    var got = start;
    var last = DateTime.now();
    dl.progress.value = (got, total);
    try {
      await for (final chunk in r.timeout(_stall, onTimeout: (s) => s.addError(const SocketException('no data for 45 seconds')))) {
        if (dl._cancelled) break;
        sink.add(chunk);
        got += chunk.length;
        // (the dialog repaints at most 10 times a second)
        if (DateTime.now().difference(last).inMilliseconds > 100) {
          dl.progress.value = (got, total);
          last = DateTime.now();
        }
      }
    } finally {
      await sink.close();
    }
    if (dl._cancelled) {
      await dl.discard();
      return null;
    }
    if (total > 0 && got < total) throw const SocketException('the connection closed early');
    dl.progress.value = (got, total);
    dl.partial = null;
    return file;
  } on SocketException catch (e) {
    if (dl._cancelled) return null;
    if (!dl.canResume) await dl.discard();
    throw ApiError('Cannot reach the server (${e.osError?.message ?? e.message})');
  } on HttpException catch (e) {
    if (dl._cancelled) return null;
    if (!dl.canResume) await dl.discard();
    throw ApiError('The connection broke off (${e.message})');
  } catch (e) {
    if (dl._cancelled) return null;
    // (a refused range or an error answer: nothing to go on from)
    if (e is ApiError || !dl.canResume) await dl.discard();
    rethrow;
  } finally {
    client.close(force: true);
  }
}

/// Downloads with a progress dialog (Cancel); the file, or null (cancelled / failed: the error is shown).
Future<File?> downloadFile(BuildContext context, String path,
    {Map<String, dynamic>? query, String method = 'GET', Object? body, String name = 'download', String? title}) async {
  final api = AppState.read(context).api!;
  final dl = Download();
  File? result;
  Object? error;
  final done = Completer<void>();
  downloadTo(api, path, query: query, method: method, body: body, name: name, download: dl).then((f) => result = f, onError: (e) => error = e).whenComplete(() {
    if (!done.isCompleted) done.complete();
  });
  if (!context.mounted) return null;
  final shown = showDialog<void>(
    context: context,
    barrierDismissible: false,
    builder: (ctx) {
      done.future.then((_) {
        if (ctx.mounted) Navigator.of(ctx).pop();
      });
      return AlertDialog(
        title: Text(title ?? 'Downloading'),
        content: ValueListenableBuilder<(int, int)>(
          valueListenable: dl.progress,
          builder: (_, p, _) => Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            LinearProgressIndicator(value: p.$2 > 0 ? p.$1 / p.$2 : null),
            const SizedBox(height: 10),
            Text(p.$2 > 0 ? '${humanBytes(p.$1)} of ${humanBytes(p.$2)}' : humanBytes(p.$1)),
          ]),
        ),
        actions: [TextButton(onPressed: dl.cancel, child: const Text('Cancel'))],
      );
    },
  );
  await done.future;
  await shown;
  if (error != null && context.mounted) toast(context, '$error', error: true);
  return result;
}

/// Asks: save the file to the phone's Downloads, or share it (another app). Removes the cache copy afterwards.
Future<void> saveOrShare(BuildContext context, File file, {String? mime}) async {
  final name = file.uri.pathSegments.last;
  final choice = await showModalBottomSheet<String>(
    context: context,
    useSafeArea: true,
    showDragHandle: true,
    builder: (ctx) => SafeArea(
      child: Column(mainAxisSize: MainAxisSize.min, children: [
        ListTile(title: Text(name, overflow: TextOverflow.ellipsis), subtitle: Text(humanBytes(file.lengthSync()))),
        ListTile(leading: const Icon(Icons.download), title: const Text('Save to Downloads'), onTap: () => Navigator.pop(ctx, 'save')),
        ListTile(leading: const Icon(Icons.share), title: const Text('Share / open with…'), onTap: () => Navigator.pop(ctx, 'share')),
      ]),
    ),
  );
  if (choice == 'save') {
    final saved = await Native.call<String>('saveToDownloads', {'path': file.path, 'name': name, 'mime': mime ?? ''});
    if (saved != null && saved.isNotEmpty) {
      if (context.mounted) toast(context, 'Saved to Downloads: $saved');
      await file.delete().catchError((_) => file);
      return;
    }
    // (Android 7–9: no Downloads without a storage permission: shared instead)
  }
  if (choice == 'save' || choice == 'share') {
    await SharePlus.instance.share(ShareParams(files: [XFile(file.path, mimeType: mime)], title: name));
  }
}
