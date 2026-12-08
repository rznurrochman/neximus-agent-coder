// lib/core/transfers.dart: the downloads that keep going in the background, against the fake server (the file
// streamed to the cache, path_provider mocked to a temp folder) and a mocked Kotlin side (saveToDownloads,
// transferNotify, transferCancel): running → done / failed / cancelled, save vs share, retry, remove, the list.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/core/transfers.dart';

import '../support/fake_server.dart';
import '../support/harness.dart';

Future<void> settled(Transfer t, {Duration within = const Duration(seconds: 10)}) async {
  final end = DateTime.now().add(within);
  while (t.running && DateTime.now().isBefore(end)) {
    await Future<void>.delayed(const Duration(milliseconds: 10));
  }
  expect(t.running, isFalse, reason: 'the transfer did not end');
  // (the state changes before the last steps: the cache copy deleted, the final notification)
  await Future<void>.delayed(const Duration(milliseconds: 100));
}

Iterable<MethodCall> calls(String method) => nativeCalls.where((c) => c.method == method);

/// The notifications' texts and states, in order (a progress one may come late: assertions look for one, not the last).
Iterable<String> noteTexts() => calls('transferNotify').map((c) => '${(c.arguments as Map)['text']}');
Iterable<String> noteStates() => calls('transferNotify').map((c) => '${(c.arguments as Map)['state']}');

void main() {
  late FakeServer server;
  final tr = Transfers.instance;

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
  });
  tearDownAll(() => server.close());

  setUp(() {
    resetNative();
    server.routes.clear();
    final app = AppState.instance;
    app.server = Server(url: server.url, token: 'nxd_t', deviceId: 'd', name: 'n');
    app.api = Api(server.url, 'nxd_t');
    app.foreground = true;
    for (final t in [...tr.items]) {
      tr.remove(t);
    }
  });

  test('not paired: fails at once with a message', () async {
    final api = AppState.instance.api;
    AppState.instance.api = null;
    final t = tr.start('a.txt', const TransferRequest('/api/x'));
    AppState.instance.api = api;
    expect(t.state, TransferState.failed);
    expect(t.error, 'Not paired with a server');
    expect(tr.items.first, same(t));
    expect(noteStates(), contains('failed'));
    expect(noteTexts(), contains('Not paired with a server'));
  });

  test('save: streamed to the cache, the server\'s file name, copied to Downloads, cache copy removed', () async {
    final data = Uint8List.fromList(List.generate(70000, (i) => i % 251));
    server.routes['GET /api/agents/a1/files/download'] = (req, _) => Reply(200, data,
        contentType: 'application/zip', headers: {'content-disposition': 'attachment; filename="report%20v2.zip"'});
    String? cachePath;
    nativeAnswers['saveToDownloads'] = (args) {
      cachePath = '${(args as Map)['path']}';
      expect(File(cachePath!).lengthSync(), data.length, reason: 'the whole file is in the cache when it is saved');
      return {'uri': 'content://downloads/1', 'name': args['name'], 'folder': 'Download/${args['subdir']}', 'mime': 'application/zip'};
    };
    var notified = 0;
    void count() => notified++;
    tr.addListener(count);
    final t = tr.start('download', const TransferRequest('/api/agents/a1/files/download', query: {'path': 'x'}), folder: 'Neximus/web-app');
    expect(t.running, isTrue);
    expect(tr.running, 1);
    await settled(t);
    tr.removeListener(count);
    expect(t.state, TransferState.done, reason: '${t.error}');
    expect(t.title, 'report v2.zip');
    expect((t.got, t.total), (data.length, data.length));
    expect(t.savedUri, 'content://downloads/1');
    expect(t.savedFolder, 'Download/Neximus/web-app');
    expect(t.file, isNull);
    expect(File(cachePath!).existsSync(), isFalse, reason: 'the cache copy is deleted once saved');
    expect((calls('saveToDownloads').single.arguments as Map)['subdir'], 'Neximus/web-app');
    expect(noteTexts(), contains('Saved to Download/Neximus/web-app'));
    final asked = server.seen.lastWhere((r) => r.uri.path == '/api/agents/a1/files/download');
    expect(asked.uri.queryParameters, {'path': 'x'});
    expect(asked.headers.value('authorization'), 'Bearer nxd_t');
    expect(notified, greaterThan(0));
    expect(tr.running, 0);
  });

  test('save without a Downloads folder (old Android), app in the background: kept to share later', () async {
    server.routes['/api/f'] = (_, _) => Reply(200, Uint8List.fromList(utf8.encode('hello')));
    nativeAnswers['saveToDownloads'] = (_) => null;
    AppState.instance.didChangeAppLifecycleState(AppLifecycleState.paused);
    final t = tr.start('f', const TransferRequest('/api/f', name: 'hello.txt'));
    await settled(t);
    expect(t.state, TransferState.done);
    expect(t.title, 'hello.txt');
    expect(t.file, isNotNull);
    expect(t.file!.readAsStringSync(), 'hello');
    expect(t.shared, isFalse);
    expect(noteTexts(), contains('Ready: open Neximus to share it'));

    // back in the app: the share sheet opens for it
    AppState.instance.didChangeAppLifecycleState(AppLifecycleState.resumed);
    await Future<void>.delayed(const Duration(milliseconds: 700));
    expect(t.shared, isTrue);
    expect(shareCalls, isNotEmpty);
    expect(calls('transferCancel').map((c) => (c.arguments as Map)['id']), contains(t.id));

    // removed: the cache copy goes with it
    final dir = t.file!.parent;
    tr.remove(t);
    await Future<void>.delayed(const Duration(milliseconds: 50));
    expect(tr.items, isNot(contains(t)));
    expect(dir.existsSync(), isFalse);
  });

  test('share goal, app in front: the share sheet at once', () async {
    server.routes['/api/f'] = (_, _) => Reply(200, Uint8List.fromList([1, 2, 3]));
    final t = tr.start('f', const TransferRequest('/api/f', name: 'b.bin'), goal: TransferGoal.share);
    await settled(t);
    await Future<void>.delayed(const Duration(milliseconds: 50));
    expect(t.state, TransferState.done);
    expect(calls('saveToDownloads'), isEmpty);
    expect(t.shared, isTrue);
    expect(shareCalls, hasLength(1));
  });

  // BUG lib/core/download.dart:87 (downloadTo) — a refused download throws the raw body as its message, so the list shows
  // `{"error":"Not found"}` instead of the server's words (Api._message is not used there).
  test('a refused download fails with the server\'s message', () async {
    server.routes['/api/gone'] = (_, _) => const Reply(404, {'error': 'File not found.'});
    final t = tr.start('gone.txt', const TransferRequest('/api/gone'));
    await settled(t);
    expect(t.state, TransferState.failed);
    expect(t.error, 'File not found.');
  });

  test('a refused download fails (with the status in the error)', () async {
    server.routes['/api/gone'] = (_, _) => const Reply(404, {'error': 'File not found.'});
    final t = tr.start('gone.txt', const TransferRequest('/api/gone'));
    await settled(t);
    expect(t.state, TransferState.failed);
    expect(t.error, contains('File not found.'));
    expect(noteStates(), contains('failed'));
  });

  test('cancel while it streams: cancelled, the notification removed', () async {
    final started = Completer<void>();
    server.routes['/api/slow'] = (req, _) async {
      final res = req.response;
      res.contentLength = 100 * 1024;
      try {
        for (var i = 0; i < 100; i++) {
          res.add(Uint8List(1024));
          await res.flush();
          if (!started.isCompleted) started.complete();
          await Future<void>.delayed(const Duration(milliseconds: 30));
        }
        await res.close();
      } catch (_) {}
      return handled;
    };
    final t = tr.start('slow', const TransferRequest('/api/slow', name: 'slow.bin'));
    await started.future;
    await Future<void>.delayed(const Duration(milliseconds: 150));
    tr.cancel(t);
    await settled(t);
    expect(t.state, TransferState.cancelled);
    expect(calls('transferCancel').map((c) => (c.arguments as Map)['id']), contains(t.id));
  });

  test('retry: a new transfer of the same request replaces the failed one', () async {
    server.routes['/api/r'] = (_, _) => const Reply(500, {'error': 'boom'});
    final t = tr.start('r.txt', const TransferRequest('/api/r', name: 'r.txt'), goal: TransferGoal.share, folder: 'Neximus/x');
    await settled(t);
    expect(t.state, TransferState.failed);
    server.routes['/api/r'] = (_, _) => Reply(200, Uint8List.fromList([9]));
    tr.retry(t);
    expect(tr.items, isNot(contains(t)));
    final again = tr.items.first;
    expect(again.id, greaterThan(t.id));
    expect((again.title, again.goal, again.folder, again.request.path), ('r.txt', TransferGoal.share, 'Neximus/x', '/api/r'));
    await settled(again);
    expect(again.state, TransferState.done);
  });

  test('clearFinished keeps the running ones; progressText', () async {
    server.routes['/api/hang'] = (req, _) async {
      await Future<void>.delayed(const Duration(seconds: 1));
      return {'late': true};
    };
    final api = AppState.instance.api;
    AppState.instance.api = null;
    final failed = tr.start('x', const TransferRequest('/api/x'));
    AppState.instance.api = api;
    final running = tr.start('hang', const TransferRequest('/api/hang'));
    tr.clearFinished();
    expect(tr.items, [running]);
    expect(tr.items, isNot(contains(failed)));
    running
      ..got = 1536
      ..total = 0;
    expect(Transfers.progressText(running), '1.5 KB');
    running.total = 10 * 1024 * 1024;
    expect(Transfers.progressText(running), '1.5 KB of 10 MB');
    await settled(running);
  });
}
