// The state of the Android (AVD) view (web/js/vms-avd.js): the AVD Manager of the machine the Neximus server runs on
// (/api/avd: the SDK, the AVDs, the devices adb sees, the installed system images, the jobs), polled every 2.5 s while
// shown and the app is in the foreground; the jobs (image downloads, APK installs) every 0.8 s while one runs. The
// ends of jobs and of stops are told once.
import 'dart:async';

import 'package:flutter/foundation.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../docker/engine/net.dart';
import 'vm_controller.dart';

final avdNameRe = RegExp(r'^[A-Za-z0-9._-]{1,64}$');
String mb(num n) => n >= 1024 ? '${(n / 1024).toStringAsFixed(n % 1024 == 0 ? 0 : 1)} GB' : '${n.round()} MB';
String gpuLabel(String g) =>
    const {'auto': 'Automatic', 'host': 'Host GPU', 'swiftshader_indirect': 'Software (SwiftShader)', 'angle_indirect': 'ANGLE', 'guest': 'Guest', 'off': 'Off'}[g] ?? g;
const missingLabel = {
  'sdk': 'Android SDK',
  'cmdline-tools': 'Command-line tools (sdkmanager, avdmanager)',
  'emulator': 'Emulator',
  'platform-tools': 'Platform tools (adb)',
  'java': 'Java (JDK)',
  'kvm': 'KVM (fast virtualization)',
};

class AvdController extends ChangeNotifier with LiveHolders {
  // remembered (Prefs 'vms.avdSelected', 'vms.avdView', 'vms.avdStart')
  static String? get _lastSelected => Prefs.str('vms.avdSelected');
  static set _lastSelected(String? v) => Prefs.setStr('vms.avdSelected', v);
  static String get _lastView => Prefs.str('vms.avdView') ?? 'devices';
  static set _lastView(String v) => Prefs.setStr('vms.avdView', v);
  static const J _startDefaults = {'headless': true, 'cold': false, 'wipe': false, 'gpu': '', 'no_boot_anim': false, 'port': null};
  /// the start options last used (wipe is never remembered)
  static J get startOptions {
    final v = Prefs.json('vms.avdStart');
    return {..._startDefaults, if (v is Map) ...v.cast<String, dynamic>(), 'wipe': false};
  }

  static set startOptions(J o) => Prefs.setJson('vms.avdStart', {...o, 'wipe': false});

  J? data;
  String? error;
  String? selected = _lastSelected;
  String view = _lastView;
  bool _loading = false, _disposed = false, _seeded = false;
  Timer? _timer, _jobTimer;
  final Set<String> _seen = {};
  final Set<String> closedJobs = {};

  /// "avd:NAME" → what the page sent (starting…), until the overview shows it
  final Map<String, ({String text, DateTime at})> busy = {};

  /// the available system images (sdkmanager --list), loaded when the images view opens
  J? images;
  bool imagesLoading = false;

  /// a Dependencies run started from here (the SDK install)
  String? depsId;
  bool depsDone = false;
  int? depsExit;
  Timer? _depsTimer;

  void Function(String text, bool error)? onMessage;
  void Function(String key)? openKey;

  Api? get api => AppState.instance.api;

  @override
  void dispose() {
    _disposed = true;
    _timer?.cancel();
    _jobTimer?.cancel();
    _depsTimer?.cancel();
    super.dispose();
  }

  @override
  void notifyListeners() {
    if (!_disposed) super.notifyListeners();
  }

  void changed() => notifyListeners();

  @override
  void onShown(bool shown) {
    _timer?.cancel();
    _timer = null;
    _jobTimer?.cancel();
    if (!shown || _disposed) return;
    poll();
    if (view == 'images' && images == null) loadImages();
    _timer = Timer.periodic(const Duration(milliseconds: 2500), (_) {
      if (AppState.instance.foreground && !_disposed) poll();
    });
  }

  // ---------- data ----------

  J get sdk => asMap(data?['sdk']);
  List<J> get avds => asList(data?['avds']);
  List<J> get running => asList(data?['running']);
  List<J> get jobs => asList(data?['jobs']);
  List<String> get stopping => strList(data?['stopping']);
  List<String> get shells => strList(data?['shells']);
  bool okFor(String what) => asMap(sdk['ok_for'])[what] == true;

  J? avdOf(String name) => avds.where((a) => a['name'] == name).firstOrNull;
  J? runningOf(String serial) => running.where((r) => r['serial'] == serial).firstOrNull;
  J? runningOfAvd(J? a) {
    if (a == null) return null;
    final s = str(a['running_serial']);
    if (s.isNotEmpty) return runningOf(s);
    return running.where((r) => r['avd'] == a['name']).firstOrNull;
  }

  /// what a key is: (avd, run): avd null for a device adb sees that is not an AVD of ours
  ({J? avd, J? run})? current([String? key]) {
    final k = key ?? selected;
    if (data == null || k == null) return null;
    if (k.startsWith('avd:')) {
      final a = avdOf(k.substring(4));
      return a == null ? null : (avd: a, run: runningOfAvd(a));
    }
    final r = runningOf(k.substring(4));
    return r == null ? null : (avd: null, run: r);
  }

  /// the serial the device tools talk to, when the device is up
  static String? serialOf(({J? avd, J? run})? c) => c?.run != null && c!.run!['state'] == 'device' ? str(c.run!['serial']) : null;
  bool isStopping(Object? serial) => serial != null && stopping.contains(str(serial));
  bool isUp(J a) => a['pid'] != null || runningOfAvd(a) != null;

  /// (state class, label): running / busy / paused / stopped / broken
  (String, String) stateOf(({J? avd, J? run}) c) {
    final r = c.run;
    if (r != null && isStopping(r['serial'])) return ('busy', 'stopping…');
    final a = c.avd;
    if (a != null && busy['avd:${a['name']}'] != null) return ('busy', busy['avd:${a['name']}']!.text);
    if (a != null && str(a['broken']).isNotEmpty) return ('broken', 'broken');
    if (r == null) return a?['pid'] != null ? ('busy', 'starting…') : ('stopped', 'stopped');
    if (r['state'] == 'starting') return ('busy', 'starting…');
    if (r['state'] != 'device') return ('paused', str(r['state']));
    if (r['booted'] != true) return ('busy', 'booting…');
    return ('running', r['kind'] == 'device' ? 'connected' : 'running');
  }

  // ---------- polling ----------

  Future<void> poll({bool fresh = false}) async {
    final a = api;
    if (a == null || _loading) return;
    _loading = true;
    try {
      data = asMap(await a.get('/api/avd', query: fresh ? {'fresh': '1'} : null));
      error = null;
      _announce();
    } catch (e) {
      error = '$e';
    } finally {
      _loading = false;
      notifyListeners();
    }
    _pollJobsSoon();
  }

  void _pollJobsSoon() {
    _jobTimer?.cancel();
    if (!shown || !jobs.any((j) => j['done'] != true)) return;
    _jobTimer = Timer(const Duration(milliseconds: 800), () async {
      if (_disposed || !shown || !AppState.instance.foreground) return;
      try {
        final j = asMap(await api!.get('/api/avd/jobs'));
        if (data != null) data = {...data!, 'jobs': j['jobs']};
        _announce();
        notifyListeners();
      } catch (_) {}
      _pollJobsSoon();
    });
  }

  void _announce() {
    for (final j in jobs) {
      final k = 'job|${j['id']}';
      if (_seeded && j['done'] == true && !_seen.contains(k)) {
        final err = j['error'];
        onMessage?.call(err != null ? '${j['title']}: $err' : '${j['title']}: ${j['text']}', err != null && j['cancelled'] != true);
        if (str(j['kind']).startsWith('image-')) {
          images = null;
          if (view == 'images') loadImages();
        }
      }
      if (j['done'] == true) _seen.add(k);
    }
    for (final n in asList(data?['notices'])) {
      final k = 'notice|${n['at']}';
      if (_seeded && !_seen.contains(k)) onMessage?.call(str(n['message']), n['ok'] != true);
      _seen.add(k);
    }
    busy.removeWhere((k, b) => DateTime.now().difference(b.at).inSeconds > 20);
    _seeded = true;
  }

  Future<void> loadImages({bool refresh = false}) async {
    if (imagesLoading) return;
    imagesLoading = true;
    notifyListeners();
    try {
      images = asMap(await api!.get('/api/avd/images/available', query: refresh ? {'refresh': '1'} : null, timeout: const Duration(minutes: 3)));
    } catch (e) {
      images = {'error': '$e', 'images': []};
    } finally {
      imagesLoading = false;
      notifyListeners();
    }
  }

  void setView(String v) {
    if (v == view) return;
    view = v;
    _lastView = v;
    if (v == 'images' && images == null) loadImages();
    notifyListeners();
  }

  void select(String? key) {
    selected = key;
    _lastSelected = key;
    notifyListeners();
  }

  Future<void> redetect() async {
    images = null;
    await poll(fresh: true);
    if (view == 'images') loadImages();
  }

  // ---------- emulator ----------

  J startOpts() {
    final o = {...startOptions, 'wipe': false};
    // a server without a display can only start headless
    if (sdk['display'] != true) o['headless'] = true;
    return o;
  }

  Future<String?> start(J a, [J? opts]) async {
    final k = 'avd:${a['name']}';
    final o = opts ?? startOpts();
    busy[k] = (text: 'starting…', at: DateTime.now());
    notifyListeners();
    String? serial;
    try {
      final r = asMap(await api!.post('/api/avd/start', {'name': a['name'], 'opts': o}));
      serial = asMap(r['running'])['serial']?.toString();
      onMessage?.call('Starting ${str(a['display_name']).isEmpty ? a['name'] : a['display_name']}${o['headless'] == true ? ' (headless)' : ''}…', false);
    } catch (e) {
      onMessage?.call('$e', true);
    }
    busy.remove(k);
    poll();
    return serial;
  }

  Future<void> stop(J? run) async {
    final serial = run?['serial'];
    if (serial == null) return;
    try {
      await api!.post('/api/avd/stop', {'serial': serial});
      if (data != null && !stopping.contains(str(serial))) data = {...data!, 'stopping': [...stopping, str(serial)]};
      notifyListeners();
    } catch (e) {
      onMessage?.call('$e', true);
    }
    poll();
  }

  // ---------- the SDK through the Dependencies run ----------

  void followDeps(String id) {
    depsId = id;
    depsDone = false;
    depsExit = null;
    notifyListeners();
    _depsTimer?.cancel();
    _depsTimer = Timer.periodic(const Duration(milliseconds: 1500), (t) async {
      if (_disposed || depsId != id) return t.cancel();
      try {
        final r = asMap(asMap(await api!.get('/api/deps/run'))['run']);
        final term = asMap(r['terminal']);
        final live = term['state'] == 'running' || term['state'] == 'stopping';
        if (!live && !depsDone) {
          t.cancel();
          depsDone = true;
          depsExit = (term['exitCode'] as num?)?.toInt();
          onMessage?.call(depsExit == 0 ? 'Android SDK installed: looking again.' : 'The install ended: looking again.', depsExit != 0);
          await redetect();
        }
      } catch (_) {}
    });
  }

  void closeDeps() {
    _depsTimer?.cancel();
    depsId = null;
    notifyListeners();
  }

  /// Starts the SDK install: the plan → (asked by the page) → /api/deps/install, asking for sudo when needed.
  Future<String?> installDeps(Future<bool> Function(J plan) confirmPlan, Future<bool> Function(String msg) askSudo, Future<bool> Function() useTerminal) async {
    const keys = ['android-sdk', 'android-emulator'];
    final a = api!;
    final plan = asMap(await a.post('/api/deps/plan', {'keys': keys, 'options': {}}));
    if (asList(plan['steps']).isEmpty) {
      onMessage?.call(asList(plan['skipped']).isNotEmpty ? 'Everything is installed already: Check again.' : 'These items have no installer on this distro.', asList(plan['skipped']).isEmpty);
      return null;
    }
    if (!await confirmPlan(plan)) return null;
    var sudo = 'web';
    for (var attempt = 0; attempt < 4; attempt++) {
      final r = await rawRequest(a, 'POST', '/api/deps/install', body: {'keys': keys, 'options': {}, 'sudo': sudo});
      if (r.ok) {
        followDeps(str(r.map['id']));
        return str(r.map['id']);
      }
      if (r.status == 403 && r.map['needsSudo'] == true) {
        if (await askSudo(r.error)) continue;
        if (await useTerminal()) {
          sudo = 'terminal';
          continue;
        }
        onMessage?.call('Cancelled: some steps need root.', false);
        return null;
      }
      if (r.status == 409 && r.map['run'] is Map) {
        followDeps(str(asMap(r.map['run'])['id']));
        onMessage?.call('An install runs already: shown here.', false);
        return null;
      }
      throw ApiError(r.error);
    }
    return null;
  }
}
