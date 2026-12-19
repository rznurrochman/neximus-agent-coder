// A terminal of the server over a WebSocket (agents, Konsole, SSH, shells, K8s, VM consoles, Tools...), drawn by
// xterm, with a row of keys a phone keyboard lacks (Esc, Tab, Ctrl, Alt, arrows, | ~ / -).
//
// Touch: a drag scrolls (the scrollback; in a full-screen program that asked for the mouse, e.g. Claude Code, as its
// mouse wheel: `TermMouse`), a tap is a click for such a program, a long press selects the word under it and a drag
// from there extends the selection; a bar then offers Copy / Select all. Pinch changes the text size.
//
// The server's terminal sockets (src/server/ws.rs `terminal`) speak JSON: out `{t:"replay"|"out", d}`, in
// `{t:"in", d}` and `{t:"resize", cols, rows}`; close code 4404: no such terminal. `TermProtocol` can be swapped for a
// socket that speaks otherwise.
//
// Offline (lib/offline/): the socket is a `TermLink` the phone opens itself when it can (LocalRoutes.ws: its own SSH
// connections); else an agent's terminal (its CLI, its shells) shows its last output kept on the phone, read-only,
// marked "[offline — last output from <time>]". Back online, it connects again by itself.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:xterm/xterm.dart';

import '../offline/cache_store.dart';
import '../offline/common.dart';
import '../offline/local_api.dart';
import '../offline/offline.dart';
import 'api.dart';
import 'app_state.dart';
import 'offline_hooks.dart';
import 'theme.dart';
import 'widgets.dart';

/// The mouse as terminals report it. xterm 4.0.0 reports the wheel as buttons 68 / 69 (a wheel with Shift held), which
/// full-screen programs do not scroll on: a wheel is 64 (up), 65 (down), 66 / 67 (left, right).
class TermMouse implements TerminalMouseHandler {
  const TermMouse();

  @override
  String? call(TerminalMouseEvent e) {
    if (!e.button.isWheel) return defaultMouseHandler(e);
    final mode = e.state.mouseMode;
    if (mode == MouseMode.none || mode == MouseMode.clickOnly || e.buttonState == TerminalMouseButtonState.up) return null;
    final id = 64 + (e.button.id & 3);
    final x = e.position.x + 1, y = e.position.y + 1;
    switch (e.state.mouseReportMode) {
      case MouseReportMode.sgr:
        return '\x1b[<$id;$x;${y}M';
      case MouseReportMode.urxvt:
        return '\x1b[${32 + id};$x;${y}M';
      case MouseReportMode.normal:
      case MouseReportMode.utf:
        final far = e.state.mouseReportMode == MouseReportMode.normal ? 223 : 2015;
        String at(int v) => v > far ? '\x00' : String.fromCharCode(32 + v);
        return '\x1b[M${String.fromCharCode(32 + id)}${at(x)}${at(y)}';
    }
  }
}

/// The text of a selection as copied: without the blanks the screen has after each line's end.
String termCopyText(String text) => text.split('\n').map((l) => l.trimRight()).join('\n').trimRight();

/// The server's WebSocket as a TermLink (the shape LocalRoutes.ws gives too).
class WebSocketLink implements TermLink {
  WebSocketLink(this.socket);
  final WebSocket socket;
  @override
  Stream<dynamic> get stream => socket;
  @override
  void add(String message) => socket.add(message);
  @override
  Future<void> close() => socket.close();
  @override
  int? get closeCode => socket.closeCode;
}

class TermProtocol {
  const TermProtocol();
  /// what the server sent → text for the screen (null: not output)
  String? decode(dynamic msg) {
    if (msg is List<int>) return utf8.decode(msg, allowMalformed: true);
    if (msg is! String) return null;
    try {
      final v = jsonDecode(msg);
      if (v is Map && (v['t'] == 'out' || v['t'] == 'replay')) return '${v['d'] ?? ''}';
      if (v is Map && v['t'] == 'exit') return '\r\n[process exited${v['code'] != null ? ' with ${v['code']}' : ''}]\r\n';
      return null;
    } catch (_) {
      return msg;
    }
  }

  String input(String data) => jsonEncode({'t': 'in', 'd': data});
  String resize(int cols, int rows) => jsonEncode({'t': 'resize', 'cols': cols, 'rows': rows});
}

/// A terminal view connected to `path?query` of the server. Reconnects when the app comes back to the foreground.
class ServerTerminal extends StatefulWidget {
  const ServerTerminal({super.key, required this.path, this.query, this.protocol = const TermProtocol(), this.keyBar = true, this.autofocus = true, this.onExit, this.theme, this.fontSize, this.onLongPress, this.onOutput});
  final String path;
  final Map<String, dynamic>? query;
  final TermProtocol protocol;
  final bool keyBar, autofocus;
  /// the socket closed (the process ended, or the terminal does not exist: code 4404)
  final void Function(int? code)? onExit;
  /// colours of the screen (default: Neximus's dark terminal), e.g. a Konsole tab's theme
  final TerminalTheme? theme;
  /// the text size at the start (pinch changes it)
  final double? fontSize;
  /// a long press that did not move (the terminal has selected the word under it: controller.selection)
  final VoidCallback? onLongPress;
  /// output arrived (it is on the screen)
  final VoidCallback? onOutput;

  @override
  State<ServerTerminal> createState() => ServerTerminalState();
}

class ServerTerminalState extends State<ServerTerminal> {
  final terminal = Terminal(maxLines: 5000, mouseHandler: const TermMouse());
  // (the keyboard comes up once the terminal is connected, not for one that is not running)
  final _focus = FocusNode();
  // (xterm would send a tap's press at once and no release when the touch becomes a long press or a scroll: a tap is
  // sent whole from here, `_tap`)
  final controller = TerminalController(pointerInputs: const PointerInputs.none());
  final _view = GlobalKey<TerminalViewState>();
  TermLink? _socket;
  String _status = 'Connecting…';
  /// the status is the offline one (the last output shown read-only, or none)
  bool _offline = false;
  bool _hadOutput = false;
  // the output kept for offline (agents' terminals only): the last chunks, ~256 KB
  late final String? _keepKey = OfflineApi.termKey(widget.path, widget.query);
  final List<String> _kept = [];
  int _keptLen = 0;
  bool _keptDirty = false;
  int _keptSaved = 0;
  bool _ctrl = false, _alt = false;
  bool _wasForeground = true;
  double _fontSize = 13;
  // the touch that is down: where, when, its pointer, what was selected then
  (Offset, DateTime, int, BufferRange?)? _press;
  // a long press that then moved: the word it selected (the drag extends the selection from it)
  BufferRange? _dragFrom;

  @override
  void initState() {
    super.initState();
    if (widget.fontSize != null) _fontSize = widget.fontSize!;
    terminal.onOutput = _send;
    terminal.onResize = (w, h, pw, ph) => _socket?.add(widget.protocol.resize(w, h));
    AppState.instance.addListener(_lifecycle);
    Offline.instance.addListener(_onOffline);
    _connect();
  }

  void _lifecycle() {
    final fg = AppState.instance.foreground;
    if (fg && !_wasForeground && _socket == null) _connect();
    if (!fg) _saveKept();
    _wasForeground = fg;
  }

  /// Back online: a terminal showing its offline output connects again (the server replays the screen).
  void _onOffline() {
    final api = AppState.instance.api;
    if (api == null) return;
    if (Offline.instance.isOffline(api.baseUrl)) {
      _saveKept();
    } else if (_offline && _socket == null && mounted) {
      terminal.write('\x1b[3J\x1b[2J\x1b[H');
      _hadOutput = false;
      _connect();
    }
  }

  @override
  void dispose() {
    AppState.instance.removeListener(_lifecycle);
    Offline.instance.removeListener(_onOffline);
    _saveKept();
    _socket?.close();
    _focus.dispose();
    super.dispose();
  }

  /// Output of the server, kept (the last ~256 KB) for when it is offline; written at most every 10 s.
  void _keep(String text) {
    if (_keepKey == null) return;
    _kept.add(text);
    _keptLen += text.length;
    const keep = OfflineCache.termKeep;
    if (_keptLen > keep + keep ~/ 4) {
      var all = _kept.join();
      all = all.substring(all.length - keep);
      // (from a line's start, not inside an escape sequence)
      final nl = all.indexOf('\n');
      if (nl >= 0 && nl < 4096) all = all.substring(nl + 1);
      _kept
        ..clear()
        ..add(all);
      _keptLen = all.length;
    }
    _keptDirty = true;
    final now = DateTime.now().millisecondsSinceEpoch;
    if (now - _keptSaved >= 10000) _saveKept();
  }

  void _saveKept() {
    final key = _keepKey;
    if (key == null || !_keptDirty) return;
    _keptDirty = false;
    _keptSaved = DateTime.now().millisecondsSinceEpoch;
    unawaited(OfflineCache.instance.put(key, {'out': _kept.join()}));
  }

  /// Offline and no live terminal on the phone: the last output kept, read-only.
  Future<void> _showKept() async {
    final key = _keepKey;
    final c = key == null ? null : await OfflineCache.instance.get(key);
    if (!mounted) return;
    final out = c == null ? '' : '${(c.data is Map ? c.data['out'] : null) ?? ''}';
    setState(() {
      _offline = true;
      if (out.isNotEmpty) {
        if (!_hadOutput) terminal.write(out);
        terminal.write('\r\n\x1b[33m[offline — last output from ${shortTime(c!.at)}]\x1b[0m\r\n');
        _hadOutput = true;
        _status = 'Offline · last output from ${shortTime(c.at)}';
      } else {
        _status = 'Offline: the server cannot be reached';
      }
    });
  }

  /// Asks the server again (back online, the terminal connects by itself); else tries the phone's own link again.
  Future<void> _retry() async {
    if (!await Offline.instance.probe() && mounted) _connect();
  }

  Future<TermLink?> _localLink() async {
    final open = LocalRoutes.ws;
    return open == null ? null : open(widget.path, widget.query);
  }

  /// Sends text as typed (the key bar's Ctrl / Alt apply to the next key).
  void _send(String data) {
    var d = data;
    if (_ctrl && d.length == 1) {
      final c = d.toUpperCase().codeUnitAt(0);
      if (c >= 64 && c <= 95) d = String.fromCharCode(c - 64);
      setState(() => _ctrl = false);
    }
    if (_alt) {
      d = '\x1b$d';
      setState(() => _alt = false);
    }
    _socket?.add(widget.protocol.input(d));
  }

  /// Types text into the terminal (e.g. a command from a button).
  void type(String text) => _socket?.add(widget.protocol.input(text));

  /// The selected text (null: none).
  String? get selectionText {
    final sel = controller.selection;
    if (sel == null) return null;
    final t = termCopyText(terminal.buffer.getText(sel));
    return t.isEmpty ? null : t;
  }

  /// Copies the selection (and unselects); false: nothing is selected.
  bool copySelection() {
    final t = selectionText;
    if (t == null) return false;
    copyText(context, t);
    controller.clearSelection();
    return true;
  }

  /// Selects everything: the scrollback and the screen (of a full-screen program: its screen).
  void selectAll() {
    final b = terminal.buffer;
    if (b.lines.length == 0) return;
    final last = b.lines.length - 1;
    controller.setSelection(b.createAnchorFromOffset(const CellOffset(0, 0)), b.createAnchorFromOffset(CellOffset(terminal.viewWidth, last)), mode: SelectionMode.line);
  }

  CellOffset? _cellAt(Offset global) {
    final view = _view.currentState;
    if (view == null) return null;
    final r = view.renderTerminal;
    return r.getCellOffset(r.globalToLocal(global));
  }

  /// A tap: a click (press and release) for a program that asked for the mouse.
  void _tap(Offset global) {
    final cell = _cellAt(global);
    if (cell == null || _socket == null) return;
    final at = CellOffset(cell.x, cell.y - (terminal.buffer.lines.length - terminal.viewHeight).clamp(0, cell.y));
    if (terminal.mouseInput(TerminalMouseButton.left, TerminalMouseButtonState.down, at)) {
      terminal.mouseInput(TerminalMouseButton.left, TerminalMouseButtonState.up, at);
    }
  }

  /// A long press that moves: the selection is from the word it selected to the cell under the finger (xterm extends
  /// it by words, and not at all over blanks).
  void _dragTo(Offset global) {
    final from = _dragFrom, cell = _cellAt(global);
    if (from == null || cell == null) return;
    final b = terminal.buffer;
    if (from.end.y >= b.lines.length) return;
    final begin = cell.isBefore(from.begin) ? cell : from.begin;
    final end = cell.isAfterOrSame(from.end) ? CellOffset(cell.x + 1, cell.y) : from.end;
    controller.setSelection(b.createAnchorFromOffset(begin), b.createAnchorFromOffset(end), mode: SelectionMode.line);
  }

  Future<void> _connect() async {
    final api = AppState.instance.api;
    if (api == null) return;
    setState(() {
      _status = 'Connecting…';
      _offline = false;
    });
    try {
      TermLink? s;
      var live = false;
      if (Offline.instance.isOffline(api.baseUrl)) {
        s = await _localLink();
      } else {
        try {
          s = WebSocketLink(await api.ws(widget.path, widget.query));
          live = true;
        } on ApiError catch (e) {
          if (!e.noAnswer || !Offline.instance.isOffline(api.baseUrl)) rethrow;
          s = await _localLink();
        }
      }
      if (s == null) {
        await _showKept();
        return;
      }
      if (!mounted) {
        s.close();
        return;
      }
      _socket = s;
      setState(() => _status = '');
      var focused = false;
      // (the server replays the screen first: what is kept starts again with it)
      if (live) {
        _kept.clear();
        _keptLen = 0;
      }
      s.add(widget.protocol.resize(terminal.viewWidth, terminal.viewHeight));
      s.stream.listen((m) {
        final t = widget.protocol.decode(m);
        if (t != null) {
          terminal.write(t);
          _hadOutput = true;
          if (live) _keep(t);
          widget.onOutput?.call();
          // (the keyboard once the terminal answers: not for one the server closes at once)
          if (!focused && widget.autofocus && mounted) {
            focused = true;
            _focus.requestFocus();
          }
        }
      }, onDone: () {
        final code = s!.closeCode;
        _socket = null;
        _saveKept();
        if (!mounted) return;
        setState(() => _status = code == 4404 ? 'This terminal does not exist any more' : 'Disconnected');
        widget.onExit?.call(code);
      }, onError: (_) {}, cancelOnError: true);
    } catch (e) {
      if (mounted) setState(() => _status = '$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Column(children: [
      if (_status.isNotEmpty)
        Material(
          color: nx.panel2,
          child: ListTile(
            dense: true,
            leading: _status.startsWith('Connecting')
                ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2))
                : Icon(_offline ? Icons.cloud_off : Icons.link_off, color: nx.warn),
            title: Text(_status, maxLines: 2, overflow: TextOverflow.ellipsis),
            trailing: _status.startsWith('Connecting') ? null : TextButton(onPressed: _offline ? _retry : _connect, child: Text(_offline ? 'Retry' : 'Reconnect')),
          ),
        ),
      Expanded(
        child: Stack(children: [
          Positioned.fill(
            child: Listener(
              onPointerDown: (e) {
                _press = (e.position, DateTime.now(), e.pointer, controller.selection?.normalized);
                _dragFrom = null;
              },
              onPointerMove: (e) {
                final p = _press;
                if (p == null || p.$3 != e.pointer) return;
                if (_dragFrom == null) {
                  if ((e.position - p.$1).distance <= 14) return;
                  // held still first (the terminal selected the word under it): the drag selects; else it scrolls
                  final sel = controller.selection?.normalized, was = p.$4;
                  if (sel == null || (was != null && was.begin == sel.begin && was.end == sel.end)) {
                    _press = null;
                    return;
                  }
                  _dragFrom = sel;
                }
                _dragTo(e.position);
              },
              onPointerUp: (e) {
                final p = _press;
                final dragged = _dragFrom != null;
                _press = null;
                _dragFrom = null;
                if (p == null || p.$3 != e.pointer || dragged) return;
                if (DateTime.now().difference(p.$2).inMilliseconds >= 450) {
                  // a long press held still (not a drag that selects text): told after the terminal selected the word
                  WidgetsBinding.instance.addPostFrameCallback((_) => widget.onLongPress?.call());
                } else if (p.$4 == null && controller.selection == null) {
                  // (a tap with text selected only unselects)
                  _tap(e.position);
                }
              },
              onPointerCancel: (_) {
                _press = null;
                _dragFrom = null;
              },
              child: GestureDetector(
                // pinch to change the text size
                onScaleUpdate: (d) {
                  if (d.pointerCount < 2) return;
                  final s = (_fontSize * (d.scale > 1 ? 1.01 : 0.99)).clamp(8.0, 24.0);
                  if ((s - _fontSize).abs() > 0.05) setState(() => _fontSize = s);
                },
                child: TerminalView(
                  terminal,
                  key: _view,
                  controller: controller,
                  focusNode: _focus,
                  autofocus: false,
                  backgroundOpacity: 1,
                  textStyle: TerminalStyle(fontFamily: 'JetBrainsMono', fontSize: _fontSize),
                  theme: widget.theme ?? _theme(nx),
                  padding: const EdgeInsets.all(6),
                  keyboardType: TextInputType.visiblePassword,
                  deleteDetection: true,
                ),
              ),
            ),
          ),
          // text is selected: what to do with it
          Positioned(
            top: 6,
            right: 6,
            child: ListenableBuilder(
              listenable: controller,
              builder: (context, _) => controller.selection == null ? const SizedBox.shrink() : _selectionBar(nx),
            ),
          ),
        ]),
      ),
      if (widget.keyBar) _keyBar(nx),
    ]);
  }

  Widget _selectionBar(Nx nx) {
    Widget btn(IconData icon, String label, VoidCallback onTap) => InkWell(
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              Icon(icon, size: 17, color: nx.text),
              if (label.isNotEmpty) ...[const SizedBox(width: 6), Text(label, style: TextStyle(color: nx.text, fontSize: 13))],
            ]),
          ),
        );
    return Material(
      color: nx.panel2,
      elevation: 4,
      borderRadius: BorderRadius.circular(8),
      clipBehavior: Clip.antiAlias,
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        btn(Icons.copy, 'Copy', copySelection),
        btn(Icons.select_all, 'Select all', selectAll),
        Tooltip(message: 'Unselect', child: btn(Icons.close, '', controller.clearSelection)),
      ]),
    );
  }

  Widget _keyBar(Nx nx) {
    Widget key(String label, String seq, {bool toggle = false, bool on = false, VoidCallback? onTap}) => Padding(
          padding: const EdgeInsets.symmetric(horizontal: 2),
          child: Material(
            color: on ? nx.accent : nx.panel2,
            borderRadius: BorderRadius.circular(6),
            child: InkWell(
              borderRadius: BorderRadius.circular(6),
              onTap: onTap ?? () => _socket?.add(widget.protocol.input(seq)),
              child: Container(
                constraints: const BoxConstraints(minWidth: 40, minHeight: 36),
                alignment: Alignment.center,
                padding: const EdgeInsets.symmetric(horizontal: 8),
                child: Text(label, style: TextStyle(fontFamily: 'JetBrainsMono', fontSize: 13, color: on ? Colors.white : nx.text)),
              ),
            ),
          ),
        );
    return Material(
      color: nx.surface,
      child: SafeArea(
        top: false,
        child: SizedBox(
          height: 44,
          child: ListView(scrollDirection: Axis.horizontal, padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 4), children: [
            key('Esc', '\x1b'),
            key('Tab', '\t'),
            key('Ctrl', '', on: _ctrl, onTap: () => setState(() => _ctrl = !_ctrl)),
            key('Alt', '', on: _alt, onTap: () => setState(() => _alt = !_alt)),
            key('↑', '\x1b[A'),
            key('↓', '\x1b[B'),
            key('←', '\x1b[D'),
            key('→', '\x1b[C'),
            key('^C', '\x03'),
            key('|', '|'),
            key('~', '~'),
            key('/', '/'),
            key('-', '-'),
            key('Home', '\x1b[H'),
            key('End', '\x1b[F'),
            key('PgUp', '\x1b[5~'),
            key('PgDn', '\x1b[6~'),
          ]),
        ),
      ),
    );
  }

  static TerminalTheme _theme(Nx nx) => TerminalTheme(
        cursor: nx.accent2,
        selection: nx.accent.withValues(alpha: 0.35),
        foreground: const Color(0xFFE6EDFA),
        background: nx.termBg,
        black: const Color(0xFF1B2335),
        red: const Color(0xFFFF5470),
        green: const Color(0xFF34D399),
        yellow: const Color(0xFFFBBF24),
        blue: const Color(0xFF6EA2FF),
        magenta: const Color(0xFFC084FC),
        cyan: const Color(0xFF22D3EE),
        white: const Color(0xFFD5DEEC),
        brightBlack: const Color(0xFF64748F),
        brightRed: const Color(0xFFFF7A90),
        brightGreen: const Color(0xFF6EE7B7),
        brightYellow: const Color(0xFFFDE68A),
        brightBlue: const Color(0xFF93C5FD),
        brightMagenta: const Color(0xFFD8B4FE),
        brightCyan: const Color(0xFF67E8F9),
        brightWhite: const Color(0xFFFFFFFF),
        searchHitBackground: const Color(0xFFFBBF24),
        searchHitBackgroundCurrent: const Color(0xFFFF9F1C),
        searchHitForeground: const Color(0xFF000000),
      );
}
