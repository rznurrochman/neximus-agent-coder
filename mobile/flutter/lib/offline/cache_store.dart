// What the phone keeps of the paired server's answers, to show them while the server cannot be reached: the JSON of
// GET calls (every menu's last data), the live lists of /ws/events, the last output of the agents' terminals. All of
// it encrypted (lib/offline/secure_box.dart), in one folder per server (`<support>/offline/<server key>/`), forgotten
// when the phone is unpaired.
//
// GET answers: one file each (`c/<sha1 of the key>`), an answer over 2 MB is not kept, and the whole stays under
// 50 MB (the least recently used go first). The index (keys, sizes, times) is a file of its own, written after each
// change (one write at a time, the later changes in the next one: no timers). Never the Vault (it has its own store,
// lib/offline/vault_offline.dart) nor downloads (bytes).
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';

import 'secure_box.dart';

/// A kept answer and when it was received.
class Cached {
  const Cached(this.data, this.at);
  final dynamic data;
  final DateTime at;
}

class OfflineCache {
  OfflineCache._();
  static final OfflineCache instance = OfflineCache._();

  /// an answer bigger than this is not kept
  static int maxEntry = 2 << 20;
  /// all answers together stay under this
  static int maxTotal = 50 << 20;
  /// the decoded output kept per agent terminal
  static const termKeep = 256 * 1024;

  final box = SecureBox('offline.cacheKey');
  Directory? _dir;
  /// key -> {f: file name, s: size, a: received (ms), u: last used (ms)}
  Map<String, Map<String, dynamic>> _index = {};
  Future<void>? _ready;
  // the index writer: one write at a time, a change during a write makes one more
  bool _writing = false, _dirty = false;

  /// The folder of the server being used (null: none).
  Directory? get dir => _dir;

  /// The key of the server: its address and this phone's device id.
  static String serverKey(String url, String deviceId) => sha1.convert(utf8.encode('$url|$deviceId')).toString().substring(0, 16);

  /// The key of a GET call: its path and query (sorted).
  static String keyOf(String path, Map<String, dynamic>? query) {
    if (query == null || query.isEmpty) return path;
    final keys = query.keys.toList()..sort();
    return '$path?${keys.map((k) => '$k=${query[k]}').join('&')}';
  }

  /// Opens the folder of a server ([key] null: none).
  Future<void> open(String? key) => _ready = () async {
        _late.clear();
        _index = {};
        _dir = null;
        if (key == null) return;
        final d = Directory('${(await offlineRoot()).path}${Platform.pathSeparator}$key');
        _dir = d;
        final idx = await box.readJson(File('${d.path}/index.bin'));
        if (idx is Map) {
          _index = {for (final e in idx.entries) if (e.value is Map) '${e.key}': (e.value as Map).cast<String, dynamic>()};
        }
      }();

  Future<void> get ready => _ready ?? Future.value();

  /// The size of everything kept (bytes).
  int get totalSize => _index.values.fold<int>(0, (a, e) => a + ((e['s'] as num?)?.toInt() ?? 0));
  int get count => _index.length;

  /// A call answered again within this time is written later (a polling menu writes at most this often).
  static const rewriteAfter = Duration(seconds: 30);
  // the answers held back by rewriteAfter, written by flush()
  final Map<String, (Object?, int?, DateTime)> _late = {};

  /// Keeps an answer.
  Future<void> put(String key, Object? data, {int? max}) async {
    await ready;
    final d = _dir;
    if (d == null) return;
    final prev = _index[key];
    if (prev != null && DateTime.now().millisecondsSinceEpoch - ((prev['a'] as num?) ?? 0) < rewriteAfter.inMilliseconds) {
      _late[key] = (data, max, DateTime.now());
      return;
    }
    _late.remove(key);
    await _write(d, key, data, max);
  }

  /// Writes the answers held back (the server went away, the app goes to the background).
  Future<void> flush() async {
    final d = _dir;
    if (d == null) return;
    final late = Map.of(_late);
    _late.clear();
    for (final e in late.entries) {
      await _write(d, e.key, e.value.$1, e.value.$2);
    }
  }

  Future<void> _write(Directory d, String key, Object? data, int? max) async {
    final plain = utf8.encode(jsonEncode(data));
    if (plain.length > (max ?? maxEntry)) {
      // (too big to keep: an older smaller answer of the same call would mislead)
      if (_index.remove(key) != null) {
        _dirty = true;
        unawaited(_writeIndex());
      }
      return;
    }
    final name = sha1.convert(utf8.encode(key)).toString();
    final sealed = await box.seal(plain);
    try {
      final f = File('${d.path}/c/$name');
      await f.parent.create(recursive: true);
      await f.writeAsBytes(sealed, flush: false);
    } catch (_) {
      return;
    }
    if (!identical(d, _dir)) return;
    final now = DateTime.now().millisecondsSinceEpoch;
    _index[key] = {'f': name, 's': sealed.length, 'a': now, 'u': _useTime()};
    _evict();
    _dirty = true;
    unawaited(_writeIndex());
  }

  /// A kept answer (null: none).
  Future<Cached?> get(String key) async {
    await ready;
    final late = _late[key];
    if (late != null) return Cached(jsonDecode(jsonEncode(late.$1)), late.$3);
    final d = _dir;
    final e = _index[key];
    if (d == null || e == null) return null;
    try {
      final plain = await box.open(await File('${d.path}/c/${e['f']}').readAsBytes());
      if (plain == null) return null;
      // (the use is written with the next change, not now: reading offline writes nothing)
      e['u'] = _useTime();
      _dirty = true;
      return Cached(jsonDecode(utf8.decode(plain)), DateTime.fromMillisecondsSinceEpoch((e['a'] as num).toInt()));
    } catch (_) {
      return null;
    }
  }

  /// Drops one kept answer.
  Future<void> remove(String key) async {
    await ready;
    final e = _index.remove(key);
    if (e == null || _dir == null) return;
    try {
      await File('${_dir!.path}/c/${e['f']}').delete();
    } catch (_) {}
    _dirty = true;
    unawaited(_writeIndex());
  }

  int _lastUse = 0;

  /// The time of a use, always later than the one before (two uses in the same millisecond keep their order, so the
  /// least recently used is the one evicted).
  int _useTime() {
    var t = DateTime.now().millisecondsSinceEpoch;
    for (final e in _index.values) {
      final u = (e['u'] as num?)?.toInt() ?? 0;
      if (u > _lastUse) _lastUse = u;
    }
    if (t <= _lastUse) t = _lastUse + 1;
    return _lastUse = t;
  }

  // the least recently used go first, until the whole fits
  void _evict() {
    var total = totalSize;
    if (total <= maxTotal) return;
    final order = _index.entries.toList()..sort((a, b) => ((a.value['u'] as num?) ?? 0).compareTo((b.value['u'] as num?) ?? 0));
    for (final e in order) {
      if (total <= maxTotal) break;
      _index.remove(e.key);
      total -= (e.value['s'] as num?)?.toInt() ?? 0;
      final d = _dir;
      if (d != null) File('${d.path}/c/${e.value['f']}').delete().catchError((_) => File(''));
    }
  }

  Future<void> _writeIndex() async {
    if (_writing) return;
    _writing = true;
    try {
      while (_dirty) {
        _dirty = false;
        final d = _dir;
        if (d == null) break;
        await box.writeJson(File('${d.path}/index.bin'), _index);
      }
    } catch (_) {
    } finally {
      _writing = false;
    }
  }

  /// Waits for the writes under way (tests, the app going to the background).
  Future<void> settle() async {
    while (_writing) {
      await Future<void>.delayed(const Duration(milliseconds: 5));
    }
  }

  /// Forgets everything of every server (the phone was unpaired).
  Future<void> wipe() async {
    await ready;
    _late.clear();
    _index = {};
    _dir = null;
    try {
      final root = await offlineRoot();
      if (await root.exists()) await root.delete(recursive: true);
    } catch (_) {}
  }

  /// Forgets the kept answers of this server (Settings' "Clear"); the Vault and the queued changes stay.
  Future<void> clearAnswers() async {
    await ready;
    final d = _dir;
    _index = {};
    if (d == null) return;
    try {
      final c = Directory('${d.path}/c');
      if (await c.exists()) await c.delete(recursive: true);
    } catch (_) {}
    _dirty = true;
    await _writeIndex();
  }
}

/// A small encrypted JSON file of the server's folder (the live lists, the notes, the queued changes...).
class OfflineFile {
  OfflineFile(this.name, {SecureBox? box}) : box = box ?? OfflineCache.instance.box;
  final String name;
  final SecureBox box;
  bool _writing = false;
  Object? _pending;
  bool _hasPending = false;

  File? get file {
    final d = OfflineCache.instance.dir;
    return d == null ? null : File('${d.path}/$name');
  }

  Future<dynamic> read() async {
    await OfflineCache.instance.ready;
    final f = file;
    return f == null ? null : box.readJson(f);
  }

  /// Writes [value] (the latest one wins: one write at a time).
  Future<void> write(Object? value) async {
    _pending = value;
    _hasPending = true;
    if (_writing) return;
    _writing = true;
    try {
      while (_hasPending) {
        final v = _pending;
        _hasPending = false;
        _pending = null;
        await OfflineCache.instance.ready;
        final f = file;
        if (f == null) break;
        await box.writeJson(f, v);
      }
    } catch (_) {
    } finally {
      _writing = false;
    }
  }

  Future<void> delete() async {
    _hasPending = false;
    _pending = null;
    final f = file;
    try {
      if (f != null && await f.exists()) await f.delete();
    } catch (_) {}
  }

  Future<void> settle() async {
    while (_writing) {
      await Future<void>.delayed(const Duration(milliseconds: 5));
    }
  }
}
