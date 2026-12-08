// The Debug menu's state: the project and its launch configurations, breakpoints and watches
// (/api/debug/project), the session on the server (/api/debug/state, polled), its console, the source shown.
import 'dart:async';

import 'package:flutter/foundation.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../code/dev_common.dart';

/// A console line: kind (0 out, 1 err, 2 info, 3 important, 6 neximus, 7 bad) and its text.
class ConsoleLine {
  const ConsoleLine(this.kind, this.text);
  final int kind;
  final String text;
}

class DebugState extends ChangeNotifier {
  DebugState(this.api);
  final Api api;

  DevProjects? projects;
  String folder = '';
  /// {configs, launchError, hasLaunch, suggested, templates, breakpoints, watches, lastConfig, adapters}
  Map<String, dynamic>? proj;
  int configIndex = 0;
  /// the variables opened (scope/name/…), and the ones closed by hand ("-key")
  final Set<String> openVars = {};
  /// the session (null: none): {name, state, status, reason, exception, thread, threads, frames, frame, excFilters, verified…}
  Map<String, dynamic>? sess;
  final List<ConsoleLine> console = [];
  int seq = 0;
  int version = -1;
  /// what went wrong starting (or launch.json's error)
  String hint = '';

  /// the source shown: its path, lines, the current line (from 1)
  String srcPath = '';
  List<String> srcLines = const [];
  int? srcLine;
  /// bumps when the source view should scroll to [srcLine]
  int scrollTick = 0;

  /// asks the page to show a tab
  final ValueNotifier<int?> showTab = ValueNotifier(null);

  /// whether the page is on screen (a hidden menu does not poll)
  bool Function()? isVisible;

  Timer? _timer;
  bool _disposed = false;
  bool _polling = false;

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    _timer?.cancel();
    showTab.dispose();
    super.dispose();
  }

  // ---------- polling the session (fast while one runs, slow otherwise, never in the background) ----------

  void startPolling() {
    _timer?.cancel();
    _schedule(Duration.zero);
  }

  void _schedule(Duration d) {
    _timer?.cancel();
    if (_disposed) return;
    _timer = Timer(d, () async {
      if (_disposed) return;
      if (AppState.instance.foreground && (isVisible?.call() ?? true)) await poll();
      _schedule(Duration(milliseconds: sess != null ? 500 : 2000));
    });
  }

  Future<void> poll() async {
    if (_polling) return;
    _polling = true;
    try {
      final r = asMap(await api.get('/api/debug/state', query: {'since': seq}));
      for (final l in asList(r['console'])) {
        final a = asList(l);
        if (a.length >= 3) console.add(ConsoleLine(intOf(a[1]), str(a[2])));
      }
      if (console.length > 5000) console.removeRange(0, console.length - 5000);
      final grew = asList(r['console']).isNotEmpty;
      seq = intOf(r['seq'], seq);
      final was = sess;
      sess = r['session'] is Map ? asMap(r['session']) : null;
      final v = intOf(r['version'], version);
      if (v != version) {
        version = v;
        await _onState(was);
        _notify();
      } else if (grew) {
        _notify();
      }
    } catch (_) {
    } finally {
      _polling = false;
    }
  }

  Future<void> _onState(Map<String, dynamic>? was) async {
    final s = sess;
    if (s != null && s['state'] == 'stopped') {
      final frames = asList(s['frames']);
      final i = intOf(s['frame']);
      final f = i < frames.length ? asMap(frames[i]) : null;
      if (f != null && str(f['path']).isNotEmpty) await openSource(str(f['path']), line: intOf(f['line']), notify: false);
    } else if (srcLine != null) {
      srcLine = null;
    }
    if (s == null && was != null) await refreshBps(notify: false);
  }

  bool get running => sess != null;
  bool get stopped => sess?['state'] == 'stopped';
  String get state => str(sess?['state']);

  // ---------- projects ----------

  Future<void> loadProjects() async {
    try {
      final p = await DevProjects.load(api, '/api/debug/projects');
      projects = p;
      if (folder.isEmpty) {
        // the project open last time on this phone (when the server still offers it), else the server's
        final saved = Prefs.str('debug.folder') ?? '';
        final known = saved.isNotEmpty && (saved == p.current || p.list.any((x) => x.folder == saved));
        folder = known ? saved : (p.current.isNotEmpty ? p.current : (p.list.firstOrNull?.folder ?? ''));
      }
      _notify();
      if (folder.isNotEmpty) await loadProject();
    } catch (e) {
      hint = '$e';
      _notify();
    }
  }

  String get folderLabel => folder.isEmpty ? '' : (projects?.labelOf(folder) ?? folder);

  Future<void> setFolder(String f) async {
    await api.post('/api/debug/folder', {'folder': f});
    folder = f;
    Prefs.setStr('debug.folder', f);
    srcPath = '';
    srcLines = const [];
    srcLine = null;
    proj = null;
    await loadProjects();
  }

  Future<void> loadProject() async {
    try {
      proj = asMap(await api.get('/api/debug/project', query: {'folder': folder, 'file': srcPath}));
      final list = configs;
      // the configuration picked last on this phone for this project, else the one the server ran last
      final mine = str(asMap(Prefs.json('debug.configs'))[folder]);
      var i = mine.isEmpty ? -1 : list.indexWhere((c) => str(asMap(c)['name']) == mine);
      if (i < 0) {
        final last = str(proj!['lastConfig']);
        i = list.indexWhere((c) => str(asMap(c)['name']) == last);
      }
      configIndex = i < 0 ? 0 : i;
      hint = proj!['launchError'] == null ? '' : 'launch.json: ${proj!['launchError']}';
    } catch (e) {
      proj = null;
      hint = '$e';
    }
    _notify();
  }

  /// The configurations of launch.json, else the suggested ones.
  List<dynamic> get configs => asList(proj?['configs']).isNotEmpty ? asList(proj?['configs']) : asList(proj?['suggested']);
  bool get suggested => asList(proj?['configs']).isEmpty;
  Map<String, dynamic>? get config => configIndex < configs.length ? asMap(configs[configIndex]) : null;
  List<Map<String, dynamic>> get breakpoints => asList(proj?['breakpoints']).map(asMap).toList();
  List<String> get watches => asList(proj?['watches']).map(str).toList();

  void selectConfig(int i) {
    configIndex = i;
    final name = str(config?['name']);
    if (folder.isNotEmpty && name.isNotEmpty) {
      Prefs.setJson('debug.configs', {...asMap(Prefs.json('debug.configs')), folder: name});
    }
    _notify();
  }

  // ---------- the session ----------

  /// Starts the configuration picked; true when the server asks for a process to attach to.
  Future<bool> start([Map<String, dynamic> extra = const {}]) async {
    final cfg = config;
    if (cfg == null) throw ApiError('No launch configuration: make one with Configurations › New configuration.');
    final body = {
      'folder': folder,
      'file': srcPath,
      'line': srcLine ?? 0,
      if (suggested) 'config': cfg else 'name': cfg['name'],
      ...extra,
    };
    try {
      final r = asMap(await api.post('/api/debug/start', body));
      if (r['pickProcess'] == true) return true;
      hint = '';
      _notify();
      await poll();
    } catch (e) {
      hint = '$e';
      _notify();
    }
    return false;
  }

  Future<void> attach(int pid, String adapter) async {
    await api.post('/api/debug/start', {
      'folder': folder,
      'config': {'name': 'Attach to $pid', 'type': adapter, 'request': 'attach', 'processId': pid},
      'file': srcPath,
    });
    await poll();
  }

  Future<void> control(String cmd) async {
    await api.post('/api/debug/control', {'cmd': cmd});
    await poll();
  }

  Future<void> selectFrame(int index) async {
    await api.post('/api/debug/frame', {'index': index});
    await poll();
  }

  Future<void> selectThread(int thread) async {
    await api.post('/api/debug/frame', {'thread': thread});
    await poll();
  }

  Future<Map<String, dynamic>> evaluate(String expr, {String context = 'repl'}) async => asMap(await api.post('/api/debug/evaluate', {'expr': expr, 'context': context}));

  void addConsole(int kind, String text) {
    console.add(ConsoleLine(kind, text));
    _notify();
  }

  void clearConsole() {
    console.clear();
    _notify();
  }

  // ---------- the source ----------

  Future<void> openSource(String path, {int? line, bool notify = true}) async {
    if (path != srcPath) {
      final r = asMap(await api.get('/api/debug/source', query: {'path': path}));
      srcPath = path;
      srcLines = str(r['text']).split('\n');
    }
    srcLine = line;
    scrollTick++;
    if (notify) _notify();
  }

  /// A file of the project typed in the page (relative), or a full path.
  String absPath(String p) => p.startsWith('/') ? p : '$folder/$p';

  /// The path shown: relative to the project when inside it.
  String shortPath(String p) => p.startsWith('$folder/') ? p.substring(folder.length + 1) : p;

  // ---------- breakpoints and watches ----------

  Future<void> refreshBps({bool notify = true}) async {
    try {
      final p = asMap(await api.get('/api/debug/project', query: {'folder': folder, 'file': srcPath}));
      if (proj != null) {
        proj!['breakpoints'] = p['breakpoints'];
        proj!['watches'] = p['watches'];
      }
    } catch (_) {}
    if (notify) _notify();
  }

  Future<void> bps(Map<String, dynamic> body) async {
    await api.post('/api/debug/bps', {'folder': folder, ...body});
    await refreshBps();
  }

  Map<String, dynamic>? bpAt(String path, int line) => breakpoints.where((b) => str(b['path']) == path && intOf(b['line']) == line).firstOrNull;

  /// The server's word on a breakpoint: {ok, message}.
  Map<String, dynamic>? verified(String path, int line) {
    final v = asMap(sess?['verified'])['$path:$line'];
    return v == null ? null : asMap(v);
  }

  Future<void> setWatches(List<String> w) async {
    proj?['watches'] = w;
    _notify();
    await api.put('/api/debug/watches', {'folder': folder, 'watches': w});
  }
}
