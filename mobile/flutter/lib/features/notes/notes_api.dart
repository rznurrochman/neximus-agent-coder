// Notes: the server's calls and small helpers shared by the list, the editor and the dialogs
// (src/server/api_workspace/notes.rs; the web UI's web/js/notes.js).
import '../../core/app_state.dart';

/// `/api/notes/ID` + rest.
String noteUrl(String id, [String rest = '']) => '/api/notes/${Uri.encodeComponent(id)}$rest';

/// An attachment's file (`?download=1` is not needed: the app reads the bytes itself).
String attUrl(String noteId, String attId) => noteUrl(noteId, '/attachments/${Uri.encodeComponent(attId)}');

/// A field as text ('' when missing).
String str(Map? m, String k) {
  final v = m?[k];
  return v == null ? '' : '$v';
}

/// A list of maps from a JSON value.
List<Map<String, dynamic>> maps(Object? v) =>
    v is List ? v.whereType<Map>().map((m) => m.cast<String, dynamic>()).toList() : <Map<String, dynamic>>[];

List<String> tagsOf(Map? n) => (n?['tags'] is List) ? (n!['tags'] as List).map((e) => '$e').toList() : <String>[];

int intOf(Object? v) => v is num ? v.toInt() : int.tryParse('$v') ?? 0;

Map<String, dynamic> mapOf(Object? v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};

/// An agent runs (web ui.js isLive).
bool isLive(Map? agent) {
  final s = str(mapOf(agent?['status']), 'state');
  return s == 'running' || s == 'stopping';
}

/// The agents of the live list (/ws/events "agents").
List<Map<String, dynamic>> currentAgents() => maps(AppState.instance.events['agents']);

Map<String, dynamic>? agentById(String id) {
  if (id.isEmpty) return null;
  for (final a in currentAgents()) {
    if (str(a, 'id') == id) return a;
  }
  return null;
}

/// Why a version was kept (web notes.js REASONS).
const versionReasons = {
  'edit': 'before editing',
  'manual': 'saved by hand',
  'restore': 'before a restore',
  'pull': 'before reading the file',
  'lock': 'before locking',
};

/// "- [ ] x" / "1. [x] y" (also inside a quote): the lines that hold a checkbox, outside fenced code.
final _task = RegExp(r'^(\s*(?:>\s*)*(?:[-*+]|\d{1,9}[.)])\s+)\[[ xX]\]');
final _fence = RegExp(r'^\s{0,3}(```|~~~)');

List<int> taskLines(String text) {
  final out = <int>[];
  var inFence = false;
  final lines = text.split('\n');
  for (var i = 0; i < lines.length; i++) {
    if (_fence.hasMatch(lines[i])) {
      inFence = !inFence;
      continue;
    }
    if (!inFence && _task.hasMatch(lines[i])) out.add(i);
  }
  return out;
}

/// Ticks or unticks the checkbox of one line (web markdown.js toggleTask).
String toggleTask(String source, int line, bool done) {
  final lines = source.split('\n');
  if (line < 0 || line >= lines.length) return source;
  lines[line] = lines[line].replaceFirstMapped(_task, (m) => '${m[1]}[${done ? 'x' : ' '}]');
  return lines.join('\n');
}

/// A Markdown link to an attachment, as the web inserts it.
String attLink(Map att) => '${str(att, 'kind') == 'image' ? '!' : ''}[${str(att, 'name').replaceAll(RegExp(r'[\[\]]'), '')}](att:${str(att, 'id')})';

/// "12:34"
String hhmm(Object? iso) {
  final d = DateTime.tryParse('${iso ?? ''}')?.toLocal();
  if (d == null) return '';
  String two(int n) => n.toString().padLeft(2, '0');
  return '${two(d.hour)}:${two(d.minute)}';
}

/// "2026-12-01 12:34"
String stamp(Object? iso) {
  final d = (iso is num ? DateTime.fromMillisecondsSinceEpoch(iso > 1e12 ? iso.toInt() : (iso * 1000).toInt()) : DateTime.tryParse('${iso ?? ''}'))?.toLocal();
  if (d == null) return '${iso ?? ''}';
  String two(int n) => n.toString().padLeft(2, '0');
  return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
}
