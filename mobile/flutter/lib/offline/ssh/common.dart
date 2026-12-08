// What the phone's own SSH answers share (offline mode, lib/offline/ssh): the errors the server's handlers answer
// (src/server/api_system.rs `Fail`, src/server/api_remote.rs `fail_with`), the output of a command, shell quoting,
// dates as JavaScript writes them, and the small text parsers of src/linux and src/netops.
import 'dart:convert';

import '../../core/offline_hooks.dart';

/// A failed call as the pages expect it: `{error}` with a status, plus the fields they act on (`needsSudo`,
/// `hostKey`, `needsPassword`, `output`).
class Fail implements Exception {
  Fail(this.status, this.message, [this.extra = const {}]);
  final int status;
  final String message;
  final Map<String, dynamic> extra;

  static Fail bad(String m) => Fail(400, m);
  static Fail notFound(String m) => Fail(404, m);
  static Fail conflict(String m) => Fail(409, m);
  /// root is needed and sudo wants the password: the page asks for it and sends the call again
  static Fail sudo(String m) => Fail(403, m, {'needsSudo': true});
  /// what the phone cannot do by itself (the server's own files, its history, ...)
  static Fail offline(String what) => Fail(503, 'Not available offline: $what');
  /// a plain message: "Not connected…" is a conflict (409), as the server's `Fail::msg`
  static Fail msg(String m) => m.startsWith('Not connected') ? conflict(m) : bad(m);

  LocalAnswer get answer => LocalAnswer(status, {'error': message, ...extra});
  @override
  String toString() => message;
}

/// sudo wants a password the phone does not have (or the one it had stopped working): ask, then try again.
class NeedsSudo implements Exception {
  NeedsSudo(this.message);
  final String message;
  @override
  String toString() => message;
}

/// An error of a command or a check, with its message (the server's `host::Error::Msg`).
class HostError implements Exception {
  HostError(this.message);
  final String message;
  @override
  String toString() => message;
}

/// What a command printed and how it ended.
class ExecOut {
  const ExecOut(this.code, this.stdout, [this.stderr = '']);
  final int code;
  final String stdout, stderr;
}

LocalAnswer okJson(dynamic data) => LocalAnswer(200, data);
LocalAnswer created(dynamic data) => LocalAnswer(201, data);
const LocalAnswer noContent = LocalAnswer(204, null);

/// Single-quotes a text for sh.
String shq(String s) => "'${s.replaceAll("'", r"'\''")}'";

String b64(String text) => base64.encode(utf8.encode(text));

/// Writes text to a file without a temp file: the content travels inside the command (src/linux/mod.rs).
String writeFileCmd(String file, String text) => 'printf %s ${shq(b64(text))} | base64 -d > $file';

int nowMs() => DateTime.now().millisecondsSinceEpoch;

/// (year, month 1-12, day 1-31) of a day count since 1970-01-01.
(int, int, int) civil(int days) {
  final z = days + 719468;
  final era = (z >= 0 ? z : z - 146096) ~/ 146097;
  final doe = z - era * 146097;
  final yoe = (doe - doe ~/ 1460 + doe ~/ 36524 - doe ~/ 146096) ~/ 365;
  final y = yoe + era * 400;
  final doy = doe - (365 * yoe + yoe ~/ 4 - yoe ~/ 100);
  final mp = (5 * doy + 2) ~/ 153;
  final d = doy - (153 * mp + 2) ~/ 5 + 1;
  final m = mp < 10 ? mp + 3 : mp - 9;
  return (m <= 2 ? y + 1 : y, m, d);
}

/// 0 = Sunday.
int weekday(int days) => (days + 4) % 7;

int floorDiv(int a, int b) => (a / b).floor();

/// A moment (ms since 1970, UTC) as JavaScript's toISOString writes it.
String iso(int ms) {
  final days = floorDiv(ms, 86400000);
  final rest = ms - days * 86400000;
  final (y, m, d) = civil(days);
  String two(int n) => n.toString().padLeft(2, '0');
  return '${y.toString().padLeft(4, '0')}-${two(m)}-${two(d)}T${two(rest ~/ 3600000)}:${two(rest ~/ 60000 % 60)}:${two(rest ~/ 1000 % 60)}.${(rest % 1000).toString().padLeft(3, '0')}Z';
}

/// "+0700" -> 420.
int parseTz(String s) {
  final t = s.trim();
  if (!RegExp(r'^[+-]\d{4}$').hasMatch(t)) return 0;
  final v = int.parse(t.substring(1, 3)) * 60 + int.parse(t.substring(3, 5));
  return t.startsWith('-') ? -v : v;
}

/// `key=value` lines (the last value of a key wins).
Map<String, String> kvLines(String text) {
  final out = <String, String>{};
  for (final raw in text.split('\n')) {
    final l = raw.trim();
    final i = l.indexOf('=');
    if (i <= 0) continue;
    final k = l.substring(0, i);
    if (!RegExp(r'^[A-Za-z0-9_]+$').hasMatch(k)) continue;
    out[k] = l.substring(i + 1);
  }
  return out;
}

/// `key=value` lines where a key given twice keeps both values, one per line (src/netops/mod.rs `kv`).
Map<String, String> kvMulti(String text) {
  final out = <String, String>{};
  for (final raw in text.split('\n')) {
    final l = raw.trim();
    final i = l.indexOf('=');
    if (i <= 0) continue;
    final k = l.substring(0, i);
    if (!RegExp(r'^[A-Za-z0-9_]+$').hasMatch(k)) continue;
    out[k] = out.containsKey(k) ? '${out[k]}\n${l.substring(i + 1)}' : l.substring(i + 1);
  }
  return out;
}

/// "@@NAME@@" lines split the output into numbered parts (src/netops/mod.rs `sections`).
List<String> sections(String text) {
  final out = <StringBuffer>[StringBuffer()];
  final lines = text.split('\n');
  for (var i = 0; i < lines.length; i++) {
    final l = lines[i];
    if (l.length > 4 && l.startsWith('@@') && l.endsWith('@@') && RegExp(r'^[A-Z]+$').hasMatch(l.substring(2, l.length - 2))) {
      out.add(StringBuffer());
    } else {
      out.last.write(l);
      if (i < lines.length - 1) out.last.write('\n');
    }
  }
  return out.map((b) => b.toString()).toList();
}

/// "@@NAME@@" lines split the output into named parts (src/linux/collect.rs `split_sections`).
Map<String, String> namedSections(String text) {
  final out = <String, String>{};
  String? name;
  final lines = <String>[];
  for (final line in text.split('\n')) {
    final t = line.trim();
    if (t.length > 4 && t.startsWith('@@') && t.endsWith('@@') && RegExp(r'^[A-Z]+$').hasMatch(t.substring(2, t.length - 2))) {
      if (name != null) out[name] = lines.join('\n');
      name = t.substring(2, t.length - 2);
      lines.clear();
    } else if (name != null) {
      lines.add(line);
    }
  }
  if (name != null) out[name] = lines.join('\n');
  return out;
}

/// The last lines of an error output, as the server reports a failed script.
String tailLines(String text, int n) {
  final lines = text.trim().split('\n');
  if (text.trim().isEmpty) return '';
  return lines.sublist(lines.length > n ? lines.length - n : 0).join('\n');
}

/// A JSON body as a map (the pages send JSON objects; anything else is `{}`).
Map<String, dynamic> bodyMap(Object? body) {
  if (body is Map) return body.cast<String, dynamic>();
  if (body is String && body.trim().isNotEmpty) {
    try {
      final v = jsonDecode(body);
      if (v is Map) return v.cast<String, dynamic>();
    } catch (_) {}
  }
  if (body is List<int>) {
    try {
      final v = jsonDecode(utf8.decode(body));
      if (v is Map) return v.cast<String, dynamic>();
    } catch (_) {}
  }
  return {};
}

/// The bytes of a raw body (a text save, an upload chunk).
List<int> bodyBytes(Object? body) {
  if (body is List<int>) return body;
  if (body is String) return utf8.encode(body);
  if (body == null) return const [];
  return utf8.encode(jsonEncode(body));
}

String str(dynamic v) => v == null ? '' : '$v';

/// A whole number from JSON or text.
int? intOf(dynamic v) => v is int ? v : (v is num ? v.toInt() : int.tryParse('${v ?? ''}'.trim()));
