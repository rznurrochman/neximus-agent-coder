// The downloads of the app that keep going while you use other menus (or another app): a Workspace file, a folder
// as a .zip, the changes of a repository. Each one streams to the app's cache (core/download.dart), shows its
// progress in a notification (Android's "Downloads" channel of the app), then:
//   save  → copied to the phone's Downloads/Neximus/<agent>/ (a tap on the notification opens it);
//   share → Android's share sheet (at once when the app is in front, else when you come back to it).
// A download that breaks off (a phone changing networks) goes on by itself from where it stopped, up to 5 times, when
// the server can resume it (a single file, server 0.5.3); after that the list offers Resume.
// Uploads (files or a whole folder of the phone into a Workspace folder) run here too, one file after the other,
// with the same notification; a retry goes on from the first file not sent.
// The list (showTransfers) cancels, retries, opens and shares them; a tapped notification of a running or failed
// one opens it.
import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:path_provider/path_provider.dart';
import 'package:share_plus/share_plus.dart';

import 'api.dart';
import 'app_state.dart';
import 'download.dart';
import 'native.dart';
import 'theme.dart';
import 'widgets.dart';

enum TransferGoal { save, share }

enum TransferState { running, done, failed, cancelled }

/// What to ask the server for.
class TransferRequest {
  const TransferRequest(this.path, {this.method = 'GET', this.body, this.query, this.name = 'download'});
  final String path, method, name;
  final Object? body;
  final Map<String, dynamic>? query;
}

/// A file to upload: a file of the app ([path]) or of a picked folder ([uri], copied to the cache while it is sent);
/// [rel]: its path under the destination folder.
class UploadItem {
  const UploadItem(this.rel, this.size, {this.path, this.uri});
  final String rel;
  final int size;
  final String? path, uri;
}

/// Where uploads go: an agent's folder (`dest`: a folder inside it, '' its top) and what to do with a file that
/// exists there already.
class UploadTarget {
  const UploadTarget(this.agentId, this.dest, {this.overwrite = false});
  final String agentId, dest;
  final bool overwrite;
}

class Transfer {
  Transfer._(this.id, this.title, this.request, this.goal, this.folder, {this.target, this.uploads = const []});
  final int id;
  /// the file's name (the server's, once it answers)
  String title;
  final TransferRequest request;
  final TransferGoal goal;
  /// where in Downloads it is saved ("Neximus/AGENT")
  final String folder;
  TransferState state = TransferState.running;
  int got = 0, total = 0;
  String? error;
  /// a shared one: its copy in the cache (kept until it is removed from the list)
  File? file;
  /// a saved one: its name, content:// uri and folder in Downloads
  String? savedName, savedUri, savedFolder, mime;
  bool shared = false;
  final Download _dl = Download();
  final DateTime started = DateTime.now();
  /// a download: the times it went on by itself after a broken connection
  int resumes = 0;
  /// an upload: where to, its files, the next to send, the ones skipped (they existed) and the errors
  final UploadTarget? target;
  final List<UploadItem> uploads;
  int nextUpload = 0, skipped = 0;
  final List<String> uploadErrors = [];
  bool _uploadCancelled = false;
  HttpClientRequest? _uploadRequest;

  bool get running => state == TransferState.running;
  bool get isUpload => target != null;
  /// a failed download that can go on from where it stopped
  bool get resumable => state == TransferState.failed && (isUpload ? nextUpload > 0 && nextUpload < uploads.length : _dl.canResume);
}

class Transfers extends ChangeNotifier {
  Transfers._() {
    AppState.instance.addListener(_lifecycle);
  }
  static final instance = Transfers._();

  final List<Transfer> items = [];
  int _next = 1;
  bool _wasForeground = true;

  int get running => items.where((t) => t.running).length;

  /// Counts the finished uploads: a Files list showing that folder loads again.
  final ValueNotifier<int> uploadsDone = ValueNotifier(0);

  /// Uploads [files] into [target] in the background; [title]: what the list shows ("photos", "3 files").
  Transfer upload(String title, UploadTarget target, List<UploadItem> files) {
    final t = Transfer._(_next++, title, const TransferRequest(''), TransferGoal.save, '', target: target, uploads: files);
    t.total = files.fold(0, (a, f) => a + f.size);
    items.insert(0, t);
    notifyListeners();
    _runUpload(t);
    return t;
  }

  /// Starts a download; [folder]: the folder in Downloads (a saved one).
  Transfer start(String title, TransferRequest request, {TransferGoal goal = TransferGoal.save, String folder = 'Neximus'}) {
    final t = Transfer._(_next++, title, request, goal, folder);
    items.insert(0, t);
    notifyListeners();
    _run(t);
    return t;
  }

  /// The words of a running one: "3.1 MB of 10 MB" / "3.1 MB".
  static String progressText(Transfer t) {
    final bytes = t.total > 0 ? '${humanBytes(t.got)} of ${humanBytes(t.total)}' : humanBytes(t.got);
    if (!t.isUpload) return bytes;
    final n = t.uploads.length;
    return n == 1 ? bytes : '${t.nextUpload.clamp(0, n)} of $n files · $bytes';
  }

  void _notify(Transfer t, {String? text}) {
    final pct = t.total > 0 ? (t.got * 100 ~/ t.total) : -1;
    final state = switch (t.state) { TransferState.running => 'running', TransferState.failed => 'failed', _ => 'done' };
    Native.call('transferNotify', {
      'id': t.id,
      'title': t.isUpload ? 'Uploading ${t.title}' : t.title,
      'text': text ?? (t.running ? progressText(t) : ''),
      'progress': pct,
      'state': state,
      'uri': t.savedUri ?? '',
      'mime': t.mime ?? '',
    });
  }

  Future<void> _run(Transfer t) async {
    final api = AppState.instance.api;
    if (api == null) {
      _fail(t, 'Not paired with a server');
      return;
    }
    var lastUi = DateTime.fromMillisecondsSinceEpoch(0);
    var lastNote = DateTime.fromMillisecondsSinceEpoch(0);
    void progress() {
      final (got, total) = t._dl.progress.value;
      t.got = got;
      t.total = total;
      final now = DateTime.now();
      if (now.difference(lastUi).inMilliseconds >= 250) {
        lastUi = now;
        notifyListeners();
      }
      // (Android drops notification updates that come faster than about one a second)
      if (now.difference(lastNote).inMilliseconds >= 1000) {
        lastNote = now;
        _notify(t);
      }
    }

    t._dl.progress.addListener(progress);
    _notify(t);
    try {
      final r = t.request;
      final f = await downloadTo(api, r.path, query: r.query, method: r.method, body: r.body, name: r.name, download: t._dl, subdir: 't${t.id}');
      t._dl.progress.removeListener(progress);
      if (f == null) {
        t.state = TransferState.cancelled;
        Native.call('transferCancel', {'id': t.id});
        notifyListeners();
        return;
      }
      t.title = f.uri.pathSegments.last;
      t.got = await f.length();
      t.total = t.got;
      if (t.goal == TransferGoal.save) {
        final saved = await Native.call<Map>('saveToDownloads', {'path': f.path, 'name': t.title, 'subdir': t.folder, 'detail': true});
        if (saved != null && '${saved['uri'] ?? ''}'.isNotEmpty) {
          t.savedName = '${saved['name']}';
          t.savedUri = '${saved['uri']}';
          t.savedFolder = '${saved['folder']}';
          t.mime = '${saved['mime'] ?? ''}';
          t.state = TransferState.done;
          await f.delete().catchError((_) => f);
          _notify(t, text: 'Saved to ${t.savedFolder}');
          notifyListeners();
          return;
        }
        // (Android 7–9: no Downloads folder without a storage permission: shared instead)
      }
      t.file = f;
      t.state = TransferState.done;
      notifyListeners();
      if (AppState.instance.foreground) {
        Native.call('transferCancel', {'id': t.id});
        await share(t);
      } else {
        _notify(t, text: 'Ready: open Neximus to share it');
      }
    } catch (e) {
      t._dl.progress.removeListener(progress);
      // a broken connection: on from where it stopped, after a pause (the network may be changing)
      if (t._dl.canResume && t.resumes < _autoResumes) {
        t.resumes++;
        final wait = Duration(seconds: [2, 5, 10, 20, 30][t.resumes - 1]);
        _notify(t, text: 'Connection lost: going on in ${wait.inSeconds} s (${Transfers.progressText(t)})');
        notifyListeners();
        await Future<void>.delayed(wait);
        if (t._dl.cancelled || !items.contains(t)) {
          t.state = TransferState.cancelled;
          await t._dl.discard();
          Native.call('transferCancel', {'id': t.id});
          notifyListeners();
          return;
        }
        return _run(t);
      }
      _fail(t, t._dl.canResume ? '$e · Resume goes on from ${humanBytes(t.got)}' : '$e');
    }
  }

  static const _autoResumes = 5;

  /// Goes on with a failed download from where it stopped, or a failed upload from its first file not sent.
  void resume(Transfer t) {
    if (!t.resumable) return retry(t);
    t.state = TransferState.running;
    t.error = null;
    t.resumes = 0;
    notifyListeners();
    t.isUpload ? _runUpload(t) : _run(t);
  }

  // ---------- uploads ----------

  Future<void> _runUpload(Transfer t) async {
    final api = AppState.instance.api;
    final target = t.target!;
    if (api == null) return _fail(t, 'Not paired with a server');
    t._uploadCancelled = false;
    t.uploadErrors.clear();
    var lastNote = DateTime.fromMillisecondsSinceEpoch(0);
    var lastUi = DateTime.fromMillisecondsSinceEpoch(0);
    void tick({bool force = false}) {
      final now = DateTime.now();
      if (force || now.difference(lastUi).inMilliseconds >= 250) {
        lastUi = now;
        notifyListeners();
      }
      if (force || now.difference(lastNote).inMilliseconds >= 1000) {
        lastNote = now;
        _notify(t);
      }
    }

    final cache = Directory('${(await getTemporaryDirectory()).path}/uploads/t${t.id}');
    // the bytes of the files already sent (a resumed upload)
    t.got = t.uploads.take(t.nextUpload).fold(0, (a, f) => a + f.size);
    tick(force: true);
    var broken = false;
    while (t.nextUpload < t.uploads.length) {
      if (t._uploadCancelled) break;
      final item = t.uploads[t.nextUpload];
      final rel = target.dest.isEmpty ? item.rel : '${target.dest}/${item.rel}';
      File? src;
      var temp = false;
      try {
        if (item.path != null) {
          src = File(item.path!);
        } else {
          src = File('${cache.path}/${t.nextUpload}');
          temp = true;
          final n = await Native.call<int>('copyContent', {'uri': item.uri, 'path': src.path});
          if (n == null || n < 0) throw ApiError('${item.rel}: the phone could not read it');
        }
        final before = t.got;
        final status = await _put(api, t, '/api/agents/${Uri.encodeComponent(target.agentId)}/files/upload',
            {'path': rel, 'parents': '1', if (target.overwrite) 'overwrite': '1'}, src, (sent) {
          t.got = before + sent;
          tick();
        });
        if (t._uploadCancelled) break;
        if (status == 409 && !target.overwrite) t.skipped++;
        t.got = before + item.size;
        t.nextUpload++;
        tick();
      } on SocketException catch (e) {
        if (t._uploadCancelled) break;
        broken = true;
        t.uploadErrors.add('Cannot reach the server (${e.osError?.message ?? e.message})');
        break;
      } on HttpException catch (e) {
        if (t._uploadCancelled) break;
        broken = true;
        t.uploadErrors.add('The connection broke off (${e.message})');
        break;
      } catch (e) {
        if (t._uploadCancelled) break;
        // (one file the server refused: the others still go)
        t.uploadErrors.add('${item.rel}: $e');
        t.nextUpload++;
      } finally {
        if (temp && src != null) await src.delete().catchError((_) => src!);
      }
    }
    await cache.delete(recursive: true).catchError((_) => cache);
    if (t._uploadCancelled) {
      t.state = TransferState.cancelled;
      Native.call('transferCancel', {'id': t.id});
      notifyListeners();
      uploadsDone.value++;
      return;
    }
    uploadsDone.value++;
    final sent = t.nextUpload - t.skipped - (broken ? 0 : t.uploadErrors.length);
    if (t.uploadErrors.isNotEmpty) {
      return _fail(t, '${broken ? 'Stopped after $sent file${sent == 1 ? '' : 's'}: ' : ''}${t.uploadErrors.take(3).join('\n')}${t.uploadErrors.length > 3 ? '\n…and ${t.uploadErrors.length - 3} more' : ''}');
    }
    t.state = TransferState.done;
    final where = target.dest.isEmpty ? 'the top folder' : target.dest;
    _notify(t, text: 'Uploaded $sent file${sent == 1 ? '' : 's'} to $where${t.skipped > 0 ? ' (${t.skipped} already there, left as they were)' : ''}');
    notifyListeners();
  }

  /// PUTs one file, streamed with its progress; the status (409: it exists). Throws on other errors.
  Future<int> _put(Api api, Transfer t, String path, Map<String, dynamic> query, File f, void Function(int sent) sent) async {
    final client = HttpClient()..connectionTimeout = const Duration(seconds: 15);
    try {
      final req = await client.openUrl('PUT', api.uri(path, query));
      t._uploadRequest = req;
      api.headers.forEach(req.headers.set);
      req.headers.contentType = ContentType.binary;
      req.contentLength = await f.length();
      var n = 0;
      await req.addStream(f.openRead().map((chunk) {
        n += chunk.length;
        sent(n);
        return chunk;
      }));
      final r = await req.close().timeout(const Duration(minutes: 5));
      final text = await r.transform(const SystemEncoding().decoder).join();
      if (r.statusCode == 409) return 409;
      if (r.statusCode >= 400) throw ApiError(Api.messageOf(text, r.statusCode), status: r.statusCode);
      return r.statusCode;
    } finally {
      t._uploadRequest = null;
      client.close(force: true);
    }
  }

  void _fail(Transfer t, String error) {
    t.state = TransferState.failed;
    t.error = error;
    _notify(t, text: error);
    notifyListeners();
  }

  /// Back in the app: the shares that finished meanwhile open (the latest first).
  void _lifecycle() {
    final fg = AppState.instance.foreground;
    if (fg && !_wasForeground) {
      final waiting = items.where((t) => t.state == TransferState.done && t.file != null && !t.shared).toList();
      if (waiting.isNotEmpty) {
        Native.call('transferCancel', {'id': waiting.first.id});
        // (after the resume settled: the share sheet needs the activity in front)
        Timer(const Duration(milliseconds: 400), () => share(waiting.first));
      }
    }
    _wasForeground = fg;
  }

  Future<void> share(Transfer t) async {
    final f = t.file;
    if (f == null || !await f.exists()) return;
    t.shared = true;
    notifyListeners();
    await SharePlus.instance.share(ShareParams(files: [XFile(f.path)], title: t.title));
  }

  /// Opens a saved one in an app of the phone; false when no app can.
  Future<bool> open(Transfer t) async => t.savedUri != null && (await Native.call<bool>('openDownloaded', {'uri': t.savedUri, 'mime': t.mime ?? ''})) == true;

  void cancel(Transfer t) {
    if (t.isUpload) {
      t._uploadCancelled = true;
      t._uploadRequest?.abort();
    } else {
      t._dl.cancel();
    }
  }

  void retry(Transfer t) {
    remove(t);
    if (t.isUpload) {
      upload(t.title, t.target!, t.uploads);
    } else {
      start(t.title, t.request, goal: t.goal, folder: t.folder);
    }
  }

  void remove(Transfer t) {
    if (t.running) cancel(t);
    if (!t.isUpload) t._dl.discard();
    final f = t.file;
    if (f != null) f.parent.delete(recursive: true).catchError((_) => f.parent);
    Native.call('transferCancel', {'id': t.id});
    items.remove(t);
    notifyListeners();
  }

  void clearFinished() {
    for (final t in items.where((t) => !t.running).toList()) {
      remove(t);
    }
  }
}

/// The list of the app's downloads: progress, cancel, retry, open, share.
Future<void> showTransfers(BuildContext context) => showModalBottomSheet<void>(
      context: context,
      useSafeArea: true,
      showDragHandle: true,
      isScrollControlled: true,
      builder: (ctx) => const _TransfersSheet(),
    );

class _TransfersSheet extends StatelessWidget {
  const _TransfersSheet();

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final tr = Transfers.instance;
    return ListenableBuilder(
      listenable: tr,
      builder: (context, _) {
        final list = tr.items;
        return SafeArea(
          child: ConstrainedBox(
            constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * 0.75),
            child: Column(mainAxisSize: MainAxisSize.min, children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(20, 0, 8, 4),
                child: Row(children: [
                  Expanded(child: Text('Downloads & uploads', style: Theme.of(context).textTheme.titleMedium)),
                  if (list.any((t) => !t.running)) TextButton(onPressed: tr.clearFinished, child: const Text('Clear finished')),
                ]),
              ),
              if (list.isEmpty)
                const Padding(
                  padding: EdgeInsets.all(24),
                  child: EmptyState(icon: Icons.download_outlined, title: 'Nothing yet', message: 'Files, folders and changes you download, share or upload in the Workspace show here.'),
                )
              else
                Flexible(
                  child: ListView.separated(
                    shrinkWrap: true,
                    itemCount: list.length,
                    separatorBuilder: (_, _) => const Divider(height: 1),
                    itemBuilder: (context, i) => _row(context, nx, tr, list[i]),
                  ),
                ),
            ]),
          ),
        );
      },
    );
  }

  Widget _row(BuildContext context, Nx nx, Transfers tr, Transfer t) {
    final (icon, color) = switch (t.state) {
      TransferState.running when t.isUpload => (Icons.upload, nx.accent),
      TransferState.done when t.isUpload => (Icons.cloud_done_outlined, nx.good),
      TransferState.running => (Icons.downloading, nx.accent),
      TransferState.done => (t.goal == TransferGoal.share || t.savedUri == null ? Icons.share : Icons.download_done, nx.good),
      TransferState.failed => (Icons.error_outline, nx.bad),
      TransferState.cancelled => (Icons.block, nx.muted),
    };
    final sub = switch (t.state) {
      TransferState.running => Transfers.progressText(t),
      TransferState.done when t.isUpload =>
        '${t.uploads.length - t.skipped} file${t.uploads.length - t.skipped == 1 ? '' : 's'} · ${humanBytes(t.total)} → ${t.target!.dest.isEmpty ? 'the top folder' : t.target!.dest}${t.skipped > 0 ? ' · ${t.skipped} already there' : ''}',
      TransferState.done => t.savedFolder != null ? '${humanBytes(t.total)} · ${t.savedFolder}${t.savedName != null && t.savedName != t.title ? ' as ${t.savedName}' : ''}' : '${humanBytes(t.total)} · ${t.shared ? 'shared' : 'ready to share'}',
      TransferState.failed => t.error ?? 'Failed',
      TransferState.cancelled => 'Cancelled',
    };
    return ListTile(
      leading: Icon(icon, color: color),
      title: Text(t.title, overflow: TextOverflow.ellipsis),
      subtitle: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Text(sub, maxLines: 3, overflow: TextOverflow.ellipsis, style: TextStyle(color: t.state == TransferState.failed ? nx.bad : nx.muted, fontSize: 12.5)),
        if (t.running) Padding(padding: const EdgeInsets.only(top: 6), child: LinearProgressIndicator(value: t.total > 0 ? t.got / t.total : null, minHeight: 3)),
      ]),
      trailing: Row(mainAxisSize: MainAxisSize.min, children: [
        if (t.running) IconButton(tooltip: 'Cancel', icon: const Icon(Icons.close), onPressed: () => tr.cancel(t)),
        if (t.state == TransferState.done && t.savedUri != null)
          IconButton(
            tooltip: 'Open',
            icon: const Icon(Icons.open_in_new),
            onPressed: () async {
              if (!await tr.open(t) && context.mounted) toast(context, 'No app on this phone opens this kind of file.', error: true);
            },
          ),
        if (t.state == TransferState.done && t.file != null) IconButton(tooltip: 'Share', icon: const Icon(Icons.share), onPressed: () => tr.share(t)),
        if (t.resumable) IconButton(tooltip: 'Resume', icon: const Icon(Icons.play_arrow), onPressed: () => tr.resume(t)),
        if (t.state == TransferState.failed || t.state == TransferState.cancelled) IconButton(tooltip: 'Start again', icon: const Icon(Icons.refresh), onPressed: () => tr.retry(t)),
        if (!t.running) IconButton(tooltip: 'Remove from the list', icon: const Icon(Icons.delete_outline), onPressed: () => tr.remove(t)),
      ]),
    );
  }
}

/// An icon button for a bar: the Downloads list, with the number still running.
class TransfersButton extends StatelessWidget {
  const TransfersButton({super.key});
  @override
  Widget build(BuildContext context) {
    final tr = Transfers.instance;
    return ListenableBuilder(
      listenable: tr,
      builder: (context, _) {
        if (tr.items.isEmpty) return const SizedBox.shrink();
        final n = tr.running;
        return IconButton(
          tooltip: n > 0 ? 'Downloads & uploads ($n running)' : 'Downloads & uploads',
          onPressed: () => showTransfers(context),
          icon: Badge(isLabelVisible: n > 0, label: Text('$n'), child: Icon(n > 0 ? Icons.downloading : Icons.download_done)),
        );
      },
    );
  }
}
