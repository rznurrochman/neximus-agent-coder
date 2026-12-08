// The offline mode's wiring: which server's data is used (`attach`, from AppState when the paired server changes),
// what happens when the server goes away (the live lists are saved at once) and when it is back (the live events
// reconnect, the changes made offline are synced, the Vault's copy is renewed), and the last value of each list of
// /ws/events, kept so the menus fed by them show it offline and at a start without the server.
import 'dart:async';

import '../core/app_state.dart';
import 'cache_store.dart';
import 'notes_offline.dart';
import 'offline.dart';
import 'sync.dart';
import 'vault_offline.dart';

class OfflineMode {
  static bool _hooked = false;
  static Future<void> _ready = Future.value();

  /// Resolves when the stores of the paired server are loaded.
  static Future<void> get ready => _ready;

  /// The paired server changed (or there is none any more).
  static Future<void> attach(Server? s) {
    _hook();
    Offline.instance.attach(s?.url, s?.token ?? '');
    // (a start without the server: found out within seconds, not after a connection's timeout of 15 s)
    if (s != null) unawaited(Offline.instance.probe(timeout: const Duration(seconds: 6)));
    _ready = () async {
      await OfflineCache.instance.open(s == null ? null : OfflineCache.serverKey(s.url, s.deviceId));
      await NotesOffline.instance.load();
      await VaultOffline.instance.load();
      await OfflineSync.instance.load();
      await OfflineEvents.restore();
    }();
    // (changes left from an earlier run go as soon as the server answers; the Vault's copy is renewed now and then)
    unawaited(_ready.then((_) async {
      if (s == null) return;
      await OfflineSync.instance.run();
      await VaultOffline.instance.refresh();
    }).catchError((_) {}));
    return _ready;
  }

  /// The phone was unpaired: everything kept offline goes.
  static Future<void> forget() async {
    await _ready.catchError((_) {});
    OfflineEvents.clear();
    await NotesOffline.instance.forget();
    await VaultOffline.instance.forget();
    OfflineSync.instance.clearConflicts();
    await OfflineCache.instance.wipe();
  }

  static void _hook() {
    if (_hooked) return;
    _hooked = true;
    Events.onValue = OfflineEvents.remember;
    // (the Vault's copy is unlocked for one visit of its menu while offline, never across a change of state)
    Offline.instance.onOffline.add(() {
      VaultOffline.instance.unlocked = false;
      flush();
    });
    Offline.instance.onBackOnline.add(() async {
      VaultOffline.instance.unlocked = false;
      AppState.instance.events.restart();
      await OfflineSync.instance.run();
      await VaultOffline.instance.refresh();
    });
  }

  /// The app goes to the background: what is in memory is written now.
  static void flush() {
    OfflineEvents.flush();
    unawaited(OfflineCache.instance.flush());
  }
}

/// The last value of each list of /ws/events (`events.bin`): written at most every 30 s while they change, at once
/// when the server goes away or the app goes to the background; read back at the start.
class OfflineEvents {
  static final _file = OfflineFile('events.bin');
  static final Map<String, dynamic> _values = {};
  static final Map<String, int> _at = {};
  static bool _dirty = false;
  static int _written = 0;
  static const _every = 30000;

  /// When the kept value of [kind] was received (null: none kept).
  static DateTime? timeOf(String kind) => _at[kind] == null ? null : DateTime.fromMillisecondsSinceEpoch(_at[kind]!);

  /// A list arrived from the server.
  static void remember(String kind, dynamic value) {
    if (Offline.instance.url == null) return;
    final now = DateTime.now().millisecondsSinceEpoch;
    _values[kind] = value;
    _at[kind] = now;
    _dirty = true;
    if (now - _written >= _every) flush();
    if (kind == 'notes') NotesOffline.instance.observeList(value);
  }

  static void flush() {
    if (!_dirty || Offline.instance.url == null) return;
    _dirty = false;
    _written = DateTime.now().millisecondsSinceEpoch;
    unawaited(_file.write({'values': _values, 'at': _at}));
  }

  static Future<void> settle() => _file.settle();

  static void clear() {
    _values.clear();
    _at.clear();
    _dirty = false;
  }

  /// Puts the kept lists in AppState's events (a list the server already sent stays).
  static Future<void> restore() async {
    clear();
    final v = await _file.read();
    if (v is! Map) return;
    final values = v['values'], at = v['at'];
    if (values is! Map) return;
    for (final e in values.entries) {
      final kind = '${e.key}';
      _values[kind] = e.value;
      final t = at is Map ? at[kind] : null;
      if (t is num) _at[kind] = t.toInt();
      AppState.instance.events.restore(kind, e.value);
    }
  }

  /// When the oldest kept list was received (what the menus show offline is from then on).
  static DateTime? get oldest {
    if (_at.isEmpty) return null;
    return DateTime.fromMillisecondsSinceEpoch(_at.values.reduce((a, b) => a < b ? a : b));
  }
}
