// Small pieces shared by the offline mode's parts: the errors of a call the phone cannot answer, ids and times.
import 'dart:math';

import '../core/api.dart';

/// A change the phone cannot make while the server is away (everything but Notes and the Vault).
ApiError readOnly() => ApiError('Offline: read-only until the server is back', status: 0);

/// A view the phone has not kept (it was never opened while the server could be reached).
ApiError notSaved() => ApiError('Offline: the server cannot be reached, and this was not kept on the phone.', status: 0);

/// An id for something made on the phone, replaced by the server's when it is synced.
String localId() {
  final r = Random.secure();
  return 'local-${DateTime.now().millisecondsSinceEpoch.toRadixString(36)}${List.generate(6, (_) => r.nextInt(36).toRadixString(36)).join()}';
}

bool isLocalId(String id) => id.startsWith('local-');

/// Now, as the server writes times (ISO 8601, UTC).
String nowIso() => DateTime.now().toUtc().toIso8601String();

String _two(int n) => n.toString().padLeft(2, '0');

/// "2026-12-06 10:42" (local time).
String stampOf(DateTime t) {
  final d = t.toLocal();
  return '${d.year}-${_two(d.month)}-${_two(d.day)} ${_two(d.hour)}:${_two(d.minute)}';
}

/// "10:42" today, "Dec 5, 10:42" another day.
String shortTime(DateTime t) {
  final d = t.toLocal();
  final now = DateTime.now();
  final hm = '${_two(d.hour)}:${_two(d.minute)}';
  if (d.year == now.year && d.month == now.month && d.day == now.day) return hm;
  const months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
  return '${months[d.month - 1]} ${d.day}, $hm';
}

/// The name of the phone's version kept beside the server's after a conflict: "Plan (from phone, 2026-12-06 10:42)".
String fromPhoneName(String name, DateTime at) => '${name.trim().isEmpty ? 'Untitled' : name.trim()} (from phone, ${stampOf(at)})';

Map<String, dynamic> mapOf(Object? v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
List<Map<String, dynamic>> mapsOf(Object? v) => v is List ? [for (final e in v) if (e is Map) e.cast<String, dynamic>()] : <Map<String, dynamic>>[];
String strOf(Object? v) => v == null ? '' : '$v';
