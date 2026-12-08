// The phone's answers while the paired server is offline, in this order: the offline Notes and Vault (they can be
// changed offline), the parts of lib/offline that answer live (LocalRoutes.http: the phone's own SSH connections),
// then the last answer kept of a GET (lib/offline/cache_store.dart). Anything else fails as offline: a GET never
// opened before, or a change ("Offline: read-only until the server is back").
//
// lib/core/api.dart and lib/features/services/linux_api.dart (`rawCall`) ask here when the server is offline, and
// tell `observe` every answer the server gave, so the phone keeps them.
import 'dart:async';

import '../core/api.dart';
import '../core/offline_hooks.dart';
import 'cache_store.dart';
import 'common.dart';
import 'notes_offline.dart';
import 'offline.dart';
import 'offline_mode.dart';
import 'vault_offline.dart';

class OfflineApi {
  /// A zone value: the calls under it must reach the server (the sync of the queued changes), never the phone.
  static const direct = #neximusDirect;
  static bool get isDirect => Zone.current[direct] == true;
  static Future<T> runDirect<T>(Future<T> Function() f) => runZoned(f, zoneValues: {direct: true});

  /// The phone's answer to a call (null: none).
  static Future<LocalAnswer?> local(String method, String path, Map<String, dynamic>? query, Object? body) async {
    await OfflineMode.ready;
    final mine = await NotesOffline.instance.answer(method, path, query, body) ?? await VaultOffline.instance.answer(method, path, query, body);
    if (mine != null) return mine;
    final h = LocalRoutes.http;
    if (h != null) {
      try {
        final a = await h(method, path, query, body);
        if (a != null) return a;
      } on ApiError {
        rethrow;
      } catch (e) {
        throw ApiError('$e', status: 500);
      }
    }
    if (method == 'GET' && cacheable(path)) {
      final c = await OfflineCache.instance.get(OfflineCache.keyOf(path, query));
      if (c != null) return LocalAnswer(200, c.data);
    }
    return null;
  }

  /// The phone's answer as Api gives it: the data, or an ApiError (a status ≥ 400 with its data; 0 when the phone
  /// has no answer).
  static Future<dynamic> answer(String method, String path, Map<String, dynamic>? query, Object? body) async {
    final a = await local(method, path, query, body);
    if (a == null) throw method == 'GET' ? notSaved() : readOnly();
    if (a.ok) return a.data;
    throw errorOf(a);
  }

  static ApiError errorOf(LocalAnswer a) {
    final d = a.data;
    String msg;
    if (d is Map && d['error'] != null) {
      msg = '${d['error']}';
    } else if (d is Map && d['message'] != null) {
      msg = '${d['message']}';
    } else if (d is String && d.trim().isNotEmpty) {
      msg = d.trim();
    } else {
      msg = 'The phone answered ${a.status}';
    }
    return ApiError(msg, status: a.status, data: d);
  }

  /// The GETs whose answers are kept by the generic cache: not the Vault (its own encrypted store, opened with the
  /// fingerprint), not Notes (their own store), not the offline calls themselves.
  static bool cacheable(String path) =>
      path.startsWith('/api/') && !path.startsWith('/api/vault') && !path.startsWith('/api/offline/') && !NotesOffline.handles(path);

  /// The server answered a call of the paired server (success, decoded JSON): kept for offline.
  static void observe(String method, String path, Map<String, dynamic>? query, Object? body, dynamic result) {
    if (Offline.instance.url == null) return;
    unawaited(OfflineMode.ready.then((_) {
      if (method == 'GET' && cacheable(path)) unawaited(OfflineCache.instance.put(OfflineCache.keyOf(path, query), result));
      NotesOffline.instance.observe(method, path, query, result);
      VaultOffline.instance.observe(method, path, result);
    }));
  }

  // ---------------------------------------------------------------- agent terminals

  /// The terminal sockets whose last output is kept (the agents' CLIs and their shells).
  static const termPaths = {'/ws/term', '/ws/shell'};

  /// The cache key of a terminal's output (null: not one that is kept).
  static String? termKey(String path, Map<String, dynamic>? query) =>
      termPaths.contains(path) && '${query?['id'] ?? ''}'.isNotEmpty ? 'term:$path?id=${query!['id']}' : null;
}
