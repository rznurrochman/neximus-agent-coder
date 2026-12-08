// The screen of a remote desktop (VNC / RFB) over a WebSocket of the server, with touch input. Used by Remote Access
// (saved VNC connections, `/ws/access/vnc?id=<connection id>`) and by Virtual machines (`/ws/vms/screen?host=…&key=…`).
//
//   VncView({
//     Key? key,
//     required String path,              // the server's WebSocket path: '/ws/access/vnc' or '/ws/vms/screen'
//     Map<String, dynamic>? query,       // its query: {'id': connId} or {'host': hostId, 'key': vmKey}
//     String? password,                  // a VNC password to try first (else asked when the server wants one)
//     String title = 'Screen',           // the name used in prompts and the screenshot's file name
//     String quality = 'broadband',      // 'lan' | 'broadband' | 'slow' (the ZRLE compression asked)
//     bool viewOnly = false,             // no keyboard / pointer input sent
//     bool toolbar = true,               // the row of tools above the screen (keyboard, mode, fit, keys, clipboard…)
//     void Function(String? error)? onClosed, // the connection ended (error null: closed cleanly)
//   })
//
// Touch: tap = left click, long-press = right click, two-finger drag = wheel scroll, pinch = zoom (and pan), one
// finger drag = drag with the left button (Touch mode) or moves the pointer (Trackpad mode; tap clicks where the
// pointer is) or pans (View mode). The toolbar: soft keyboard, the special keys bar (Esc, Tab, Ctrl, Alt, Super,
// Shift, arrows, Home/End, PgUp/PgDn, Del, F1–F12, Ctrl+Alt+Del), fit / 1:1, clipboard (send / type the phone's
// clipboard, type a text), screenshot, refresh / reconnect. A tablet's hardware keyboard types directly.
// Light: the framebuffer is turned into an image at most once per decoded update (coalesced), updates are asked one
// at a time and paused while the app is in the background or the view is hidden (TickerMode).
import 'dart:async';
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../../core/app_state.dart';
import '../../../core/theme.dart';
import '../../../core/widgets.dart';
import '../access_common.dart';
import 'keysyms.dart';
import 'rfb_client.dart';

enum VncInput { touch, trackpad, view }

class VncView extends StatefulWidget {
  const VncView({
    super.key,
    required this.path,
    this.query,
    this.password,
    this.title = 'Screen',
    this.quality = 'broadband',
    this.viewOnly = false,
    this.toolbar = true,
    this.onClosed,
  });

  final String path;
  final Map<String, dynamic>? query;
  final String? password;
  final String title;
  final String quality;
  final bool viewOnly;
  final bool toolbar;
  final void Function(String? error)? onClosed;

  @override
  State<VncView> createState() => VncViewState();
}

class VncViewState extends State<VncView> {
  RfbClient? _c;
  ui.Image? _img;
  bool _decoding = false, _dirty = false;
  bool _usedPassword = false;

  // the view: the remote screen drawn at _offset, _scale (widget pixels per remote pixel)
  double _scale = 1;
  Offset _offset = Offset.zero;
  bool _fit = true;
  Size _box = Size.zero;

  VncInput _mode = VncInput.touch;
  Offset _cursor = Offset.zero; // trackpad pointer, remote coordinates

  // a gesture in progress
  int _pointers = 0;
  String _gesture = ''; // '', zoom, scroll, drag, pan, move
  double _startScale = 1;
  Offset _startFocal = Offset.zero, _startRemote = Offset.zero, _lastFocal = Offset.zero;
  double _scrollAcc = 0;
  DateTime _lastMove = DateTime.fromMillisecondsSinceEpoch(0);

  // keyboard
  bool _kbd = false, _keys = false;
  final _kbdFocus = FocusNode(debugLabel: 'vnc-soft-keyboard');
  final _hwFocus = FocusNode(debugLabel: 'vnc-hardware-keyboard');
  static const _sentinel = '  ';
  final _kbdCtl = TextEditingController(text: _sentinel);
  final Set<int> _mods = {};
  final Map<PhysicalKeyboardKey, int> _down = {};

  @override
  void initState() {
    super.initState();
    _mode = widget.viewOnly ? VncInput.view : VncInput.touch;
    _kbdCtl.selection = const TextSelection.collapsed(offset: _sentinel.length);
    AppState.instance.addListener(_lifecycle);
    _connect();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _lifecycle();
  }

  void _lifecycle() {
    if (!mounted) return;
    _c?.paused = !(AppState.instance.foreground && TickerMode.valuesOf(context).enabled);
  }

  @override
  void dispose() {
    AppState.instance.removeListener(_lifecycle);
    _c?.close();
    _img?.dispose();
    _kbdFocus.dispose();
    _hwFocus.dispose();
    _kbdCtl.dispose();
    super.dispose();
  }

  void _connect() {
    _c?.close();
    final c = RfbClient(path: widget.path, query: widget.query, quality: widget.quality, viewOnly: widget.viewOnly, onPassword: _askPassword);
    c.onFrame = _frame;
    c.onResize = () {
      if (!mounted) return;
      _cursor = Offset(c.width / 2, c.height / 2);
      setState(() => _fit = true);
    };
    c.onState = () {
      if (!mounted) return;
      setState(() {});
      if (c.state == RfbState.connected) _lifecycle();
      if (c.state == RfbState.closed) widget.onClosed?.call(c.error);
    };
    c.onClipboard = _remoteClipboard;
    _c = c;
    setState(() {});
    c.connect();
  }

  Future<String?> _askPassword() async {
    if (widget.password != null && widget.password!.isNotEmpty && !_usedPassword) {
      _usedPassword = true;
      return widget.password;
    }
    if (!mounted) return null;
    return prompt(context, 'Log in to ${widget.title}', hint: 'VNC password', obscure: true, ok: 'Log in');
  }

  // ---------------------------------------------------------------- drawing

  void _frame() {
    _dirty = true;
    if (!_decoding) _decode();
  }

  void _decode() {
    final c = _c;
    if (!_dirty || c == null || c.width == 0 || !mounted) return;
    _dirty = false;
    _decoding = true;
    final w = c.width, h = c.height;
    ui.decodeImageFromPixels(c.pixels, w, h, ui.PixelFormat.rgba8888, (img) {
      _decoding = false;
      if (!mounted) {
        img.dispose();
        return;
      }
      final old = _img;
      setState(() => _img = img);
      old?.dispose();
      if (_dirty) SchedulerBindingCompat.next(_decode);
    });
  }

  void _applyFit() {
    final c = _c;
    if (c == null || c.width == 0 || _box.isEmpty) return;
    final s = math.min(_box.width / c.width, _box.height / c.height);
    _scale = s;
    _offset = Offset((_box.width - c.width * s) / 2, (_box.height - c.height * s) / 2);
  }

  void _oneToOne() {
    final c = _c;
    if (c == null) return;
    setState(() {
      _fit = false;
      _scale = 1;
      _offset = Offset(math.max(0, (_box.width - c.width) / 2), math.max(0, (_box.height - c.height) / 2));
      _clampOffset();
    });
  }

  /// Keeps some of the screen in view.
  void _clampOffset() {
    final c = _c;
    if (c == null) return;
    final w = c.width * _scale, h = c.height * _scale;
    double clampAxis(double off, double size, double box) => size <= box ? (box - size) / 2 : off.clamp(box - size, 0.0);
    _offset = Offset(clampAxis(_offset.dx, w, _box.width), clampAxis(_offset.dy, h, _box.height));
  }

  Offset _toRemote(Offset local) {
    final c = _c!;
    final p = (local - _offset) / _scale;
    return Offset(p.dx.clamp(0, math.max(0, c.width - 1).toDouble()), p.dy.clamp(0, math.max(0, c.height - 1).toDouble()));
  }

  /// Trackpad mode: the view follows the pointer when zoomed in.
  void _follow() {
    final p = _offset + _cursor * _scale;
    const m = 40.0;
    var o = _offset;
    if (p.dx < m) o += Offset(m - p.dx, 0);
    if (p.dx > _box.width - m) o -= Offset(p.dx - (_box.width - m), 0);
    if (p.dy < m) o += Offset(0, m - p.dy);
    if (p.dy > _box.height - m) o -= Offset(0, p.dy - (_box.height - m));
    _offset = o;
    _clampOffset();
  }

  // ---------------------------------------------------------------- touch

  bool get _live => _c?.state == RfbState.connected;

  void _tap(TapUpDetails d) {
    if (!_live) return;
    _hwFocus.requestFocus();
    if (_mode == VncInput.view) return;
    final p = _mode == VncInput.trackpad ? _cursor : _toRemote(d.localPosition);
    if (_mode == VncInput.touch) setState(() => _cursor = p);
    _c!.click(p.dx.round(), p.dy.round());
  }

  void _longPress(LongPressStartDetails d) {
    if (!_live || _mode == VncInput.view) return;
    HapticFeedback.mediumImpact();
    final p = _mode == VncInput.trackpad ? _cursor : _toRemote(d.localPosition);
    _c!.click(p.dx.round(), p.dy.round(), button: 4);
  }

  void _scaleStart(ScaleStartDetails d) {
    _pointers = d.pointerCount;
    _gesture = '';
    _startScale = _scale;
    _startFocal = d.localFocalPoint;
    _lastFocal = d.localFocalPoint;
    _scrollAcc = 0;
    if (_c != null && _c!.width > 0) _startRemote = (d.localFocalPoint - _offset) / _scale;
  }

  void _scaleUpdate(ScaleUpdateDetails d) {
    final c = _c;
    if (c == null || c.width == 0) return;
    _pointers = math.max(_pointers, d.pointerCount);
    final moved = (d.localFocalPoint - _startFocal).distance;
    if (_pointers >= 2) {
      if (_gesture == '' || _gesture == 'scroll') {
        if ((d.scale - 1).abs() > 0.08) {
          _gesture = 'zoom';
        } else if (moved > 12 && _gesture == '') {
          _gesture = 'scroll';
        }
      }
      if (_gesture == 'zoom') {
        setState(() {
          _fit = false;
          final fitScale = math.min(_box.width / c.width, _box.height / c.height);
          _scale = (_startScale * d.scale).clamp(fitScale * 0.5, 8.0);
          _offset = d.localFocalPoint - _startRemote * _scale;
          _clampOffset();
        });
      } else if (_gesture == 'scroll') {
        _scrollAcc += d.localFocalPoint.dy - _lastFocal.dy;
        const step = 28.0;
        final steps = (_scrollAcc / step).truncate();
        if (steps != 0 && _live && _mode != VncInput.view) {
          _scrollAcc -= steps * step;
          final p = _mode == VncInput.trackpad ? _cursor : _toRemote(_startFocal);
          // fingers up → content goes up (wheel down), as on a touch screen
          c.scroll(p.dx.round(), p.dy.round(), -steps);
        }
      }
      _lastFocal = d.localFocalPoint;
      return;
    }
    // one finger
    final delta = d.localFocalPoint - _lastFocal;
    _lastFocal = d.localFocalPoint;
    switch (_mode) {
      case VncInput.view:
        setState(() {
          _fit = false;
          _offset += delta;
          _clampOffset();
        });
      case VncInput.trackpad:
        if (!_live) return;
        setState(() {
          _cursor = Offset((_cursor.dx + delta.dx * 1.6 / _scale).clamp(0, c.width - 1.0), (_cursor.dy + delta.dy * 1.6 / _scale).clamp(0, c.height - 1.0));
          _follow();
        });
        _move(_cursor, c.buttons);
      case VncInput.touch:
        if (!_live) return;
        if (_gesture == '' && moved > 6) {
          _gesture = 'drag';
          final s = _toRemote(_startFocal);
          c.pointer(s.dx.round(), s.dy.round(), 0);
          c.pointer(s.dx.round(), s.dy.round(), 1);
        }
        if (_gesture == 'drag') {
          final p = _toRemote(d.localFocalPoint);
          _cursor = p;
          _move(p, 1);
        }
    }
  }

  void _scaleEnd(ScaleEndDetails d) {
    final c = _c;
    if (_gesture == 'drag' && c != null) {
      c.pointer(_cursor.dx.round(), _cursor.dy.round(), 0);
    }
    _gesture = '';
    _pointers = 0;
  }

  /// Pointer moves, at most ~60 per second.
  void _move(Offset p, int buttons) {
    final now = DateTime.now();
    if (now.difference(_lastMove).inMilliseconds < 16) return;
    _lastMove = now;
    _c?.pointer(p.dx.round(), p.dy.round(), buttons);
  }

  // ---------------------------------------------------------------- keys

  /// A key typed (from the soft keyboard or the bar), with the sticky modifiers of the bar.
  void _press(int keysym) {
    final c = _c;
    if (c == null || !_live) return;
    final mods = _mods.toList();
    for (final m in mods) {
      c.key(m, true);
    }
    c.tap(keysym);
    for (final m in mods.reversed) {
      c.key(m, false);
    }
    if (mods.isNotEmpty) setState(_mods.clear);
  }

  void _typed(String v) {
    var prefix = 0;
    while (prefix < v.length && prefix < _sentinel.length && v.codeUnitAt(prefix) == _sentinel.codeUnitAt(prefix)) {
      prefix++;
    }
    final deleted = _sentinel.length - prefix;
    for (var i = 0; i < deleted; i++) {
      _press(Ks.backSpace);
    }
    for (final r in v.substring(prefix).runes) {
      _press(keysymOfChar(r));
    }
    _kbdCtl.value = const TextEditingValue(text: _sentinel, selection: TextSelection.collapsed(offset: _sentinel.length));
  }

  void _typeText(String text) {
    for (final r in text.runes) {
      _press(keysymOfChar(r));
    }
  }

  void _ctrlAltDel() {
    final c = _c;
    if (c == null || !_live) return;
    c.key(Ks.control, true);
    c.key(Ks.alt, true);
    c.key(Ks.delete, true);
    c.key(Ks.delete, false);
    c.key(Ks.alt, false);
    c.key(Ks.control, false);
  }

  KeyEventResult _hardwareKey(FocusNode node, KeyEvent e) {
    final c = _c;
    if (c == null || !_live || widget.viewOnly) return KeyEventResult.ignored;
    if (e is KeyDownEvent || e is KeyRepeatEvent) {
      var ks = keysymOfLogical(e.logicalKey);
      if (ks == null) {
        final ch = e.character;
        if (ch == null || ch.isEmpty) return KeyEventResult.ignored;
        ks = keysymOfChar(ch.runes.first);
      }
      _down[e.physicalKey] = ks;
      c.key(ks, true);
      return KeyEventResult.handled;
    }
    if (e is KeyUpEvent) {
      final ks = _down.remove(e.physicalKey);
      if (ks == null) return KeyEventResult.ignored;
      c.key(ks, false);
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  void _toggleKeyboard() {
    setState(() => _kbd = !_kbd);
    if (_kbd) {
      _kbdFocus.requestFocus();
      SystemChannels.textInput.invokeMethod('TextInput.show');
    } else {
      _kbdFocus.unfocus();
      _hwFocus.requestFocus();
    }
  }

  // ---------------------------------------------------------------- clipboard, screenshot

  void _remoteClipboard(String text) {
    if (!mounted || text.isEmpty) return;
    final m = ScaffoldMessenger.maybeOf(context);
    m?.hideCurrentSnackBar();
    m?.showSnackBar(SnackBar(
      content: Text('The remote copied ${text.length} character${text.length == 1 ? '' : 's'}', overflow: TextOverflow.ellipsis),
      action: SnackBarAction(label: 'Copy', onPressed: () => Clipboard.setData(ClipboardData(text: text))),
    ));
  }

  Future<void> _clipboardMenu() async {
    await showActions(context, title: 'Clipboard', actions: [
      PageAction(Icons.content_paste_go, "Send the phone's clipboard", () async {
        final t = (await Clipboard.getData(Clipboard.kTextPlain))?.text ?? '';
        if (t.isEmpty) {
          if (mounted) toast(context, 'The clipboard is empty');
          return;
        }
        _c?.cutText(t);
        if (mounted) toast(context, 'Sent: paste it on the remote');
      }),
      PageAction(Icons.keyboard_alt_outlined, "Type the phone's clipboard", () async {
        final t = (await Clipboard.getData(Clipboard.kTextPlain))?.text ?? '';
        _typeText(t);
      }),
      PageAction(Icons.edit_note, 'Type a text…', () async {
        final t = await prompt(context, 'Type on the remote', multiline: true, ok: 'Type');
        if (t != null) _typeText(t);
      }),
    ]);
  }

  Future<void> _screenshot() async {
    final img = _img;
    if (img == null) return;
    final png = await img.toByteData(format: ui.ImageByteFormat.png);
    if (png == null || !mounted) return;
    final name = '${widget.title.replaceAll(RegExp(r'[^\w.-]+'), '_')}.png';
    await saveOrShare(context, png.buffer.asUint8List(), name, mime: 'image/png');
  }

  // ---------------------------------------------------------------- build

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = _c;
    return Column(children: [
      if (widget.toolbar) _toolbar(nx),
      Expanded(
        child: LayoutBuilder(builder: (context, box) {
          final size = Size(box.maxWidth, box.maxHeight);
          if (size != _box) {
            _box = size;
            if (!_fit) _clampOffset();
          }
          if (_fit) _applyFit();
          return Focus(
            focusNode: _hwFocus,
            autofocus: true,
            onKeyEvent: _hardwareKey,
            child: Stack(fit: StackFit.expand, children: [
              ColoredBox(color: nx.termBg),
              GestureDetector(
                behavior: HitTestBehavior.opaque,
                onTapUp: _tap,
                onLongPressStart: _longPress,
                onScaleStart: _scaleStart,
                onScaleUpdate: _scaleUpdate,
                onScaleEnd: _scaleEnd,
                child: ClipRect(
                  child: CustomPaint(
                    painter: _ScreenPainter(_img, _offset, _scale, _mode == VncInput.trackpad && _live ? _cursor : null, nx.accent2),
                    size: size,
                  ),
                ),
              ),
              if (c == null || c.state != RfbState.connected) _overlay(nx, c),
              // the soft keyboard's field: invisible, it only receives the typing
              Positioned(
                left: 0,
                bottom: 0,
                width: 2,
                height: 2,
                child: Opacity(
                  opacity: 0,
                  child: TextField(
                    controller: _kbdCtl,
                    focusNode: _kbdFocus,
                    autocorrect: false,
                    enableSuggestions: false,
                    keyboardType: TextInputType.visiblePassword,
                    textInputAction: TextInputAction.send,
                    onChanged: _typed,
                    onEditingComplete: () {},
                    onSubmitted: (_) => _press(Ks.enter),
                  ),
                ),
              ),
            ]),
          );
        }),
      ),
      if ((_keys || _kbd) && !widget.viewOnly) _keyBar(nx),
    ]);
  }

  Widget _overlay(Nx nx, RfbClient? c) {
    final closed = c == null || c.state == RfbState.closed;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(20),
        child: Card(
          child: Padding(
            padding: const EdgeInsets.all(18),
            child: Column(mainAxisSize: MainAxisSize.min, children: [
              if (!closed) const SizedBox(width: 28, height: 28, child: CircularProgressIndicator(strokeWidth: 2.5)) else Icon(c?.error == null ? Icons.link_off : Icons.error_outline, color: c?.error == null ? nx.muted : nx.bad, size: 32),
              const SizedBox(height: 12),
              Text(c?.status ?? 'Connecting…', textAlign: TextAlign.center, style: TextStyle(color: nx.text2)),
              if (closed) ...[
                const SizedBox(height: 12),
                FilledButton.tonalIcon(onPressed: _connect, icon: const Icon(Icons.refresh), label: const Text('Reconnect')),
              ],
            ]),
          ),
        ),
      ),
    );
  }

  Widget _toolbar(Nx nx) {
    final live = _live;
    Widget btn(IconData icon, String tip, VoidCallback? onTap, {bool on = false}) => IconButton(
          icon: Icon(icon, size: 22),
          tooltip: tip,
          isSelected: on,
          style: IconButton.styleFrom(minimumSize: const Size(44, 44), backgroundColor: on ? nx.accentSoft : null),
          onPressed: onTap,
        );
    final modeIcon = switch (_mode) { VncInput.touch => Icons.touch_app_outlined, VncInput.trackpad => Icons.mouse_outlined, VncInput.view => Icons.pan_tool_outlined };
    final modeName = switch (_mode) { VncInput.touch => 'Touch: tap where you click', VncInput.trackpad => 'Trackpad: drag moves the pointer', VncInput.view => 'View: pan and zoom only' };
    return Material(
      color: nx.surface,
      child: SizedBox(
        height: 48,
        child: ListView(scrollDirection: Axis.horizontal, padding: const EdgeInsets.symmetric(horizontal: 4), children: [
          if (!widget.viewOnly) btn(Icons.keyboard_outlined, 'Keyboard', live ? _toggleKeyboard : null, on: _kbd),
          if (!widget.viewOnly) btn(Icons.keyboard_command_key, 'Special keys', live ? () => setState(() => _keys = !_keys) : null, on: _keys),
          btn(modeIcon, 'Mode: $modeName (tap to change)', () {
            setState(() {
              final order = widget.viewOnly ? [VncInput.view] : VncInput.values;
              _mode = order[(order.indexOf(_mode) + 1) % order.length];
            });
            toast(context, switch (_mode) { VncInput.touch => 'Touch mode', VncInput.trackpad => 'Trackpad mode', VncInput.view => 'View mode (no input)' });
          }),
          btn(_fit ? Icons.fit_screen : Icons.fit_screen_outlined, _fit ? '1:1' : 'Fit to screen', () => _fit ? _oneToOne() : setState(() => _fit = true), on: _fit),
          if (!widget.viewOnly) btn(Icons.content_paste, 'Clipboard', live ? _clipboardMenu : null),
          if (!widget.viewOnly) btn(Icons.lock_reset, 'Ctrl+Alt+Del', live ? _ctrlAltDel : null),
          btn(Icons.photo_camera_outlined, 'Screenshot', _img == null ? null : _screenshot),
          btn(live ? Icons.refresh : Icons.power_settings_new, live ? 'Refresh the screen' : 'Reconnect', live ? () => _c?.refresh() : _connect),
        ]),
      ),
    );
  }

  Widget _keyBar(Nx nx) {
    Widget key(String label, VoidCallback onTap, {bool on = false}) => Padding(
          padding: const EdgeInsets.symmetric(horizontal: 2),
          child: Material(
            color: on ? nx.accent : nx.panel2,
            borderRadius: BorderRadius.circular(6),
            child: InkWell(
              borderRadius: BorderRadius.circular(6),
              onTap: onTap,
              child: Container(
                constraints: const BoxConstraints(minWidth: 42, minHeight: 38),
                alignment: Alignment.center,
                padding: const EdgeInsets.symmetric(horizontal: 8),
                child: Text(label, style: TextStyle(fontFamily: mono, fontSize: 13, color: on ? Colors.white : nx.text)),
              ),
            ),
          ),
        );
    Widget mod(String label, int ks) => key(label, () => setState(() => _mods.contains(ks) ? _mods.remove(ks) : _mods.add(ks)), on: _mods.contains(ks));
    return Material(
      color: nx.surface,
      child: SafeArea(
        top: false,
        child: SizedBox(
          height: 46,
          child: ListView(scrollDirection: Axis.horizontal, padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 4), children: [
            key('Esc', () => _press(Ks.escape)),
            key('Tab', () => _press(Ks.tab)),
            mod('Ctrl', Ks.control),
            mod('Alt', Ks.alt),
            mod('Super', Ks.superL),
            mod('Shift', Ks.shift),
            key('←', () => _press(Ks.left)),
            key('↑', () => _press(Ks.up)),
            key('↓', () => _press(Ks.down)),
            key('→', () => _press(Ks.right)),
            key('Enter', () => _press(Ks.enter)),
            key('⌫', () => _press(Ks.backSpace)),
            key('Del', () => _press(Ks.delete)),
            key('Home', () => _press(Ks.home)),
            key('End', () => _press(Ks.end)),
            key('PgUp', () => _press(Ks.pageUp)),
            key('PgDn', () => _press(Ks.pageDown)),
            key('Ins', () => _press(Ks.insert)),
            for (var i = 1; i <= 12; i++) key('F$i', () => _press(Ks.f(i))),
            key('Ctrl+Alt+Del', _ctrlAltDel),
          ]),
        ),
      ),
    );
  }
}

/// Runs a callback after the current frame (one decode per frame at most).
class SchedulerBindingCompat {
  static void next(VoidCallback f) => WidgetsBinding.instance.addPostFrameCallback((_) => f());
}

class _ScreenPainter extends CustomPainter {
  _ScreenPainter(this.image, this.offset, this.scale, this.cursor, this.cursorColor);
  final ui.Image? image;
  final Offset offset;
  final double scale;
  final Offset? cursor;
  final Color cursorColor;

  @override
  void paint(Canvas canvas, Size size) {
    final img = image;
    if (img == null) return;
    final dst = Rect.fromLTWH(offset.dx, offset.dy, img.width * scale, img.height * scale);
    canvas.drawImageRect(img, Rect.fromLTWH(0, 0, img.width.toDouble(), img.height.toDouble()), dst,
        Paint()..filterQuality = scale < 1 ? FilterQuality.medium : FilterQuality.low);
    final c = cursor;
    if (c != null) {
      final p = offset + c * scale;
      final paint = Paint()
        ..color = cursorColor
        ..strokeWidth = 2
        ..style = PaintingStyle.stroke;
      canvas.drawCircle(p, 9, paint);
      canvas.drawLine(p - const Offset(14, 0), p + const Offset(14, 0), paint..strokeWidth = 1.2);
      canvas.drawLine(p - const Offset(0, 14), p + const Offset(0, 14), paint);
    }
  }

  @override
  bool shouldRepaint(_ScreenPainter old) => old.image != image || old.offset != offset || old.scale != scale || old.cursor != cursor;
}
