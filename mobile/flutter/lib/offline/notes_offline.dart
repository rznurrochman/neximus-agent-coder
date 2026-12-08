// Notes while the server cannot be reached: the list and every note's text are kept on the phone (encrypted:
// `notes.bin`), so they can be read, added, changed and deleted offline. Each change waits in a queue (one entry per
// note) and is sent when the server is back (`sync`): a change on top of a note the server changed meanwhile keeps
// both (the server's stays, the phone's is added as "<title> (from phone, <time>)"), a delete of a note changed
// meanwhile is not done. The answers have the shapes of src/server/api_workspace/notes.rs, so the Notes menu works
// as it is.
//
// While online, what the menu loads is kept (`observe`), and the notes whose text the phone does not have yet are
// fetched in the background (a locked note's text never: it opens with the server only).
import 'dart:async';

import '../core/api.dart';
import '../core/app_state.dart';
import '../core/offline_hooks.dart';
import 'cache_store.dart';
import 'common.dart';
import 'offline.dart';
import 'sync.dart';

class NotesOffline {
  NotesOffline._();
  static final NotesOffline instance = NotesOffline._();

  final _file = OfflineFile('notes.bin');
  /// the server's list (summaries), as last received
  List<Map<String, dynamic>> list = [];
  /// id -> the whole note (text included), the server's or the phone's version
  Map<String, Map<String, dynamic>> views = {};
  /// the changes waiting for the server: {op: create|update|delete, id, base, at, title, fields}
  List<Map<String, dynamic>> ops = [];
  bool _prefetching = false, _again = false;

  int get pending => ops.length;

  Future<void> load() async {
    list = [];
    views = {};
    ops = [];
    final v = mapOf(await _file.read());
    list = mapsOf(v['list']);
    views = {for (final e in mapOf(v['views']).entries) if (e.value is Map) e.key: mapOf(e.value)};
    ops = mapsOf(v['ops']);
  }

  void _save() => unawaited(_file.write({'list': list, 'views': views, 'ops': ops}));

  Future<void> settle() => _file.settle();

  Future<void> forget() async {
    list = [];
    views = {};
    ops = [];
    await _file.delete();
  }

  static final _noteRe = RegExp(r'^/api/notes/([^/]+)$');

  static String? _idOf(String path) {
    final m = _noteRe.firstMatch(path);
    if (m == null) return null;
    final id = Uri.decodeComponent(m.group(1)!);
    return (id == 'search' || id == 'bulk') ? null : id;
  }

  /// The GETs this store answers itself (the generic cache leaves them).
  static bool handles(String path) => path == '/api/notes' || path == '/api/notes/search' || _idOf(path) != null;

  // ---------------------------------------------------------------- online: keep what the server says

  /// A call of the Notes menu got its answer from the server.
  void observe(String method, String path, Map<String, dynamic>? query, dynamic result) {
    if (!path.startsWith('/api/notes')) return;
    final id = _idOf(path);
    if (method == 'GET' && path == '/api/notes' && result is List) {
      observeList(result);
    } else if (id != null && (method == 'GET' || method == 'PUT') && result is Map) {
      _keep(mapOf(result));
    } else if (method == 'POST' && path == '/api/notes' && result is Map) {
      _keep(mapOf(result));
    } else if (id != null && method == 'DELETE') {
      if (views.remove(id) != null) _save();
    }
  }

  void _keep(Map<String, dynamic> view) {
    final id = strOf(view['id']);
    if (id.isEmpty) return;
    // (a note changed on the phone keeps the phone's version until it is synced)
    if (ops.any((o) => o['id'] == id)) return;
    final v = {...view};
    if (v['locked'] == true) {
      // a locked note's text stays on the server
      v['body'] = '';
      v['sealed'] = true;
    }
    views[id] = v;
    _save();
  }

  /// The server's list of notes (GET /api/notes, or /ws/events "notes").
  void observeList(dynamic value) {
    if (value is! List) return;
    list = mapsOf(value);
    final ids = {for (final n in list) strOf(n['id'])};
    // notes deleted on the server (and not changed on the phone) go
    views.removeWhere((id, _) => !ids.contains(id) && !ops.any((o) => o['id'] == id));
    _save();
    unawaited(prefetch());
  }

  /// Fetches the notes whose text the phone does not have (or has an older one of), one after the other.
  Future<void> prefetch() async {
    if (_prefetching) {
      _again = true;
      return;
    }
    _prefetching = true;
    try {
      do {
        _again = false;
        final want = [
          for (final n in list)
            if (n['locked'] != true && strOf(views[strOf(n['id'])]?['updatedAt']) != strOf(n['updatedAt']) && !ops.any((o) => o['id'] == n['id'])) strOf(n['id'])
        ];
        for (final id in want.take(500)) {
          final api = AppState.instance.api;
          if (api == null || Offline.instance.offline) return;
          try {
            // (kept by observe, as any answer of the server)
            await api.get('/api/notes/${Uri.encodeComponent(id)}');
          } on ApiError catch (e) {
            if (e.offline) return;
          } catch (_) {
            return;
          }
        }
      } while (_again);
    } finally {
      _prefetching = false;
    }
  }

  // ---------------------------------------------------------------- offline: the phone answers

  /// The list as the phone has it: the server's, with the phone's changes.
  List<Map<String, dynamic>> overlay() {
    final changed = {for (final o in ops) strOf(o['id']): o};
    final out = <Map<String, dynamic>>[];
    for (final o in ops) {
      if (o['op'] == 'delete') continue;
      final v = views[strOf(o['id'])];
      if (v != null) out.add(summaryOf(v));
    }
    for (final n in list) {
      if (changed.containsKey(strOf(n['id']))) continue;
      out.add(n);
    }
    // (the phone's changes are the most recent)
    out.sort((a, b) {
      final ca = changed.containsKey(strOf(a['id'])), cb = changed.containsKey(strOf(b['id']));
      if (ca != cb) return ca ? -1 : 1;
      return 0;
    });
    return out;
  }

  /// A note's summary (the list's shape) from the whole note.
  static Map<String, dynamic> summaryOf(Map<String, dynamic> v) {
    final locked = v['locked'] == true;
    final body = locked ? '' : strOf(v['body']);
    var open = 0, done = 0;
    for (final l in body.split('\n')) {
      final m = _check.firstMatch(l);
      if (m == null) continue;
      if (m.group(1) == ' ') {
        open++;
      } else {
        done++;
      }
    }
    final atts = v['attachments'];
    return {
      'id': v['id'], 'agentId': v['agentId'] ?? '', 'title': v['title'], 'tags': v['tags'] ?? [], 'pinned': v['pinned'] == true, 'locked': locked,
      'excerpt': locked ? '' : excerpt(body),
      'size': body.length,
      'checklist': {'open': open, 'done': done},
      'attachments': atts is List ? atts.length : (atts is num ? atts : 0),
      'sync': mapOf(v['sync']).isEmpty ? {'file': '', 'error': '', 'conflict': false, 'at': null} : v['sync'],
      'createdAt': v['createdAt'], 'updatedAt': v['updatedAt'],
    };
  }

  static final _check = RegExp(r'^\s*(?:[-*+]|\d+[.)])\s+\[([ xX])\]\s+\S');

  /// The text without its Markdown, 160 characters (src/notes/logic.rs excerpt, roughly).
  static String excerpt(String body) {
    var s = body.replaceAll(RegExp(r'```[\s\S]*?```'), ' ');
    s = s.replaceAll(RegExp(r'!\[[^\]]*\]\([^)]*\)'), ' ');
    s = s.replaceAllMapped(RegExp(r'\[([^\]]*)\]\([^)]*\)'), (m) => m[1] ?? '');
    s = s.replaceAll(RegExp(r'^\s*(#+|[-*+]\s+\[[ xX]\]|[-*+>]|\d+[.)])\s*', multiLine: true), '');
    s = s.replaceAll(RegExp(r'[*_`~|]'), '');
    s = s.replaceAll(RegExp(r'\s+'), ' ').trim();
    return s.length > 160 ? '${s.substring(0, 160)}…' : s;
  }

  /// "#a, b c" or a list -> clean tags (src/notes/logic.rs clean_tags).
  static List<String> cleanTags(dynamic input) {
    final raw = input is List ? input.map((e) => '$e') : (input == null ? const <String>[] : '$input'.split(RegExp(r'[,\s]')));
    final out = <String>[];
    final seen = <String>{};
    for (final r in raw) {
      final t = r.trim().replaceFirst(RegExp(r'^#+'), '').trim().split(RegExp(r'\s+')).where((w) => w.isNotEmpty).join('-');
      if (t.isEmpty || !seen.add(t.toLowerCase())) continue;
      out.add(t.length > 40 ? t.substring(0, 40) : t);
    }
    return out;
  }

  static String cleanTitle(String title, String body) {
    var t = title.replaceAll(RegExp(r'\s+'), ' ').trim();
    if (t.isEmpty) {
      final first = body.split('\n').firstWhere((l) => l.trim().isNotEmpty, orElse: () => '');
      t = first.trimLeft().replaceFirst(RegExp(r'^#+'), '').replaceAll(RegExp(r'\s+'), ' ').trim();
      if (t.length > 80) t = t.substring(0, 80);
    }
    return t.isEmpty ? 'Untitled' : t;
  }

  Map<String, dynamic>? _summary(String id) {
    for (final n in list) {
      if (n['id'] == id) return n;
    }
    return null;
  }

  /// What the phone answers for a Notes call while offline (null: not a call it answers).
  Future<LocalAnswer?> answer(String method, String path, Map<String, dynamic>? query, Object? body) async {
    if (!path.startsWith('/api/notes')) return null;
    final b = mapOf(body);
    final id = _idOf(path);
    if (method == 'GET' && path == '/api/notes') return LocalAnswer(200, overlay());
    if (method == 'GET' && path == '/api/notes/search') return LocalAnswer(200, _search(strOf(query?['q'])));
    if (method == 'POST' && path == '/api/notes') return _create(b);
    if (method == 'POST' && path == '/api/notes/bulk') return _bulk(b);
    if (id == null) return null;
    switch (method) {
      case 'GET':
        final v = views[id];
        final s = _summary(id);
        if ((v ?? s)?['locked'] == true && strOf(query?['unlock']) == '1') throw ApiError('Offline: a locked note opens when the server is back.', status: 0);
        if (v == null) {
          if (s != null && s['locked'] == true) return LocalAnswer(200, {...s, 'body': '', 'sealed': true, 'attachments': [], 'file': null, 'versions': 0});
          throw notSaved();
        }
        return LocalAnswer(200, {...v});
      case 'PUT':
        return _update(id, b);
      case 'DELETE':
        return _delete(id);
    }
    return null;
  }

  List<Map<String, dynamic>> _search(String q) {
    final words = q.toLowerCase().split(RegExp(r'\s+')).where((w) => w.isNotEmpty).toList();
    if (words.isEmpty) return [];
    final out = <Map<String, dynamic>>[];
    for (final n in overlay()) {
      final id = strOf(n['id']);
      final v = views[id];
      final body = v == null || v['locked'] == true ? '' : strOf(v['body']);
      final tags = (n['tags'] is List ? n['tags'] as List : const []).map((t) => '#$t').join(' ');
      final hay = '${n['title']}\n$tags\n$body'.toLowerCase();
      if (!words.every(hay.contains)) continue;
      final line = body.split('\n').firstWhere((l) => l.toLowerCase().contains(words.first), orElse: () => strOf(n['title']));
      out.add({'id': id, 'snippet': line.length > 120 ? '${line.substring(0, 120)}…' : line});
    }
    return out;
  }

  /// Makes the phone's change of note [id] wait for the server (one entry per note).
  void _queue(String id, String op, {Iterable<String> fields = const [], String? base, String title = ''}) {
    final i = ops.indexWhere((o) => o['id'] == id);
    final now = DateTime.now().millisecondsSinceEpoch;
    if (i < 0) {
      ops.add({'op': op, 'id': id, 'base': base ?? '', 'at': now, 'title': title, 'fields': fields.toList()});
      return;
    }
    final o = ops[i];
    if (op == 'delete') {
      if (o['op'] == 'create') {
        // (made and deleted on the phone: nothing for the server)
        ops.removeAt(i);
      } else {
        ops[i] = {...o, 'op': 'delete', 'at': now, 'title': title};
      }
      return;
    }
    ops[i] = {...o, 'at': now, 'fields': {...(o['fields'] as List? ?? const []).map((e) => '$e'), ...fields}.toList()};
  }

  void _changed() {
    _save();
    AppState.instance.events.setLocal('notes', overlay());
    OfflineSync.instance.changed();
  }

  LocalAnswer _create(Map<String, dynamic> b) {
    if (b['locked'] == true) throw ApiError('Offline: a locked note can be made when the server is back.', status: 0);
    final id = localId();
    final now = nowIso();
    final body = strOf(b['body']);
    final v = <String, dynamic>{
      'id': id, 'agentId': strOf(b['agentId']), 'title': cleanTitle(strOf(b['title']), body), 'body': body,
      'tags': cleanTags(b['tags']), 'pinned': false, 'locked': false, 'attachments': [],
      'sync': {'file': '', 'error': '', 'conflict': false, 'at': null}, 'file': null, 'versions': 0, 'sealed': false,
      'createdAt': now, 'updatedAt': now,
    };
    views[id] = v;
    _queue(id, 'create', title: strOf(v['title']));
    _changed();
    return LocalAnswer(201, {...v});
  }

  LocalAnswer _update(String id, Map<String, dynamic> b) {
    final v = views[id];
    if (v == null) throw notSaved();
    if (b.containsKey('locked') || v['locked'] == true) throw ApiError('Offline: locked notes wait for the server.', status: 0);
    final base = b['baseUpdatedAt'];
    if (base != null && strOf(base).isNotEmpty && strOf(base) != strOf(v['updatedAt'])) {
      return const LocalAnswer(409, {'error': 'This note was changed somewhere else in the meantime.'});
    }
    final serverBase = strOf(v['updatedAt']);
    final fields = <String>[];
    final n = {...v};
    if (b.containsKey('body')) {
      n['body'] = strOf(b['body']).replaceAll('\r\n', '\n');
      fields.add('body');
    }
    if (b.containsKey('title')) {
      n['title'] = cleanTitle(strOf(b['title']), strOf(n['body']));
      fields.add('title');
    }
    if (b.containsKey('tags')) {
      n['tags'] = cleanTags(b['tags']);
      fields.add('tags');
    }
    if (b.containsKey('pinned')) {
      n['pinned'] = b['pinned'] == true;
      fields.add('pinned');
    }
    if (b.containsKey('agentId')) {
      n['agentId'] = strOf(b['agentId']);
      fields.add('agentId');
    }
    n['updatedAt'] = nowIso();
    views[id] = n;
    _queue(id, isLocalId(id) ? 'create' : 'update', fields: fields, base: serverBase, title: strOf(n['title']));
    _changed();
    return LocalAnswer(200, {...n});
  }

  LocalAnswer _delete(String id) {
    final v = views[id];
    final s = _summary(id);
    if (v == null && s == null) return const LocalAnswer(404, {'error': 'Note not found.'});
    final title = strOf((v ?? s)!['title']);
    final base = strOf((v ?? s)!['updatedAt']);
    views.remove(id);
    _queue(id, 'delete', base: base, title: title);
    _changed();
    return const LocalAnswer(204, null);
  }

  LocalAnswer _bulk(Map<String, dynamic> b) {
    final action = strOf(b['action']);
    final ids = (b['ids'] is List ? b['ids'] as List : const []).map((e) => '$e').toList();
    final results = <Map<String, dynamic>>[];
    for (final id in ids) {
      try {
        final a = action == 'delete' ? _delete(id) : _update(id, {'pinned': action == 'pin'});
        results.add({'id': id, 'ok': a.ok, if (!a.ok) 'error': strOf(mapOf(a.data)['error'])});
      } catch (e) {
        results.add({'id': id, 'ok': false, 'error': '$e'});
      }
    }
    return LocalAnswer(200, {'results': results});
  }

  // ---------------------------------------------------------------- back online: send the changes

  /// Sends the queued changes, in order. A change that meets a newer one on the server keeps both. Stops (keeping
  /// the rest) when the server stops answering. Returns the conflicts: {kind, name, reason, copy?, at}.
  Future<List<Map<String, dynamic>>> sync(Api api) async {
    final conflicts = <Map<String, dynamic>>[];
    while (ops.isNotEmpty) {
      final op = ops.first;
      try {
        await _syncOne(api, op, conflicts);
      } on ApiError catch (e) {
        if (e.offline) break;
        conflicts.add({'kind': 'note', 'name': strOf(op['title']), 'reason': 'Not synced: ${e.message}', 'at': DateTime.now().millisecondsSinceEpoch});
      }
      ops.remove(op);
      _save();
    }
    if (ops.isEmpty) {
      try {
        observeList(await api.get('/api/notes'));
      } catch (_) {}
    }
    return conflicts;
  }

  Future<void> _syncOne(Api api, Map<String, dynamic> op, List<Map<String, dynamic>> conflicts) async {
    final id = strOf(op['id']);
    final at = DateTime.fromMillisecondsSinceEpoch((op['at'] as num?)?.toInt() ?? 0);
    final v = views[id];
    final fields = (op['fields'] as List? ?? const []).map((e) => '$e').toSet();
    Future<Map<String, dynamic>> post(String agentId, String title, Map<String, dynamic> from) async {
      final body = {'agentId': agentId, 'title': title, 'body': strOf(from['body']), 'tags': from['tags'] ?? []};
      try {
        return mapOf(await api.post('/api/notes', body));
      } on ApiError catch (e) {
        // (its agent was deleted meanwhile: a note of its own then)
        if (agentId.isEmpty || e.offline) rethrow;
        return mapOf(await api.post('/api/notes', {...body, 'agentId': ''}));
      }
    }

    switch (op['op']) {
      case 'create':
        if (v == null) return;
        final made = await post(strOf(v['agentId']), strOf(v['title']), v);
        if (v['pinned'] == true) await api.put('/api/notes/${Uri.encodeComponent(strOf(made['id']))}', {'pinned': true});
        views.remove(id);
      case 'update':
        if (v == null) return;
        final url = '/api/notes/${Uri.encodeComponent(id)}';
        final text = fields.contains('title') || fields.contains('body');
        final changes = {for (final f in fields) f: v[f]};
        Future<void> copy(String reason) async {
          final name = fromPhoneName(strOf(v['title']), at);
          await post(strOf(v['agentId']), name, v);
          conflicts.add({'kind': 'note', 'name': strOf(v['title']), 'reason': reason, 'copy': name, 'at': DateTime.now().millisecondsSinceEpoch});
        }
        try {
          // (only the pin or the tags: no need to compare, the phone's choice wins)
          await api.put(url, {...changes, if (text && strOf(op['base']).isNotEmpty) 'baseUpdatedAt': op['base']});
        } on ApiError catch (e) {
          if (e.status == 409) {
            await copy('Changed on the server meanwhile: the server\'s version stays, the phone\'s was saved as a copy.');
          } else if (e.status == 404) {
            if (text) await copy('Deleted on the server meanwhile: the phone\'s version was saved as a copy.');
          } else {
            rethrow;
          }
        }
      case 'delete':
        if (isLocalId(id)) return;
        final url = '/api/notes/${Uri.encodeComponent(id)}';
        Map<String, dynamic> now;
        try {
          now = mapOf(await api.get(url));
        } on ApiError catch (e) {
          if (e.status == 404) return;
          rethrow;
        }
        if (strOf(op['base']).isNotEmpty && strOf(now['updatedAt']) != strOf(op['base'])) {
          conflicts.add({'kind': 'note', 'name': strOf(op['title']), 'reason': 'Changed on the server meanwhile: it was not deleted.', 'at': DateTime.now().millisecondsSinceEpoch});
          return;
        }
        try {
          await api.delete(url);
        } on ApiError catch (e) {
          if (e.status != 404) rethrow;
        }
    }
  }
}
