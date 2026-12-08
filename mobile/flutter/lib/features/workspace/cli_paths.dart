// Paths of the agent's folder in its CLI's output (Claude Code's "Write(src/app.ts)", a build's "dist/app.apk",
// "/home/me/proj/README.md:12"): tinted on the screen, and a long press on one offers Download / Share / Share as a
// link / Open. Which words are paths of the folder is asked from the server (POST files/exists: relative, absolute
// inside the folder, with a line number, quoted, `@path`) and remembered; nothing outside the folder is offered. A
// path the terminal wrapped onto the next row (a narrow phone screen) is read whole.
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:xterm/xterm.dart';

import '../../core/api.dart';
import '../../core/widgets.dart';
import 'agent_files.dart' show FileEditorPage;
import 'agent_transfer.dart';
import 'ws_data.dart';

/// A word of a line that may be a path: its text and its cells, from (y, x0) to (y2, x1) exclusive; y2 > y when the
/// terminal wrapped it onto the next rows.
class PathToken {
  const PathToken(this.text, this.y, this.x0, this.x1, {int? y2}) : y2 = y2 ?? y;
  final String text;
  final int y, x0, x1, y2;

  /// Whether the cell (x, y) is part of it.
  bool covers(int x, int row) => row >= y && row <= y2 && (row > y || x >= x0) && (row < y2 || x < x1);
}

final _word = RegExp(r'[A-Za-z0-9_@~./+\-]+');
final _fileName = RegExp(r'^[\w.@+-]*[A-Za-z_][\w.@+-]*\.[A-Za-z0-9]{1,8}$');
final _number = RegExp(r'^[\d.]+$');

/// The words of [line] (row [y] of the buffer) that look like paths: with a "/" or a file name with an extension.
List<PathToken> pathTokens(BufferLine line, int y) => _tokens([line], y);

/// The path words of the rows [from, to) of a buffer of [length] rows, a word the terminal wrapped onto the next row
/// read whole (a long path in a narrow phone terminal). Starts at the first row of the line [from] is part of.
List<PathToken> wrappedPathTokens(BufferLine Function(int y) lineAt, int length, int from, int to) {
  final out = <PathToken>[];
  var y = from.clamp(0, length);
  while (y > 0 && y < length && lineAt(y).isWrapped) {
    y--;
  }
  while (y < to && y < length) {
    final rows = [lineAt(y)];
    while (y + rows.length < length && lineAt(y + rows.length).isWrapped) {
      rows.add(lineAt(y + rows.length));
    }
    out.addAll(_tokens(rows, y));
    y += rows.length;
  }
  return out;
}

/// The path words of one logical line made of [rows] (the first is row [y]).
List<PathToken> _tokens(List<BufferLine> rows, int y) {
  final text = StringBuffer();
  // each character's (row, cell)
  final cells = <(int, int)>[];
  for (var r = 0; r < rows.length; r++) {
    final line = rows[r];
    for (var i = 0; i < line.length; i++) {
      final cp = line.getCodePoint(i);
      final ch = cp == 0 ? ' ' : String.fromCharCode(cp);
      text.write(ch);
      for (var k = 0; k < ch.length; k++) {
        cells.add((y + r, i));
      }
    }
  }
  final s = text.toString();
  final out = <PathToken>[];
  for (final m in _word.allMatches(s)) {
    var start = m.start, end = m.end;
    // (a sentence's full stop, a leading @ of a mention)
    while (end > start && s[end - 1] == '.') {
      end--;
    }
    if (start < end && s[start] == '@') start++;
    final t = s.substring(start, end);
    if (t.length < 3 || t.length > 300 || t.startsWith('//') || _number.hasMatch(t)) continue;
    if (!t.contains('/') && !_fileName.hasMatch(t)) continue;
    final (y0, x0) = cells[start];
    final (y1, x1) = cells[end - 1];
    out.add(PathToken(t, y0, x0, x1 + 1, y2: y1));
  }
  return out;
}

/// Finds and tints the paths of the agent's folder in a terminal; [at] answers a long press.
class CliPaths {
  CliPaths(this.agentId);
  final String agentId;
  /// what the server said of a word: {path, dir, size}, or null (not a path of the folder)
  final Map<String, Json?> _known = {};
  final List<TerminalHighlight> _marks = [];
  Timer? _timer;
  bool _asking = false;
  Terminal? _terminal;
  TerminalController? _controller;
  Api? _api;
  Color _color = const Color(0x3364B5F6);

  /// Output arrived: look again a moment after it settles.
  void changed(Terminal terminal, TerminalController controller, Api api, Color color) {
    _terminal = terminal;
    _controller = controller;
    _api = api;
    _color = color;
    _timer?.cancel();
    _timer = Timer(const Duration(milliseconds: 700), _scan);
  }

  void dispose() {
    _timer?.cancel();
    _clear();
  }

  void _clear() {
    for (final h in _marks) {
      h.p1.dispose();
      h.p2.dispose();
      h.dispose();
    }
    _marks.clear();
  }

  /// The words of the last screens (what can be scrolled to without going far back).
  List<PathToken> _tokens() {
    final t = _terminal;
    if (t == null) return const [];
    final lines = t.buffer.lines;
    final from = (lines.length - t.viewHeight - 200).clamp(0, lines.length);
    return wrappedPathTokens((y) => lines[y], lines.length, from, lines.length);
  }

  Future<void> _ask(Iterable<String> words) async {
    final api = _api;
    final todo = words.where((w) => !_known.containsKey(w)).toSet().take(300).toList();
    if (api == null || todo.isEmpty) return;
    try {
      final r = asMap(await api.post('/api/agents/${enc(agentId)}/files/exists', {'paths': todo}));
      final found = asMap(r['found']);
      for (final w in todo) {
        _known[w] = found[w] is Map ? asMap(found[w]) : null;
      }
    } catch (_) {
      // (the server is away: asked again with the next output)
    }
  }

  Future<void> _scan() async {
    if (_asking) return;
    _asking = true;
    try {
      var tokens = _tokens();
      await _ask(tokens.map((t) => t.text));
      final t = _terminal, c = _controller;
      if (t == null || c == null) return;
      // (the screen may have moved while the server answered)
      tokens = _tokens();
      _clear();
      for (final tok in tokens) {
        if (_known[tok.text] == null) continue;
        final lines = t.buffer.lines;
        if (tok.y2 >= lines.length) continue;
        _marks.add(c.highlight(p1: lines[tok.y].createAnchor(tok.x0), p2: lines[tok.y2].createAnchor(tok.x1), color: _color));
      }
    } finally {
      _asking = false;
    }
  }

  /// The path of the folder under the terminal's selection (a long press selects the word under it), or null.
  Future<(String, Json)?> at(Terminal terminal, TerminalController controller, Api api) async {
    final sel = controller.selection?.normalized;
    if (sel == null) return null;
    final y = sel.begin.y;
    if (y < 0 || y >= terminal.buffer.lines.length) return null;
    final x = sel.begin.x;
    final lines = terminal.buffer.lines;
    PathToken? hit;
    for (final tok in wrappedPathTokens((r) => lines[r], lines.length, y, y + 1)) {
      if (tok.covers(x, y)) hit = tok;
    }
    if (hit == null) return null;
    _api = api;
    await _ask([hit.text]);
    final info = _known[hit.text];
    return info == null ? null : (hit.text, info);
  }
}

/// The actions of a path of the CLI (a long press on it).
Future<void> pathActions(BuildContext context, String agentId, Json info) {
  final rel = str(info['path']);
  final dir = info['dir'] == true;
  final item = (rel: rel, dir: dir);
  return showActions(context, title: rel, actions: [
    if (!dir) PageAction(Icons.open_in_new, 'Open', () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => FileEditorPage(agentId: agentId, rel: rel)))),
    PageAction(Icons.download, dir ? 'Download as .zip' : 'Download${info['size'] != null ? ' (${humanBytes(intOf(info['size']))})' : ''}', () => sendItems(context, agentId, [item], Goal.save)),
    PageAction(Icons.share, dir ? 'Share as .zip' : 'Share', () => sendItems(context, agentId, [item], Goal.share)),
    PageAction(Icons.link, 'Share as a link…', () => sendItems(context, agentId, [item], Goal.link)),
    PageAction(Icons.content_copy, 'Copy path', () => copyText(context, rel)),
  ]);
}
