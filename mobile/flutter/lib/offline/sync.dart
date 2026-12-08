// The changes made offline (Notes, the Vault), sent when the server is back, and the conflicts they met: a change on
// top of something the server changed meanwhile keeps both versions (the phone's as "<name> (from phone, <time>)"),
// and the user is told (a message, and the list of conflicts behind the banner of the app's frame, kept until
// cleared).
import 'dart:async';

import 'package:flutter/foundation.dart';

import '../core/api.dart';
import '../core/app_state.dart';
import 'cache_store.dart';
import 'local_api.dart';
import 'notes_offline.dart';
import 'offline.dart';
import 'vault_offline.dart';

class OfflineSync extends ChangeNotifier {
  OfflineSync._();
  static final OfflineSync instance = OfflineSync._();

  /// the conflicts met so far, newest first: {kind: note | vault, name, reason, copy?, at (ms)} (kept in the
  /// server's offline folder: they go with the pairing)
  List<Map<String, dynamic>> conflicts = [];
  final _file = OfflineFile('conflicts.bin');
  bool running = false;
  /// the last run, for a message: {synced, conflicts}
  final ValueNotifier<({int synced, int conflicts})?> lastRun = ValueNotifier(null);

  /// The changes waiting for the server.
  int get pending => NotesOffline.instance.pending + VaultOffline.instance.pending;

  Future<void> load() async {
    final v = await _file.read();
    conflicts = v is List ? [for (final e in v) if (e is Map) e.cast<String, dynamic>()] : [];
    notifyListeners();
  }

  void clearConflicts() {
    conflicts = [];
    unawaited(_file.delete());
    notifyListeners();
  }

  /// Something changed offline (the banner counts the changes waiting).
  void changed() => notifyListeners();

  /// Sends the waiting changes (Notes first, then the Vault in one call).
  Future<void> run() async {
    final api = AppState.instance.api;
    if (running || api == null || pending == 0 || Offline.instance.offline) return;
    running = true;
    notifyListeners();
    final before = pending;
    final found = <Map<String, dynamic>>[];
    try {
      await OfflineApi.runDirect(() async {
        found.addAll(await NotesOffline.instance.sync(api));
        try {
          found.addAll(await VaultOffline.instance.sync(api));
        } on ApiError catch (e) {
          if (!e.offline) found.add({'kind': 'vault', 'name': 'Vault', 'reason': 'Not synced: ${e.message}', 'at': DateTime.now().millisecondsSinceEpoch});
        }
      });
    } catch (_) {
      // (the server went away again: what is left waits for the next time)
    }
    running = false;
    if (found.isNotEmpty) {
      conflicts = [...found.reversed, ...conflicts].take(100).toList();
      await _file.write(conflicts);
    }
    final synced = before - pending;
    if (synced > 0 || found.isNotEmpty) lastRun.value = (synced: synced, conflicts: found.length);
    notifyListeners();
  }
}
