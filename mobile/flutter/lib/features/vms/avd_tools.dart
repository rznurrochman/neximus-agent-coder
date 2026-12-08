// The tools of a running Android device (web/js/vms-avd.js): its screen (screenshots about every second; a tap is a
// tap, a drag a swipe, keys and text sent back), logcat over /ws/avd/logcat (level, tag and text filters, pause,
// clear, save), APK upload and install, `adb shell` in a terminal (/ws/avd/shell), emulator snapshots; and the
// overview of an AVD.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/phone_files.dart';
import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../docker/engine/net.dart';
import 'avd_controller.dart';
import 'vm_controller.dart';

String _stamp() => DateTime.now().toIso8601String().substring(0, 19).replaceAll(RegExp('[:T]'), '-');

// ---------------------------------------------------------------- overview

class AvdOverview extends StatefulWidget {
  const AvdOverview({super.key, required this.c, required this.avd, this.run});
  final AvdController c;
  final J avd;
  final J? run;
  @override
  State<AvdOverview> createState() => _AvdOverviewState();
}

class _AvdOverviewState extends State<AvdOverview> {
  String? _log;

  Future<void> _loadLog() async {
    try {
      final r = asMap(await widget.c.api!.get('/api/avd/log', query: {'name': str(widget.avd['name']), 'n': '80'}));
      if (mounted) setState(() => _log = str(r['log']).isEmpty ? 'No log yet: it is written when Neximus starts the emulator.' : str(r['log']));
    } catch (e) {
      if (mounted) setState(() => _log = '$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final a = widget.avd, r = widget.run;
    final snaps = strList(a['snapshots']);
    Widget chip(String t, [bool live = false]) =>
        Chip(label: Text(t), visualDensity: VisualDensity.compact, side: live ? BorderSide(color: nx.good.withValues(alpha: 0.5)) : null);
    return ListView(padding: const EdgeInsets.all(12), children: [
      Wrap(spacing: 6, runSpacing: 6, children: [
        chip(str(a['android_name']).isEmpty ? 'API ${a['api']}' : str(a['android_name'])),
        chip('API ${a['api']}'),
        chip(str(a['tag_label']).isEmpty ? str(a['tag']) : str(a['tag_label'])),
        chip(str(a['abi'])),
        chip(str(a['device_name']).isEmpty ? str(a['device_id']) : str(a['device_name'])),
        if (r != null) chip(str(r['serial']), true),
        if (r?['headless'] == true) chip('headless'),
      ]),
      if (str(a['broken']).isNotEmpty) Padding(padding: const EdgeInsets.only(top: 8), child: Text(str(a['broken']), style: TextStyle(color: nx.bad))),
      const Gap(8),
      KV('Memory (RAM)', mb(numOf(a['ram_mb']))),
      KV('Internal storage', mb(numOf(a['storage_mb']))),
      KV('SD card', numOf(a['sdcard_mb']) > 0 ? mb(numOf(a['sdcard_mb'])) : 'none'),
      KV('Graphics', gpuLabel(str(a['gpu']))),
      KV('Keyboard', a['keyboard'] == true ? 'hardware keyboard' : 'on-screen only'),
      KV('Device frame', a['frame'] == true ? 'shown' : 'hidden'),
      KV('System image', str(a['image_pkg']), mono: true),
      KV('Size on disk', mb(numOf(a['size_on_disk_mb']))),
      KV('Folder', str(a['path']), mono: true, copy: true),
      KV('Snapshots on disk', snaps.isEmpty ? 'none' : snaps.join(', ')),
      if (r != null)
        KV('Running', '${r['serial']}${r['port'] != null ? ' · console port ${r['port']}' : ''}${r['pid'] != null ? ' · PID ${r['pid']}' : ''}${r['booted'] == true ? ' · booted' : ' · booting'}'),
      ExpansionTile(
        tilePadding: EdgeInsets.zero,
        title: const Text('Emulator log'),
        onExpansionChanged: (open) {
          if (open) _loadLog();
        },
        children: [MonoBlock(_log ?? '…', maxHeight: 360)],
      ),
    ]);
  }
}

// ---------------------------------------------------------------- screen

class AvdScreen extends StatefulWidget {
  const AvdScreen({super.key, required this.c, required this.serial, required this.booted});
  final AvdController c;
  final String serial;
  final bool booted;
  @override
  State<AvdScreen> createState() => _AvdScreenState();
}

class _AvdScreenState extends State<AvdScreen> {
  static bool _live = true;
  ui.Image? _img;
  Uint8List? _png;
  bool _busy = false;
  String? _msg;
  int _ms = 0;
  Timer? _timer;
  Offset? _down;
  DateTime? _downAt;
  Offset? _last;
  final _text = TextEditingController();

  @override
  void initState() {
    super.initState();
    _shot();
  }

  @override
  void dispose() {
    _timer?.cancel();
    _img?.dispose();
    _text.dispose();
    super.dispose();
  }

  bool get _visible => mounted && TickerMode.valuesOf(context).enabled && AppState.instance.foreground;

  Future<void> _shot() async {
    if (_busy || !mounted) return;
    _timer?.cancel();
    _busy = true;
    final t0 = DateTime.now();
    try {
      final bytes = await widget.c.api!.bytes('/api/avd/screen', query: {'serial': widget.serial, 't': '${t0.millisecondsSinceEpoch}'});
      final img = await decodeImageFromList(bytes);
      if (!mounted) {
        img.dispose();
        return;
      }
      final old = _img;
      setState(() {
        _img = img;
        _png = bytes;
        _msg = null;
        _ms = DateTime.now().difference(t0).inMilliseconds;
      });
      old?.dispose();
    } catch (e) {
      if (mounted) setState(() => _msg = '$e');
    } finally {
      _busy = false;
      if (mounted && _live) {
        final wait = 1000 - DateTime.now().difference(t0).inMilliseconds;
        _timer = Timer(Duration(milliseconds: wait < 150 ? 150 : wait), () {
          if (_visible) {
            _shot();
          } else if (mounted) {
            // hidden: look again later (cheap), take a screenshot only when shown
            _timer = Timer.periodic(const Duration(seconds: 1), (t) {
              if (!mounted) return t.cancel();
              if (_visible) {
                t.cancel();
                _shot();
              }
            });
          }
        });
      }
    }
  }

  Future<void> _send(J what) async {
    try {
      await widget.c.api!.post('/api/avd/input', {'serial': widget.serial, ...what});
      _timer?.cancel();
      _timer = Timer(const Duration(milliseconds: 350), _shot);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  /// a point of the widget → a pixel of the screenshot (the image is drawn contained and centred)
  Offset? _at(Offset p, Size box) {
    final img = _img;
    if (img == null) return null;
    final w = img.width.toDouble(), h = img.height.toDouble();
    final k = (box.width / w) < (box.height / h) ? box.width / w : box.height / h;
    final ox = (box.width - w * k) / 2, oy = (box.height - h * k) / 2;
    final x = (p.dx - ox) / k, y = (p.dy - oy) / k;
    if (x < 0 || y < 0 || x >= w || y >= h) return null;
    return Offset(x, y);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    Widget key(String k, IconData icon, String label) => Tooltip(
          message: label,
          child: IconButton.filledTonal(onPressed: () => _send({'key': k}), icon: Icon(icon)),
        );
    final screen = LayoutBuilder(builder: (context, box) {
      final size = Size(box.maxWidth, box.maxHeight);
      return GestureDetector(
        behavior: HitTestBehavior.opaque,
        onPanStart: (d) {
          _down = _at(d.localPosition, size);
          _downAt = DateTime.now();
          _last = _down;
        },
        onPanUpdate: (d) => _last = _at(d.localPosition, size) ?? _last,
        onPanEnd: (_) {
          final from = _down, to = _last;
          _down = null;
          if (from == null || to == null || _img == null) return;
          final far = (to - from).distance > (_img!.width / 60 < 12 ? 12 : _img!.width / 60);
          final ms = DateTime.now().difference(_downAt ?? DateTime.now()).inMilliseconds.clamp(100, 2000);
          if (far) {
            _send({
              'swipe': {'x1': from.dx.round(), 'y1': from.dy.round(), 'x2': to.dx.round(), 'y2': to.dy.round(), 'ms': ms}
            });
          } else {
            _send({
              'tap': {'x': from.dx.round(), 'y': from.dy.round()}
            });
          }
        },
        onTapUp: (d) {
          final p = _at(d.localPosition, size);
          if (p != null) {
            _send({
              'tap': {'x': p.dx.round(), 'y': p.dy.round()}
            });
          }
        },
        child: Container(
          color: nx.termBg,
          alignment: Alignment.center,
          child: _img == null
              ? Padding(
                  padding: const EdgeInsets.all(16),
                  child: Text(_msg ?? (widget.booted ? 'Loading the screen…' : 'The device is booting: the screen shows once it is up.'),
                      textAlign: TextAlign.center, style: TextStyle(color: _msg != null ? nx.bad : Colors.white70)),
                )
              : RawImage(image: _img, fit: BoxFit.contain, width: size.width, height: size.height, filterQuality: FilterQuality.medium),
        ),
      );
    });
    final tools = Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
      Wrap(spacing: 4, runSpacing: 4, alignment: WrapAlignment.center, children: [
        key('KEY_BACK', Icons.arrow_back, 'Back'),
        key('KEY_HOME', Icons.circle_outlined, 'Home'),
        key('KEY_RECENTS', Icons.crop_square, 'Recent apps'),
        key('KEY_POWER', Icons.power_settings_new, 'Power (screen on / off)'),
        key('KEY_VOLUME_DOWN', Icons.volume_down, 'Volume down'),
        key('KEY_VOLUME_UP', Icons.volume_up, 'Volume up'),
      ]),
      const Gap(6),
      Row(children: [
        Expanded(
          child: TextField(
            controller: _text,
            maxLength: 1000,
            autocorrect: false,
            decoration: const InputDecoration(hintText: 'Text to type on the device…', counterText: ''),
            onSubmitted: (t) {
              if (t.isEmpty) return;
              _send({'text': t});
              _text.clear();
            },
          ),
        ),
        IconButton(
          tooltip: 'Send',
          icon: const Icon(Icons.send),
          onPressed: () {
            if (_text.text.isEmpty) return;
            _send({'text': _text.text});
            _text.clear();
          },
        ),
        IconButton(tooltip: 'Enter', icon: const Icon(Icons.keyboard_return), onPressed: () => _send({'key': 'KEY_ENTER'})),
        IconButton(tooltip: 'Backspace', icon: const Icon(Icons.backspace_outlined), onPressed: () => _send({'key': 'KEY_DEL'})),
      ]),
      Wrap(crossAxisAlignment: WrapCrossAlignment.center, children: [
        Row(mainAxisSize: MainAxisSize.min, children: [
          Switch(
            value: _live,
            onChanged: (v) {
              setState(() => _live = v);
              if (v) _shot();
            },
          ),
          const Text('Live'),
        ]),
        IconButton(tooltip: 'Take a screenshot now', icon: const Icon(Icons.refresh), onPressed: _shot),
        IconButton(
          tooltip: 'Save the screenshot (PNG)',
          icon: const Icon(Icons.save_alt),
          onPressed: _png == null
              ? null
              : () async {
                  final saved = await savePhoneFile('screenshot-${widget.serial}-${_stamp()}.png', _png!);
                  if (saved && context.mounted) toast(context, 'Saved');
                },
        ),
        if (_img != null) Text('${_img!.width} × ${_img!.height} · $_ms ms', style: TextStyle(color: nx.muted, fontSize: 12)),
      ]),
    ]);
    return LayoutBuilder(builder: (context, box) {
      // side by side when there is room (landscape tablets), stacked on a phone
      if (box.maxWidth >= 720 && box.maxWidth > box.maxHeight) {
        return Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Expanded(child: screen),
          SizedBox(width: 320, child: SingleChildScrollView(padding: const EdgeInsets.all(10), child: tools)),
        ]);
      }
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Expanded(child: screen),
        Padding(padding: const EdgeInsets.fromLTRB(8, 6, 8, 4), child: tools),
      ]);
    });
  }
}

// ---------------------------------------------------------------- logcat

const _levels = [('V', 'Verbose'), ('D', 'Debug'), ('I', 'Info'), ('W', 'Warn'), ('E', 'Error'), ('F', 'Fatal')];
const _maxLog = 5000;

class AvdLogcat extends StatefulWidget {
  const AvdLogcat({super.key, required this.c, required this.serial});
  final AvdController c;
  final String serial;
  @override
  State<AvdLogcat> createState() => _AvdLogcatState();
}

class _AvdLogcatState extends State<AvdLogcat> {
  static String _level = '';
  final _tag = TextEditingController();
  final _q = TextEditingController();
  final _scroll = ScrollController();
  final List<J> _lines = [];
  final List<J> _held = [];
  WebSocket? _ws;
  String _state = 'connecting…';
  bool _paused = false, _follow = true;
  Timer? _debounce;
  bool _wasForeground = true;

  @override
  void initState() {
    super.initState();
    _scroll.addListener(() {
      if (!_scroll.hasClients) return;
      _follow = _scroll.position.pixels >= _scroll.position.maxScrollExtent - 30;
    });
    AppState.instance.addListener(_lifecycle);
    _connect(false);
  }

  /// the socket closes in the background (adb logcat ends) and opens again when the app is back
  void _lifecycle() {
    final fg = AppState.instance.foreground;
    if (fg == _wasForeground) return;
    _wasForeground = fg;
    if (fg) {
      _connect(true);
    } else {
      _ws?.close();
      _ws = null;
    }
  }

  @override
  void dispose() {
    AppState.instance.removeListener(_lifecycle);
    _debounce?.cancel();
    _ws?.close();
    _tag.dispose();
    _q.dispose();
    _scroll.dispose();
    super.dispose();
  }

  Future<void> _connect(bool reset) async {
    _ws?.close();
    _ws = null;
    if (reset) {
      _lines.clear();
      _held.clear();
    }
    setState(() => _state = 'connecting…');
    try {
      final ws = await widget.c.api!.ws('/ws/avd/logcat', {'serial': widget.serial, 'level': _level, 'tag': _tag.text.trim(), 'q': _q.text.trim(), 'backlog': '1000'});
      if (!mounted) {
        ws.close();
        return;
      }
      _ws = ws;
      setState(() => _state = 'live');
      ws.listen((m) {
        if (!mounted || _ws != ws || m is! String) return;
        final v = asMap(jsonDecode(m));
        if (v['t'] == 'lines') {
          final lines = asList(v['d']);
          if (_paused) {
            _held.addAll(lines);
            if (_held.length > _maxLog) _held.removeRange(0, _held.length - _maxLog);
            setState(() => _state = 'paused · ${_held.length} new');
          } else {
            _add(lines);
          }
        } else if (v['t'] == 'error') {
          setState(() => _state = str(v['d']));
          toast(context, str(v['d']), error: true);
        } else if (v['t'] == 'end') {
          setState(() => _state = 'ended: the device went away');
        }
      }, onDone: () {
        if (mounted && _ws == ws && !_state.startsWith('ended')) setState(() => _state = 'closed');
      }, cancelOnError: true);
    } catch (e) {
      if (mounted) setState(() => _state = '$e');
    }
  }

  void _add(List<J> lines) {
    if (lines.isEmpty) return;
    setState(() {
      _lines.addAll(lines);
      if (_lines.length > _maxLog) _lines.removeRange(0, _lines.length - _maxLog);
    });
    if (_follow) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (_scroll.hasClients) _scroll.jumpTo(_scroll.position.maxScrollExtent);
      });
    }
  }

  void _refilter() {
    _debounce?.cancel();
    _debounce = Timer(const Duration(milliseconds: 350), () => _connect(true));
  }

  Color _color(Nx nx, String l) => switch (l) { 'E' || 'F' => nx.bad, 'W' => nx.warn, 'I' => nx.good, 'D' => nx.accent2, _ => nx.muted };

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(8, 6, 8, 2),
        child: FieldRow([
          Pick<String>('Level', _level, [('', 'All levels'), for (final (k, l) in _levels) (k, '$k · $l+')], (v) {
            setState(() => _level = v);
            _refilter();
          }),
          Field('Tag', _tag, mono: true, onChanged: (_) => _refilter()),
          Field('Text in tag or message', _q, onChanged: (_) => _refilter()),
        ]),
      ),
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 4),
        child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, children: [
          TextButton.icon(
            onPressed: () {
              setState(() => _paused = !_paused);
              if (!_paused) {
                final held = List<J>.from(_held);
                _held.clear();
                _add(held);
                setState(() => _state = 'live');
              }
            },
            icon: Icon(_paused ? Icons.play_arrow : Icons.pause),
            label: Text(_paused ? 'Resume' : 'Pause'),
          ),
          TextButton.icon(
            onPressed: () async {
              await run(context, () => widget.c.api!.post('/api/avd/logcat/clear', {'serial': widget.serial}));
              setState(() {
                _lines.clear();
                _held.clear();
              });
            },
            icon: const Icon(Icons.clear_all),
            label: const Text('Clear'),
          ),
          TextButton.icon(
            onPressed: _lines.isEmpty
                ? null
                : () async {
                    final text = _lines
                        .map((x) => str(x['level']).isNotEmpty ? '${x['time']} ${'${x['pid']}'.padLeft(5)} ${'${x['tid']}'.padLeft(5)} ${x['level']} ${x['tag']}: ${x['msg']}' : str(x['msg']))
                        .join('\n');
                    final saved = await savePhoneFile('logcat-${widget.serial}-${_stamp()}.txt', Uint8List.fromList(utf8.encode('$text\n')));
                    if (saved && context.mounted) toast(context, 'Saved');
                  },
            icon: const Icon(Icons.save_alt),
            label: const Text('Save'),
          ),
          Padding(padding: const EdgeInsets.only(left: 6), child: Text(_state, style: TextStyle(color: nx.muted, fontSize: 12.5))),
        ]),
      ),
      Expanded(
        child: Container(
          color: nx.termBg,
          child: ListView.builder(
            controller: _scroll,
            itemCount: _lines.length,
            itemExtent: null,
            itemBuilder: (context, i) {
              final x = _lines[i];
              final l = str(x['level']);
              if (l.isEmpty) return Text(str(x['msg']), style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted));
              final t = str(x['time']);
              return Padding(
                padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
                child: Text.rich(
                  TextSpan(children: [
                    TextSpan(text: '${t.length >= 14 ? t.substring(6, 14) : t} ', style: TextStyle(color: nx.muted)),
                    TextSpan(text: '$l ', style: TextStyle(color: _color(nx, l), fontWeight: FontWeight.w700)),
                    TextSpan(text: '${x['tag']}: ', style: TextStyle(color: _color(nx, l))),
                    TextSpan(text: str(x['msg']), style: const TextStyle(color: Color(0xFFE6EDFA))),
                  ]),
                  style: const TextStyle(fontFamily: mono, fontSize: 11.5, height: 1.3),
                ),
              );
            },
          ),
        ),
      ),
    ]);
  }
}

// ---------------------------------------------------------------- apps

class AvdApps extends StatefulWidget {
  const AvdApps({super.key, required this.c, required this.serial});
  final AvdController c;
  final String serial;
  @override
  State<AvdApps> createState() => _AvdAppsState();
}

class _AvdAppsState extends State<AvdApps> {
  UploadCancel? _cancel;
  String _name = '';
  int _sent = 0, _total = 0;

  Future<void> _pick() async {
    final files = await pickFiles(multiple: false, extensions: const ['apk']);
    if (files.isEmpty || !mounted) return;
    final f = files.first;
    if (!f.name.toLowerCase().endsWith('.apk')) return toast(context, 'Choose an .apk file.', error: true);
    if (f.size > 512 * 1024 * 1024) return toast(context, 'The APK is larger than 512 MB.', error: true);
    if (_cancel != null) return toast(context, 'An upload runs already.', error: true);
    final cancel = UploadCancel();
    setState(() {
      _cancel = cancel;
      _name = f.name;
      _sent = 0;
      _total = f.size;
    });
    try {
      await uploadPicked(widget.c.api!, '/api/avd/apk', f, method: 'POST', query: {'serial': widget.serial, 'name': f.name}, cancel: cancel, progress: (s, t) {
        if (mounted) {
          setState(() {
            _sent = s;
            _total = t;
          });
        }
      });
      if (mounted) toast(context, 'Uploaded ${f.name}: installing…');
      widget.c.poll();
    } catch (e) {
      if (mounted) toast(context, cancel.cancelled ? 'Upload cancelled.' : '$e', error: !cancel.cancelled);
    } finally {
      if (mounted) setState(() => _cancel = null);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final jobs = widget.c.jobs.where((j) => j['kind'] == 'apk-install' && j['target'] == widget.serial && !widget.c.closedJobs.contains(str(j['id']))).toList().reversed.toList();
    return ListView(padding: const EdgeInsets.only(bottom: 24), children: [
      Section(title: 'Install an APK', children: [
        OutlinedButton.icon(onPressed: _cancel == null ? _pick : null, icon: const Icon(Icons.upload_file), label: const Text('Choose an .apk on this phone')),
        const Gap(6),
        const Note('Up to 512 MB · installed with adb install -r -t (replaces an older version, test builds allowed).'),
        if (_cancel != null) ...[
          const Gap(8),
          Text(_name, overflow: TextOverflow.ellipsis),
          const Gap(4),
          LinearProgressIndicator(value: _total > 0 ? _sent / _total : null),
          Row(children: [
            Expanded(child: Text('${humanBytes(_sent)} of ${humanBytes(_total)}', style: TextStyle(color: nx.muted, fontSize: 12))),
            TextButton(onPressed: () => _cancel?.cancel(), child: const Text('Cancel')),
          ]),
        ],
      ]),
      Section(title: 'Installs on this device', children: [
        if (jobs.isEmpty) const Note('None yet.'),
        for (final j in jobs) AvdJobTile(c: widget.c, j: j),
      ]),
    ]);
  }
}

/// A job (image download / removal, APK install) with its progress and Cancel / Close.
class AvdJobTile extends StatelessWidget {
  const AvdJobTile({super.key, required this.c, required this.j});
  final AvdController c;
  final J j;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final done = j['done'] == true;
    final pct = j['percent'] is num ? (j['percent'] as num).toDouble() : null;
    final id = str(j['id']);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Row(children: [
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Text(str(j['title']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
            if (!done) Padding(padding: const EdgeInsets.symmetric(vertical: 3), child: LinearProgressIndicator(value: pct == null ? null : pct / 100, minHeight: 3)),
            Text(j['error'] != null ? str(j['error']) : '${pct != null && !done ? '${pct.round()}% · ' : ''}${j['text']}',
                style: TextStyle(fontSize: 12, color: j['error'] != null ? nx.bad : nx.muted), maxLines: 2, overflow: TextOverflow.ellipsis),
          ]),
        ),
        if (done)
          TextButton(
            onPressed: () async {
              c.closedJobs.add(id);
              c.changed();
              try {
                await c.api!.delete('/api/avd/jobs/${Uri.encodeComponent(id)}');
              } catch (_) {}
              c.poll();
            },
            child: const Text('Close'),
          )
        else if (j['kind'] != 'apk-install')
          TextButton(
            style: TextButton.styleFrom(foregroundColor: nx.bad),
            onPressed: () async {
              await run(context, () => c.api!.post('/api/avd/jobs/${Uri.encodeComponent(id)}/cancel'));
              c.poll();
            },
            child: const Text('Cancel'),
          ),
      ]),
    );
  }
}

// ---------------------------------------------------------------- shell

class AvdShell extends StatelessWidget {
  const AvdShell({super.key, required this.c, required this.serial});
  final AvdController c;
  final String serial;
  @override
  Widget build(BuildContext context) {
    final open = c.shells.contains(serial);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(8, 4, 8, 4),
        child: Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
          if (!open)
            FilledButton.icon(
              onPressed: () async {
                final ok = await run(context, () => c.api!.post('/api/avd/shell', {'serial': serial}));
                if (ok != null && c.data != null) {
                  c.data = {...c.data!, 'shells': [...c.shells, serial]};
                  c.changed();
                }
              },
              icon: const Icon(Icons.terminal),
              label: const Text('Open adb shell'),
            ),
          OutlinedButton(
            onPressed: !open
                ? null
                : () async {
                    await run(context, () => c.api!.delete('/api/avd/shell', null, {'serial': serial}));
                    if (c.data != null) {
                      c.data = {...c.data!, 'shells': c.shells.where((s) => s != serial).toList()};
                      c.changed();
                    }
                  },
            child: const Text('Close shell'),
          ),
          if (open)
            IconButton(
              tooltip: 'Full screen',
              icon: const Icon(Icons.fullscreen),
              onPressed: () => pushPage(context, title: 'adb shell', subtitle: serial, body: ServerTerminal(path: '/ws/avd/shell', query: {'id': serial})),
            ),
          Text('adb -s $serial shell', style: const TextStyle(fontFamily: mono, fontSize: 12)),
        ]),
      ),
      Expanded(
        child: open
            ? ServerTerminal(key: ValueKey('shell|$serial'), path: '/ws/avd/shell', query: {'id': serial}, autofocus: false)
            : const EmptyState(icon: Icons.terminal, title: 'adb shell', message: 'A shell on the device, in a terminal of the server.'),
      ),
    ]);
  }
}

// ---------------------------------------------------------------- snapshots

class AvdSnapshots extends StatefulWidget {
  const AvdSnapshots({super.key, required this.c, required this.serial, required this.emulator});
  final AvdController c;
  final String serial;
  final bool emulator;
  @override
  State<AvdSnapshots> createState() => _AvdSnapshotsState();
}

class _AvdSnapshotsState extends State<AvdSnapshots> {
  List<J>? _list;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    if (!widget.emulator) return;
    try {
      final r = asMap(await widget.c.api!.get('/api/avd/snapshots', query: {'serial': widget.serial}));
      if (mounted) {
        setState(() {
          _list = asList(r['snapshots']);
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  Future<void> _save() async {
    final n = (await prompt(context, 'Save a snapshot', initial: 'snap-${_stamp().substring(0, 16)}', hint: 'Letters, digits, dot, dash and underscore.'))?.trim();
    if (n == null || n.isEmpty || !mounted) return;
    if (!avdNameRe.hasMatch(n)) return toast(context, 'Snapshot names: letters, digits, dot, dash and underscore, at most 64.', error: true);
    toast(context, 'Saving the snapshot…');
    await run(context, () => widget.c.api!.post('/api/avd/snapshots', {'serial': widget.serial, 'name': n, 'action': 'save'}), done: 'Snapshot $n saved.');
    _load();
  }

  Future<void> _loadSnap(String name) async {
    if (!await confirm(context, 'Load snapshot', message: 'Go back to snapshot "$name"? What happened on the device since is lost (unless saved in another snapshot).', ok: 'Load')) return;
    if (!mounted) return;
    await run(context, () => widget.c.api!.post('/api/avd/snapshots', {'serial': widget.serial, 'name': name, 'action': 'load'}), done: 'Snapshot $name loaded.');
    _load();
  }

  Future<void> _delete(String name) async {
    if (!await confirm(context, 'Delete snapshot', message: 'Delete snapshot "$name"? This cannot be undone.', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    await run(context, () => widget.c.api!.delete('/api/avd/snapshots', null, {'serial': widget.serial, 'name': name}), done: 'Snapshot $name deleted.');
    _load();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(padding: const EdgeInsets.only(bottom: 24), children: [
        Section(
          title: 'Snapshots',
          trailing: Wrap(children: [
            IconButton(tooltip: 'Save a snapshot', icon: const Icon(Icons.add_a_photo_outlined), onPressed: widget.emulator ? _save : null),
            IconButton(tooltip: 'Refresh', icon: const Icon(Icons.refresh), onPressed: _load),
          ]),
          children: [
            const Note(
                'A snapshot keeps the whole running state of the emulator (apps, memory, screen); loading one goes back to it in seconds. The emulator saves default_boot itself when it stops (quick boot).'),
            if (!widget.emulator) const Note('Snapshots are for emulators.'),
            if (_error != null) Text(_error!, style: TextStyle(color: nx.bad)),
            if (widget.emulator && _list == null && _error == null) const LinearProgressIndicator(minHeight: 2),
            if (_list != null && _list!.isEmpty) const Note('No snapshot yet.'),
            for (final s in _list ?? const <J>[])
              ListTile(
                contentPadding: EdgeInsets.zero,
                leading: const Icon(Icons.photo_camera_outlined),
                title: Text(str(s['name'])),
                subtitle: Text('${s['size']} · ${s['date']}'),
                trailing: Wrap(children: [
                  TextButton(onPressed: () => _loadSnap(str(s['name'])), child: const Text('Load')),
                  IconButton(tooltip: 'Delete', icon: Icon(Icons.delete_outline, color: nx.bad), onPressed: () => _delete(str(s['name']))),
                ]),
              ),
          ],
        ),
      ]),
    );
  }
}
