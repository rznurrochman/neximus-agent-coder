// The virtual pet of the desktop (src/views/pet) on the phone: it floats over every menu of the app, shows how the
// agents of the paired server do, and says when one finished its turn. Dragged to its place (kept on this phone); a tap opens
// the agent it tells about. Settings > This phone has its switches. It steps aside while the keyboard is up, and
// its clock stops while the app is in the background.
import 'dart:async';
import 'dart:math';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/app_state.dart';
import '../core/prefs.dart';
import '../shell/home.dart';
import 'brain.dart';
import 'painter.dart';

/// The pet's settings, on this phone.
class PetPrefs {
  const PetPrefs({this.on = true, this.walk = true, this.bubbles = true, this.size = 84});
  final bool on, walk, bubbles;
  final int size;

  static const sizes = {64: 'Small', 84: 'Medium', 112: 'Large'};
  static final ValueNotifier<PetPrefs> current = ValueNotifier(const PetPrefs());

  static void load() => current.value = PetPrefs(
        on: Prefs.flag('pet.on') ?? true,
        walk: Prefs.flag('pet.walk') ?? true,
        bubbles: Prefs.flag('pet.bubbles') ?? true,
        size: sizes.containsKey(Prefs.number('pet.size')) ? Prefs.number('pet.size')! : 84,
      );

  static Future<void> set({bool? on, bool? walk, bool? bubbles, int? size}) async {
    final c = current.value;
    current.value = PetPrefs(on: on ?? c.on, walk: walk ?? c.walk, bubbles: bubbles ?? c.bubbles, size: size ?? c.size);
    if (on != null) await Prefs.setFlag('pet.on', on);
    if (walk != null) await Prefs.setFlag('pet.walk', walk);
    if (bubbles != null) await Prefs.setFlag('pet.bubbles', bubbles);
    if (size != null) await Prefs.setNumber('pet.size', size);
  }
}

/// [child] with the pet over it.
class PetLayer extends StatefulWidget {
  const PetLayer({super.key, required this.child});
  final Widget child;
  @override
  State<PetLayer> createState() => _PetLayerState();
}

class _PetLayerState extends State<PetLayer> {
  PetArt? _art;

  @override
  void initState() {
    super.initState();
    PetPrefs.load();
    rootBundle.loadString('assets/pet/pet.json').then((s) {
      if (mounted) setState(() => _art = PetArt.parse(s));
    }).catchError((Object e) => debugPrint('pet: $e'));
  }

  @override
  Widget build(BuildContext context) {
    final keyboard = MediaQuery.viewInsetsOf(context).bottom > 0;
    return Stack(children: [
      Positioned.fill(child: widget.child),
      if (_art != null && !keyboard)
        Positioned.fill(
          child: ValueListenableBuilder<PetPrefs>(
            valueListenable: PetPrefs.current,
            builder: (_, p, _) => p.on ? LayoutBuilder(builder: (_, box) => Pet(art: _art!, prefs: p, area: box.biggest)) : const SizedBox.shrink(),
          ),
        ),
    ]);
  }
}

class Pet extends StatefulWidget {
  const Pet({super.key, required this.art, required this.prefs, required this.area});
  final PetArt art;
  final PetPrefs prefs;
  final Size area;
  @override
  State<Pet> createState() => _PetState();
}

class _PetState extends State<Pet> with WidgetsBindingObserver {
  static final _clock = Stopwatch()..start();
  // (kept while the keyboard hides the pet: what was told is not told again)
  static Brain _brain = Brain();
  static String? _server;

  final _rand = Random();
  final _pose = Pose();
  final _frame = ValueNotifier<int>(0);
  late final ValueNotifier<dynamic> _agents = AppState.instance.events.watch('agents');
  Timer? _timer;
  Mood _mood = Mood.idle;
  Bubble? _bubble;
  /// its place as shares of the free space (0, 0: top left; 1, 1: bottom right)
  Offset _home = const Offset(.97, .82);
  Offset _pos = Offset.zero;
  double? _walkTo;
  bool _dragging = false;
  double _last = 0, _nextWalk = 0, _nextBlink = 0, _nextLook = 0;

  double get _now => _clock.elapsedMicroseconds / 1e6;
  double get _w => widget.prefs.size.toDouble();
  double get _h => _w * widget.art.height / widget.art.width;
  EdgeInsets get _safe => MediaQuery.viewPaddingOf(context);
  Size get _free => Size(max(0, widget.area.width - _w), max(0, widget.area.height - _h - _safe.vertical));

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    final server = AppState.instance.server?.url;
    if (server != _server) {
      _server = server;
      _brain = Brain();
    }
    final p = Prefs.json('pet.place');
    if (p is List && p.length == 2 && p.every((v) => v is num)) {
      _home = Offset((p[0] as num).toDouble().clamp(0, 1), (p[1] as num).toDouble().clamp(0, 1));
    }
    _last = _now;
    _nextWalk = _now + 20;
    _nextBlink = _now + 2;
    _brain.touch(_now);
    _timer = Timer(Duration.zero, _tick);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _goHome();
  }

  @override
  void didUpdateWidget(Pet old) {
    super.didUpdateWidget(old);
    // (a turned phone, another size)
    if (old.area != widget.area || old.prefs.size != widget.prefs.size) _goHome();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _timer?.cancel();
    _frame.dispose();
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    _timer?.cancel();
    if (state == AppLifecycleState.resumed) _timer = Timer(Duration.zero, _tick);
  }

  void _goHome() {
    _walkTo = null;
    _pos = Offset(_free.width * _home.dx, _safe.top + _free.height * _home.dy);
  }

  void _clamp() => _pos = Offset(_pos.dx.clamp(0, _free.width), _pos.dy.clamp(_safe.top, _safe.top + _free.height));

  void _tick() {
    if (!mounted) return;
    final wait = _step();
    _timer = Timer(Duration(milliseconds: (wait * 1000).round()), _tick);
  }

  /// One step; the seconds until the next one.
  double _step() {
    final t = _now, dt = min(t - _last, .1);
    _last = t;
    _brain.look(t, Seen.list(_agents.value));
    final mood = _dragging ? Mood.drag : _brain.mood(t);
    final told = _brain.bubble(t);
    final bubble = widget.prefs.bubbles ? told : null;
    // (the mood is in the label too, for TalkBack)
    var rebuild = !identical(bubble, _bubble) || mood != _mood, paint = false;
    _mood = mood;
    _bubble = bubble;

    // (no walk for who asked Android for no animations)
    final still = MediaQuery.disableAnimationsOf(context);
    if (widget.prefs.walk && !still && mood == Mood.idle && bubble == null) {
      final to = _walkTo;
      if (to == null) {
        if (t >= _nextWalk) _walkTo = (_home.dx + (_rand.nextDouble() - .5) * .6).clamp(0.0, 1.0) * _free.width;
      } else {
        final left = to - _pos.dx, stride = 45 * dt;
        if (left.abs() <= stride) {
          _pos = Offset(to, _pos.dy);
          _walkTo = null;
          _pose.look = Offset.zero;
          _nextWalk = t + 25 + _rand.nextDouble() * 45;
        } else {
          _pos = _pos.translate(stride * left.sign, 0);
          _pose.look = Offset(left.sign, 0);
          _pose.hop = sin(t * 7).abs() * .5;
        }
        rebuild = true;
      }
    } else if (_walkTo != null) {
      _walkTo = null;
      _nextWalk = t + 25;
    }
    if (_walkTo == null && _pose.hop > 0) {
      _pose.hop = max(0, _pose.hop - dt * 3);
      paint = true;
    }

    final lids = _pose.lids;
    if (t >= _nextBlink + .18) {
      _pose.lids = 1;
      _nextBlink = t + 2.5 + _rand.nextDouble() * 4;
    } else if (t >= _nextBlink) {
      _pose.lids = min(1, ((t - _nextBlink) / .09 - 1).abs());
    }
    paint |= lids != _pose.lids;
    if (t >= _nextLook && _walkTo == null && !_dragging) {
      _pose.look = _rand.nextBool() ? Offset.zero : Offset(_rand.nextDouble() * 2 - 1, _rand.nextDouble() - .4);
      _nextLook = t + 3 + _rand.nextDouble() * 4;
      paint = true;
    }

    final lively = !still && mood != Mood.idle;
    if (lively || _walkTo != null) {
      _pose.t = t;
      paint = true;
    }
    if (rebuild) {
      setState(() {});
    }
    if (paint || rebuild) _frame.value++;
    if (_walkTo != null || _pose.hop > 0 || _dragging || t >= _nextBlink - .02) return 1 / 30;
    if (mood == Mood.idle || still) return (_nextBlink - t).clamp(.02, .25);
    // (asleep or waiting it moves slowly)
    return mood == Mood.sleep || mood == Mood.waiting ? .1 : 1 / 30;
  }

  void _tap() {
    final agents = Seen.list(_agents.value);
    final id = _brain.target(agents);
    _brain.dismiss();
    if (id == null) {
      HapticFeedback.selectionClick();
      _brain.love(_now);
    } else {
      _brain.touch(_now);
      Shell.show('agents', target: id);
    }
    _soon();
  }

  void _soon() {
    _timer?.cancel();
    _timer = Timer(Duration.zero, _tick);
  }

  void _dragEnd() {
    if (!_dragging) return;
    _dragging = false;
    final f = _free;
    _home = Offset(f.width > 0 ? _pos.dx / f.width : 0, f.height > 0 ? (_pos.dy - _safe.top) / f.height : 0);
    Prefs.setJson('pet.place', [_home.dx, _home.dy]);
    _nextWalk = _now + 25;
    _brain.touch(_now);
    _soon();
  }

  @override
  Widget build(BuildContext context) {
    final b = _bubble;
    final under = _pos.dy - _safe.top < 52;
    const maxBubble = 240.0;
    // the bubble: on the side of the screen with room, its edge at the pet's
    final left = _pos.dx + _w / 2 < widget.area.width / 2;
    return Stack(children: [
      Positioned(
        left: _pos.dx,
        top: _pos.dy,
        width: _w,
        height: _h,
        child: Semantics(
          button: true,
          label: 'Pet: ${b?.text ?? _mood.name}',
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: _tap,
            onPanStart: (_) {
              _dragging = true;
              _walkTo = null;
              _soon();
            },
            onPanUpdate: (d) => setState(() {
              _pos += d.delta;
              _clamp();
            }),
            onPanEnd: (_) => _dragEnd(),
            onPanCancel: _dragEnd,
            child: RepaintBoundary(child: CustomPaint(painter: PetPainter(widget.art, () => _mood, _pose, repaint: _frame), size: Size(_w, _h))),
          ),
        ),
      ),
      if (b != null)
        Positioned(
          left: left ? max(8, _pos.dx) : null,
          right: left ? null : max(8, widget.area.width - _pos.dx - _w),
          top: under ? _pos.dy + _h + 6 : null,
          bottom: under ? null : widget.area.height - _pos.dy + 6,
          child: GestureDetector(
            onTap: _tap,
            child: Container(
              constraints: const BoxConstraints(maxWidth: maxBubble),
              padding: const EdgeInsets.symmetric(horizontal: 13, vertical: 8),
              decoration: BoxDecoration(
                color: const Color(0xF51B2533),
                borderRadius: BorderRadius.circular(12),
                border: Border.all(color: const Color(0x995C75D9)),
              ),
              child: Text(b.text, maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(color: Color(0xFFF2F5FC), fontSize: 13)),
            ),
          ),
        ),
    ]);
  }
}
