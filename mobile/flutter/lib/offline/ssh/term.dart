// Terminals the phone runs itself over SSH (offline mode): the SSH menu's shell of a server (/ws/ssh?id=SERVER) and
// the Docker / Podman sessions (`exec -it`, `logs -f`; /ws/docker?id=SESSION). A session lives on when its page
// goes (as the server's sessions do): a page that comes back gets what was written so far (`replay`), then the
// output as it comes. They speak the server's terminal protocol (src/server/ws.rs `terminal`).
import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:dartssh2/dartssh2.dart';

import '../../core/offline_hooks.dart';

/// What a session keeps for a page that attaches later (the end of the output).
const _keep = 256 * 1024;

class TermSession {
  TermSession({required this.starter, this.cols = 100, this.rows = 30});
  /// opens the program (a shell, `docker exec -it`, `docker logs -f`) in a pty of [cols] × [rows]
  final Future<SSHSession> Function(int cols, int rows) starter;
  int cols, rows;
  SSHSession? _s;
  final _buf = StringBuffer();
  final _taps = <_Link>{};
  /// starting | running | exited | stopped
  String state = 'starting';
  int? exitCode;
  final int startedAt = DateTime.now().millisecondsSinceEpoch;
  void Function()? onEnd;

  bool get running => state == 'running' || state == 'starting';

  /// Writes a line of its own into the output (a note before the program's first words).
  void note(String text) => _out(text);

  Future<void> start() async {
    final s = await starter(cols, rows);
    _s = s;
    state = 'running';
    s.stdout.cast<List<int>>().transform(const Utf8Decoder(allowMalformed: true)).listen(_out);
    s.stderr.cast<List<int>>().transform(const Utf8Decoder(allowMalformed: true)).listen(_out);
    s.done.whenComplete(() async {
      exitCode = s.exitCode ?? await s.waitForExit(timeout: const Duration(milliseconds: 300));
      if (state != 'stopped') state = 'exited';
      for (final t in [..._taps]) {
        t._end();
      }
      onEnd?.call();
    });
  }

  void _out(String d) {
    if (d.isEmpty) return;
    _buf.write(d);
    if (_buf.length > _keep * 2) {
      final t = _buf.toString();
      _buf
        ..clear()
        ..write(t.substring(t.length - _keep));
    }
    for (final t in _taps) {
      t._send({'t': 'out', 'd': d});
    }
  }

  void write(String d) => _s?.write(Uint8List.fromList(utf8.encode(d)));

  void resize(int c, int r) {
    cols = c;
    rows = r;
    try {
      _s?.resizeTerminal(c, r);
    } catch (_) {}
  }

  /// Ends the program (Disconnect / Stop).
  void stop() {
    if (!running) return;
    state = 'stopped';
    _s?.close();
  }

  /// A page's view of this session: the output so far, then what comes.
  TermLink attach() {
    final l = _Link(this);
    _taps.add(l);
    l._send({'t': 'replay', 'd': _buf.toString()});
    if (!running) scheduleMicrotask(l._end);
    return l;
  }
}

class _Link implements TermLink {
  _Link(this._session);
  final TermSession? _session;
  final _out = StreamController<dynamic>();
  bool _closed = false;
  @override
  int? closeCode;

  /// A terminal that does not exist: closed at once with 4404, as the server's socket.
  _Link.missing() : _session = null {
    closeCode = 4404;
    _closed = true;
    _out.close();
  }

  void _send(Map<String, dynamic> m) {
    if (!_closed) _out.add(jsonEncode(m));
  }

  void _end() {
    if (_closed) return;
    _closed = true;
    _session?._taps.remove(this);
    _out.close();
  }

  @override
  Stream<dynamic> get stream => _out.stream;

  @override
  void add(String message) {
    final s = _session;
    if (s == null) return;
    try {
      final v = jsonDecode(message);
      if (v is! Map) return;
      if (v['t'] == 'in' && v['d'] is String) s.write(v['d'] as String);
      if (v['t'] == 'resize') {
        final c = v['cols'], r = v['rows'];
        if (c is int && r is int && c >= 10 && c <= 500 && r >= 4 && r <= 300) s.resize(c, r);
      }
    } catch (_) {}
  }

  @override
  Future<void> close() async => _end();
}

/// The link of a terminal that is not there (close code 4404).
TermLink missingTerminal() => _Link.missing();
