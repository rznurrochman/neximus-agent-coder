// Notes offline (lib/offline/notes_offline.dart): online, the list and every note's text are kept on the phone; offline
// the Notes calls are answered there (list, text, search, add, change, delete, pin) and the changes wait; back online
// they are synced: a change of a note the server changed meanwhile keeps both, a delete of a changed note is not
// done, and the user gets the conflicts.
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:neximus/core/api.dart';
import 'package:neximus/core/app_state.dart';
import 'package:neximus/offline/cache_store.dart';
import 'package:neximus/offline/notes_offline.dart';
import 'package:neximus/offline/offline.dart';
import 'package:neximus/offline/sync.dart';

import '../support/fake_server.dart';
import '../support/fixtures.dart';
import '../support/harness.dart';
import 'support.dart';

/// The server's notes (src/server/api_workspace/notes.rs, in short): PUT refuses a stale baseUpdatedAt with 409.
class NotesServer {
  final Map<String, Map<String, dynamic>> notes = {};
  var _clock = 0;
  String tick() => '2026-12-06T10:00:${(_clock++).toString().padLeft(2, '0')}.000Z';

  void add(String id, String title, String body, {bool locked = false}) {
    final at = tick();
    notes[id] = {'id': id, 'agentId': '', 'title': title, 'body': body, 'tags': <String>[], 'pinned': false, 'locked': locked, 'attachments': [], 'createdAt': at, 'updatedAt': at};
  }

  Map<String, dynamic> summary(Map<String, dynamic> n) => {...n, 'body': null, 'excerpt': n['locked'] == true ? '' : n['body']}..remove('body');
  Map<String, dynamic> view(Map<String, dynamic> n, bool unlock) => {...n, 'body': n['locked'] == true && !unlock ? '' : n['body'], 'sealed': n['locked'] == true && !unlock};

  void install(FakeServer s) {
    s.routes['GET /api/notes'] = (_, _) => [for (final n in notes.values) summary(n)];
    s.routes['POST /api/notes'] = (_, body) {
      final b = jsonDecode(body) as Map;
      final id = 'srv${notes.length + 1}';
      add(id, '${b['title']}', '${b['body'] ?? ''}');
      notes[id]!['agentId'] = b['agentId'] ?? '';
      notes[id]!['tags'] = b['tags'] ?? [];
      return Reply(201, view(notes[id]!, true));
    };
    s.pattern(r'(GET|PUT|DELETE) /api/notes/[^/]+', (req, body) {
      final id = Uri.decodeComponent(req.uri.pathSegments.last);
      final n = notes[id];
      if (n == null) return const Reply(404, {'error': 'Note not found.'});
      switch (req.method) {
        case 'GET':
          return view(n, req.uri.queryParameters['unlock'] == '1');
        case 'DELETE':
          notes.remove(id);
          return const Reply(204, '');
      }
      final b = (jsonDecode(body) as Map).cast<String, dynamic>();
      if (b['baseUpdatedAt'] != null && b['baseUpdatedAt'] != n['updatedAt']) return const Reply(409, {'error': 'This note was changed somewhere else in the meantime.'});
      for (final k in ['title', 'body', 'tags', 'pinned']) {
        if (b.containsKey(k)) n[k] = b[k];
      }
      n['updatedAt'] = tick();
      return view(n, true);
    });
  }
}

void main() {
  late FakeServer server;
  late NotesServer notes;
  Api api() => AppState.instance.api!;

  setUpAll(() async {
    await mockPlatform();
    server = await FakeServer.start();
  });
  tearDownAll(() => server.close());

  setUp(() async {
    server.routes.clear();
    server.patterns.clear();
    server.json('GET /api/meta', meta);
    notes = NotesServer()
      ..add('n1', 'Plan', '# Plan\n- [ ] one')
      ..add('n2', 'Ideas', 'first idea')
      ..add('n3', 'Old', 'to delete')
      ..add('n4', 'Keys', 'LOCKED-TEXT', locked: true);
    notes.install(server);
    await pairOffline(server);
  });
  tearDown(unpairOffline);

  /// Online: the list is loaded (as the Notes menu does), the texts are fetched in the background.
  Future<void> keepAll() async {
    await api().get('/api/notes');
    await until(() => ['n1', 'n2', 'n3'].every((id) => NotesOffline.instance.views[id]?['body'] != null));
  }

  Future<void> goOffline() async {
    await server.down();
    await api().get('/api/notes');
    expect(Offline.instance.offline, isTrue);
  }

  test('kept online; offline the list, the text, search; a locked note stays sealed', () async {
    await keepAll();
    // (a locked note's text is never fetched)
    expect(server.log.any((l) => l.contains('/api/notes/n4')), isFalse);
    await goOffline();
    final list = await api().get('/api/notes') as List;
    expect(list.map((n) => n['id']), containsAll(['n1', 'n2', 'n3', 'n4']));
    final n1 = await api().get('/api/notes/n1', query: {'unlock': '1'}) as Map;
    expect(n1['body'], '# Plan\n- [ ] one');
    final hits = await api().get('/api/notes/search', query: {'q': 'idea'}) as List;
    expect(hits.single['id'], 'n2');
    final n4 = await api().get('/api/notes/n4') as Map;
    expect((n4['sealed'], n4['body']), (true, ''));
    expect((await fails(api().get('/api/notes/n4', query: {'unlock': '1'}))).message, contains('locked note'));
    // other Notes changes: read-only
    expect((await fails(api().post('/api/notes/n1/versions'))).message, 'Offline: read-only until the server is back');
    // the file holding them is encrypted
    await NotesOffline.instance.settle();
    final f = File('${OfflineCache.instance.dir!.path}/notes.bin');
    expect(f.existsSync(), isTrue);
    expect(latin1.decode(f.readAsBytesSync()).contains('first idea'), isFalse);
  });

  test('offline add / change / delete wait, then sync; a note changed on the server meanwhile keeps both', () async {
    await keepAll();
    final base2 = NotesOffline.instance.views['n2']!['updatedAt'];
    await goOffline();

    // changes on the phone (the editor sends baseUpdatedAt; the list's pin; a new note; a delete)
    final n1 = await api().get('/api/notes/n1') as Map;
    final saved = await api().put('/api/notes/n1', {'title': 'Plan', 'body': '# Plan\n- [x] one\n- [ ] two', 'baseUpdatedAt': n1['updatedAt']}) as Map;
    expect(saved['body'], contains('two'));
    // a second save on top of the first (the editor's base is the phone's last answer)
    await api().put('/api/notes/n1', {'title': 'Plan', 'body': '# Plan\n- [x] one\n- [x] two', 'baseUpdatedAt': saved['updatedAt']});
    // a stale base is refused as the server does
    expect((await fails(api().put('/api/notes/n1', {'body': 'x', 'baseUpdatedAt': 'old'}))).status, 409);
    await api().put('/api/notes/n2', {'title': 'Ideas', 'body': 'phone idea', 'baseUpdatedAt': base2});
    final made = await api().post('/api/notes', {'agentId': '', 'title': 'Phone note', 'body': 'written offline', 'tags': ['mobile']}) as Map;
    expect(made['id'], startsWith('local-'));
    await api().delete('/api/notes/n3');
    await api().put('/api/notes/${made['id']}', {'pinned': true});
    expect(OfflineSync.instance.pending, 4);

    final list = await api().get('/api/notes') as List;
    expect(list.map((n) => n['title']), containsAll(['Plan', 'Ideas', 'Phone note']));
    expect(list.any((n) => n['id'] == 'n3'), isFalse);
    expect(list.firstWhere((n) => n['id'] == 'n1')['checklist'], {'open': 0, 'done': 2});
    // the Notes menu's live list follows
    expect((AppState.instance.events['notes'] as List).any((n) => n['title'] == 'Phone note'), isTrue);

    // meanwhile on the server: n2 is changed elsewhere
    notes.notes['n2']!['body'] = 'server idea';
    notes.notes['n2']!['updatedAt'] = notes.tick();

    await server.up();
    expect(await Offline.instance.probe(), isTrue);
    await until(() => !OfflineSync.instance.running && OfflineSync.instance.pending == 0);
    await until(() => OfflineSync.instance.lastRun.value != null);

    final s = notes.notes;
    expect(s['n1']!['body'], '# Plan\n- [x] one\n- [x] two');
    expect(s.containsKey('n3'), isFalse);
    expect(s['n2']!['body'], 'server idea');
    final copy = s.values.firstWhere((n) => '${n['title']}'.startsWith('Ideas (from phone, '));
    expect(copy['body'], 'phone idea');
    final phone = s.values.firstWhere((n) => n['title'] == 'Phone note');
    expect((phone['body'], phone['pinned']), ('written offline', true));
    expect(phone['tags'], ['mobile']);
    final c = OfflineSync.instance.conflicts.single;
    expect((c['kind'], c['name']), ('note', 'Ideas'));
    expect('${c['copy']}', startsWith('Ideas (from phone, '));
    expect(OfflineSync.instance.lastRun.value, (synced: 4, conflicts: 1));
    // the conflicts are kept with the pairing, until cleared
    OfflineSync.instance.clearConflicts();
    expect(OfflineSync.instance.conflicts, isEmpty);
  });

  test('a delete of a note changed on the server meanwhile is not done', () async {
    await keepAll();
    await goOffline();
    await api().delete('/api/notes/n3');
    notes.notes['n3']!['body'] = 'changed elsewhere';
    notes.notes['n3']!['updatedAt'] = notes.tick();
    await server.up();
    await Offline.instance.probe();
    await until(() => !OfflineSync.instance.running && OfflineSync.instance.pending == 0);
    expect(notes.notes.containsKey('n3'), isTrue);
    expect(OfflineSync.instance.conflicts.first['reason'], contains('not deleted'));
  });

  test('the sync stops when the server goes away again, and the rest waits', () async {
    await keepAll();
    await goOffline();
    await api().put('/api/notes/n1', {'body': 'A'});
    await api().put('/api/notes/n2', {'body': 'B'});
    // the server answers the probe, then is gone before the sync
    expect(OfflineSync.instance.pending, 2);
    await OfflineSync.instance.run();
    expect(OfflineSync.instance.pending, 2, reason: 'offline: nothing sent');
  });
}
