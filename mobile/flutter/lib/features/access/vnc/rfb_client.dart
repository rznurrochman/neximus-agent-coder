// An RFB (VNC) client over a WebSocket of the server that relays the raw RFB bytes (`/ws/access/vnc?id=…`,
// `/ws/vms/screen?host=…&key=…`). Protocol 3.3 / 3.7 / 3.8; security None and VNC Authentication (DES); pixel format
// 32 bpp true colour little-endian (R, G, B, pad); encodings ZRLE, CopyRect, Raw and the DesktopSize /
// ExtendedDesktopSize pseudo-encodings. The screen is kept as RGBA in [pixels] (as a Uint32List [fb]); [onFrame]
// tells the view a whole update is in. Updates are asked one at a time (incremental), at most every
// [minInterval], and not at all while [paused] (the app in the background, the view hidden): no CPU or data then.
import 'dart:async';
import 'dart:collection';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';

import '../../../core/app_state.dart';
import 'des.dart';

enum RfbState { connecting, auth, connected, closed }

class RfbClosed implements Exception {
  const RfbClosed([this.message = 'The connection closed']);
  final String message;
  @override
  String toString() => message;
}

/// The bytes received, read in order by the protocol loop (each read waits until enough arrived).
class _Reader {
  final _chunks = ListQueue<Uint8List>();
  int _off = 0, _avail = 0, _need = 0;
  Completer<void>? _wait;
  Object? _closed;

  void add(Uint8List d) {
    if (d.isEmpty) return;
    _chunks.add(d);
    _avail += d.length;
    if (_wait != null && _avail >= _need) {
      final w = _wait!;
      _wait = null;
      w.complete();
    }
  }

  void close(Object why) {
    _closed = why;
    final w = _wait;
    _wait = null;
    w?.completeError(why);
  }

  Future<Uint8List> read(int n) async {
    while (_avail < n) {
      if (_closed != null) throw _closed!;
      _need = n;
      _wait = Completer<void>();
      await _wait!.future;
    }
    return _take(n);
  }

  Uint8List _take(int n) {
    final first = _chunks.first;
    // the common case: inside the first chunk
    if (first.length - _off >= n) {
      final out = Uint8List.fromList(Uint8List.sublistView(first, _off, _off + n));
      _off += n;
      _avail -= n;
      if (_off == first.length) {
        _chunks.removeFirst();
        _off = 0;
      }
      return out;
    }
    final out = Uint8List(n);
    var got = 0;
    while (got < n) {
      final c = _chunks.first;
      final k = math.min(n - got, c.length - _off);
      out.setRange(got, got + k, c, _off);
      got += k;
      _off += k;
      if (_off == c.length) {
        _chunks.removeFirst();
        _off = 0;
      }
    }
    _avail -= n;
    return out;
  }

  Future<int> u8() async => (await read(1))[0];
  Future<int> u16() async {
    final b = await read(2);
    return (b[0] << 8) | b[1];
  }

  Future<int> u32() async {
    final b = await read(4);
    return ByteData.sublistView(b).getUint32(0);
  }

  Future<int> s32() async {
    final b = await read(4);
    return ByteData.sublistView(b).getInt32(0);
  }
}

class RfbClient {
  RfbClient({required this.path, this.query, this.onPassword, this.quality = 'broadband', this.viewOnly = false});

  final String path;
  final Map<String, dynamic>? query;
  /// asked when the server wants a VNC password (null: cancel)
  final Future<String?> Function()? onPassword;
  /// lan | broadband | slow: the ZRLE compression level asked
  final String quality;
  final bool viewOnly;

  // what the view listens to
  void Function()? onFrame;
  void Function()? onResize;
  void Function()? onState;
  void Function(String text)? onClipboard;
  void Function()? onBell;

  RfbState state = RfbState.connecting;
  String status = 'Connecting…';
  String? error;
  String name = '';
  int width = 0, height = 0;
  Uint8List pixels = Uint8List(0);
  Uint32List fb = Uint32List(0);

  WebSocket? _socket;
  final _in = _Reader();
  RawZLibFilter? _zlib;
  bool _paused = false;
  bool _waitingUpdate = false;
  Timer? _requestTimer;
  DateTime _lastRequest = DateTime.fromMillisecondsSinceEpoch(0);
  Duration minInterval = const Duration(milliseconds: 60);
  int _buttons = 0;

  bool get paused => _paused;
  set paused(bool v) {
    if (v == _paused) return;
    _paused = v;
    if (!v && state == RfbState.connected && !_waitingUpdate) _request(incremental: true);
  }

  void _setState(RfbState s, String text) {
    state = s;
    status = text;
    onState?.call();
  }

  Future<void> connect() async {
    final api = AppState.instance.api;
    if (api == null) {
      _fail('Not paired with a server');
      return;
    }
    _setState(RfbState.connecting, 'Opening the route…');
    try {
      final s = await api.ws(path, query);
      _socket = s;
      s.listen((m) {
        if (m is Uint8List) {
          _in.add(m);
        } else if (m is List<int>) {
          _in.add(Uint8List.fromList(m));
        } else if (m is String) {
          _in.add(Uint8List.fromList(latin1.encode(m)));
        }
      }, onDone: () {
        final reason = s.closeReason;
        final code = s.closeCode;
        final why = (reason != null && reason.isNotEmpty)
            ? reason
            : code == 4404
                ? 'Connection not found'
                : (state == RfbState.connected ? 'The connection closed' : 'Could not connect: check the route (the server must reach the host) and that the VNC server runs.');
        _in.close(RfbClosed(why));
        if (state != RfbState.closed) _fail(why, clean: state == RfbState.connected && (code == null || code == 1000 || code == 1005));
      }, onError: (Object e) {
        _in.close(RfbClosed('$e'));
      }, cancelOnError: true);
      await _run();
    } on RfbClosed catch (e) {
      if (state != RfbState.closed) _fail(e.message);
    } catch (e) {
      if (state != RfbState.closed) _fail('$e');
    }
  }

  void _fail(String why, {bool clean = false}) {
    error = clean ? null : why;
    _requestTimer?.cancel();
    _setState(RfbState.closed, why);
    try {
      _socket?.close();
    } catch (_) {}
  }

  void close() {
    _requestTimer?.cancel();
    state = RfbState.closed;
    _in.close(const RfbClosed('Closed'));
    try {
      _socket?.close();
    } catch (_) {}
    _socket = null;
    _zlib = null;
  }

  void _send(List<int> bytes) {
    final s = _socket;
    if (s == null || state == RfbState.closed) return;
    try {
      s.add(bytes is Uint8List ? bytes : Uint8List.fromList(bytes));
    } catch (_) {}
  }

  // ---------------------------------------------------------------- handshake

  Future<void> _run() async {
    final r = _in;
    final ver = ascii.decode(await r.read(12), allowInvalid: true);
    final m = RegExp(r'RFB (\d{3})\.(\d{3})').firstMatch(ver);
    if (m == null) throw RfbClosed('Not a VNC server (it said "${ver.trim()}")');
    final major = int.parse(m.group(1)!), minor = int.parse(m.group(2)!);
    final minorUsed = major > 3 || minor >= 8 ? 8 : (minor >= 7 ? 7 : 3);
    _send(ascii.encode('RFB 003.00$minorUsed\n'));
    _setState(RfbState.auth, 'Logging in…');

    int sec;
    if (minorUsed == 3) {
      sec = await r.u32();
      if (sec == 0) throw RfbClosed(await _reason());
    } else {
      final n = await r.u8();
      if (n == 0) throw RfbClosed(await _reason());
      final types = await r.read(n);
      if (types.contains(1)) {
        sec = 1;
      } else if (types.contains(2)) {
        sec = 2;
      } else {
        throw RfbClosed('The VNC server asks for a login this app cannot do (security types ${types.join(', ')}). Allow "VNC password" or no password on it.');
      }
      _send([sec]);
    }
    if (sec == 2) {
      final challenge = await r.read(16);
      final pw = onPassword == null ? null : await onPassword!();
      if (pw == null) throw const RfbClosed('Cancelled');
      _send(vncAuthResponse(pw, challenge));
    } else if (sec != 1) {
      throw RfbClosed('Unsupported security type $sec');
    }
    if (sec == 2 || minorUsed == 8) {
      final res = await r.u32();
      if (res != 0) {
        final why = minorUsed == 8 ? await _reason() : 'Authentication failed';
        throw RfbClosed(why.isEmpty ? 'Wrong password?' : 'Refused: $why');
      }
    }
    // ClientInit: share the desktop with the other viewers
    _send([1]);
    // ServerInit
    final w = await r.u16(), h = await r.u16();
    await r.read(16); // the server's pixel format: replaced by ours
    final nameLen = await r.u32();
    name = utf8.decode(await r.read(nameLen), allowMalformed: true);
    _resize(w, h);
    _sendPixelFormat();
    _sendEncodings();
    _setState(RfbState.connected, 'Connected');
    _request(incremental: false);
    await _loop();
  }

  Future<String> _reason() async {
    final n = await _in.u32();
    return utf8.decode(await _in.read(n), allowMalformed: true);
  }

  void _resize(int w, int h) {
    width = w;
    height = h;
    pixels = Uint8List(w * h * 4);
    fb = pixels.buffer.asUint32List();
    fb.fillRange(0, fb.length, 0xFF000000);
    onResize?.call();
  }

  void _sendPixelFormat() {
    final b = ByteData(20);
    b.setUint8(0, 0); // SetPixelFormat
    b.setUint8(4, 32); // bits per pixel
    b.setUint8(5, 24); // depth
    b.setUint8(6, 0); // little endian
    b.setUint8(7, 1); // true colour
    b.setUint16(8, 255);
    b.setUint16(10, 255);
    b.setUint16(12, 255);
    b.setUint8(14, 0); // red shift
    b.setUint8(15, 8); // green
    b.setUint8(16, 16); // blue
    _send(b.buffer.asUint8List());
  }

  void _sendEncodings() {
    final level = switch (quality) { 'lan' => 1, 'slow' => 9, _ => 6 };
    final encs = <int>[16, 1, 0, -223, -308, -256 + level];
    final b = ByteData(4 + 4 * encs.length);
    b.setUint8(0, 2);
    b.setUint16(2, encs.length);
    for (var i = 0; i < encs.length; i++) {
      b.setInt32(4 + 4 * i, encs[i]);
    }
    _send(b.buffer.asUint8List());
  }

  /// Asks for the next update (one at a time, throttled, never while paused).
  void _request({required bool incremental}) {
    if (state != RfbState.connected || width == 0) return;
    if (_paused && incremental) return;
    final since = DateTime.now().difference(_lastRequest);
    if (incremental && since < minInterval) {
      _requestTimer?.cancel();
      _requestTimer = Timer(minInterval - since, () => _request(incremental: true));
      return;
    }
    _lastRequest = DateTime.now();
    _waitingUpdate = true;
    final b = ByteData(10);
    b.setUint8(0, 3);
    b.setUint8(1, incremental ? 1 : 0);
    b.setUint16(6, width);
    b.setUint16(8, height);
    _send(b.buffer.asUint8List());
  }

  /// A full update now (after a resume, or Refresh).
  void refresh() => _request(incremental: false);

  // ---------------------------------------------------------------- server messages

  Future<void> _loop() async {
    final r = _in;
    while (state != RfbState.closed) {
      final type = await r.u8();
      switch (type) {
        case 0:
          await _update();
          _waitingUpdate = false;
          onFrame?.call();
          _request(incremental: true);
        case 1: // colour map: not used with true colour, skipped
          await r.read(1);
          await r.u16();
          final n = await r.u16();
          await r.read(n * 6);
        case 2:
          onBell?.call();
        case 3:
          await r.read(3);
          final n = await r.u32();
          final text = latin1.decode(await r.read(n), allowInvalid: true);
          onClipboard?.call(text);
        default:
          throw RfbClosed('Unknown message $type from the VNC server');
      }
    }
  }

  Future<void> _update() async {
    final r = _in;
    await r.read(1);
    final n = await r.u16();
    for (var i = 0; i < n; i++) {
      final x = await r.u16(), y = await r.u16(), w = await r.u16(), h = await r.u16();
      final enc = await r.s32();
      switch (enc) {
        case 0:
          _raw(await r.read(w * h * 4), x, y, w, h);
        case 1:
          final sx = await r.u16(), sy = await r.u16();
          _copyRect(sx, sy, x, y, w, h);
        case 16:
          final len = await r.u32();
          _zrle(_inflate(await r.read(len)), x, y, w, h);
        case -223:
          _resize(w, h);
        case -308:
          final screens = await r.u8();
          await r.read(3 + 16 * screens);
          // y: the reason, x 0 = the server changed it: take the size; a refused request of ours changes nothing
          if (!(x == 1 && y != 0)) _resize(w, h);
        case -224: // LastRect
          return;
        default:
          throw RfbClosed('The VNC server sent an encoding this app did not ask for ($enc)');
      }
    }
  }

  void _raw(Uint8List d, int x, int y, int w, int h) {
    final fw = width;
    var s = 0;
    for (var row = 0; row < h; row++) {
      final yy = y + row;
      if (yy >= height) break;
      var di = yy * fw + x;
      for (var col = 0; col < w; col++, s += 4, di++) {
        if (x + col >= fw) continue;
        fb[di] = d[s] | (d[s + 1] << 8) | (d[s + 2] << 16) | 0xFF000000;
      }
    }
  }

  void _copyRect(int sx, int sy, int dx, int dy, int w, int h) {
    final fw = width;
    w = math.min(w, math.min(fw - sx, fw - dx));
    h = math.min(h, math.min(height - sy, height - dy));
    if (w <= 0 || h <= 0) return;
    // rows in an order that never reads a row already overwritten
    final down = dy > sy;
    for (var i = 0; i < h; i++) {
      final row = down ? h - 1 - i : i;
      final from = (sy + row) * fw + sx;
      final to = (dy + row) * fw + dx;
      fb.setRange(to, to + w, fb, from);
    }
  }

  Uint8List _inflate(Uint8List data) {
    final z = _zlib ??= RawZLibFilter.inflateFilter();
    z.process(data, 0, data.length);
    final out = BytesBuilder(copy: false);
    while (true) {
      final c = z.processed(flush: true);
      if (c == null || c.isEmpty) break;
      out.add(c);
    }
    return out.toBytes();
  }

  void _zrle(Uint8List z, int rx, int ry, int rw, int rh) {
    final fw = width;
    var p = 0;
    int cpix() {
      final v = z[p] | (z[p + 1] << 8) | (z[p + 2] << 16) | 0xFF000000;
      p += 3;
      return v;
    }

    final palette = Uint32List(128);
    for (var ty = ry; ty < ry + rh; ty += 64) {
      final th = math.min(64, ry + rh - ty);
      for (var tx = rx; tx < rx + rw; tx += 64) {
        final tw = math.min(64, rx + rw - tx);
        final clipW = math.min(tw, fw - tx), clipH = math.min(th, height - ty);
        void set(int i, int c) {
          final yy = i ~/ tw, xx = i - yy * tw;
          if (xx < clipW && yy < clipH) fb[(ty + yy) * fw + tx + xx] = c;
        }

        final sub = z[p++];
        if (sub == 0) {
          for (var i = 0; i < tw * th; i++) {
            set(i, cpix());
          }
        } else if (sub == 1) {
          final c = cpix();
          for (var yy = 0; yy < clipH; yy++) {
            final o = (ty + yy) * fw + tx;
            fb.fillRange(o, o + clipW, c);
          }
        } else if (sub <= 16) {
          for (var i = 0; i < sub; i++) {
            palette[i] = cpix();
          }
          final bits = sub == 2 ? 1 : (sub <= 4 ? 2 : 4);
          final mask = (1 << bits) - 1;
          for (var yy = 0; yy < th; yy++) {
            var left = 0, byte = 0;
            for (var xx = 0; xx < tw; xx++) {
              if (left == 0) {
                byte = z[p++];
                left = 8;
              }
              left -= bits;
              set(yy * tw + xx, palette[(byte >> left) & mask]);
            }
          }
        } else if (sub == 128) {
          var i = 0;
          final count = tw * th;
          while (i < count) {
            final c = cpix();
            var len = 1, b = 0;
            do {
              b = z[p++];
              len += b;
            } while (b == 255);
            for (final end = math.min(count, i + len); i < end; i++) {
              set(i, c);
            }
          }
        } else if (sub >= 130) {
          final n = sub - 128;
          for (var i = 0; i < n; i++) {
            palette[i] = cpix();
          }
          var i = 0;
          final count = tw * th;
          while (i < count) {
            final b = z[p++];
            final c = palette[b & 127];
            var len = 1;
            if (b & 128 != 0) {
              var bb = 0;
              do {
                bb = z[p++];
                len += bb;
              } while (bb == 255);
            }
            for (final end = math.min(count, i + len); i < end; i++) {
              set(i, c);
            }
          }
        } else {
          throw RfbClosed('Bad ZRLE data (sub-encoding $sub)');
        }
      }
    }
  }

  // ---------------------------------------------------------------- input

  /// The pointer at (x, y) of the remote screen with [buttons] (1 left, 2 middle, 4 right, 8 wheel up, 16 down).
  void pointer(int x, int y, int buttons) {
    if (viewOnly || state != RfbState.connected) return;
    _buttons = buttons;
    final b = ByteData(6);
    b.setUint8(0, 5);
    b.setUint8(1, buttons);
    b.setUint16(2, x.clamp(0, math.max(0, width - 1)));
    b.setUint16(4, y.clamp(0, math.max(0, height - 1)));
    _send(b.buffer.asUint8List());
  }

  int get buttons => _buttons;

  void click(int x, int y, {int button = 1}) {
    pointer(x, y, 0);
    pointer(x, y, button);
    pointer(x, y, 0);
  }

  /// Wheel steps: negative up, positive down.
  void scroll(int x, int y, int steps) {
    final btn = steps < 0 ? 8 : 16;
    for (var i = 0; i < steps.abs(); i++) {
      pointer(x, y, btn);
      pointer(x, y, 0);
    }
  }

  void key(int keysym, bool down) {
    if (viewOnly || state != RfbState.connected) return;
    final b = ByteData(8);
    b.setUint8(0, 4);
    b.setUint8(1, down ? 1 : 0);
    b.setUint32(4, keysym);
    _send(b.buffer.asUint8List());
  }

  void tap(int keysym) {
    key(keysym, true);
    key(keysym, false);
  }

  /// Sends [text] as the client's clipboard (Latin-1: what RFB carries).
  void cutText(String text) {
    if (state != RfbState.connected) return;
    final data = latin1.encode(String.fromCharCodes(text.runes.map((r) => r > 255 ? 0x3f : r)));
    final b = ByteData(8);
    b.setUint8(0, 6);
    b.setUint32(4, data.length);
    _send([...b.buffer.asUint8List(), ...data]);
  }
}
