// The state of one engine menu (Docker or Podman, web/js/docker.js createEngineMenu): where the engine runs (this
// server or a saved SSH server), the live state of /ws/events ('docker' / 'podman': {hosts, sessions, pulls}), and the
// containers, images, volumes and networks of the chosen host, loaded again when the engine says something changed
// (the host's revision) while the menu is shown. While it is shown, the running containers' stats are read every
// 4 seconds (GET …/stats, server 0.5.3).
import 'dart:async';

import 'package:flutter/foundation.dart';

import '../../../core/api.dart';
import '../../../core/app_state.dart';
import '../../../core/prefs.dart';
import 'net.dart';

const localHost = 'local';
const volumeRoot = '/volume';

typedef J = Map<String, dynamic>;

J asMap(Object? v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
List<J> asList(Object? v) => v is List ? v.whereType<Map>().map((m) => m.cast<String, dynamic>()).toList() : <J>[];
String str(Object? v) => v == null ? '' : '$v';
num numOf(Object? v) => v is num ? v : (num.tryParse('$v') ?? 0);
List<String> strList(Object? v) => v is List ? v.map((e) => '$e').toList() : <String>[];

String shortId(Object? id) {
  final s = str(id).replaceFirst(RegExp(r'^sha256:'), '');
  return s.length > 12 ? s.substring(0, 12) : s;
}

class EngineHost {
  const EngineHost(this.id, this.name, this.detail, {this.color});
  final String id, name, detail;
  final String? color;
}

class EngineController extends ChangeNotifier with LiveHolders {
  EngineController(this.key)
      : name = key == 'podman' ? 'Podman' : 'Docker',
        cli = key;

  final String key, name, cli;

  /// the host chosen in each engine menu: remembered (Prefs 'docker.host' / 'podman.host')
  late String hostId = Prefs.str('$key.host') ?? localHost;
  List<J> servers = [];
  J live = {'hosts': {}, 'sessions': [], 'pulls': []};
  bool connecting = false;
  bool triedLocal = false;

  List<J> containers = [], images = [], volumes = [], networks = [];
  String? listError;
  String? loadedHost;
  int loadedRevision = -1;
  bool loading = false;
  bool _loadAgain = false;

  /// `system df` of the current host
  J? usage;
  String? usageHost, usageError;
  bool usageLoading = false;
  DateTime usageAt = DateTime.fromMillisecondsSinceEpoch(0);

  /// what is busy (a container id, "v:volume", "n:network", a session id)
  final Set<String> pending = {};
  final Map<String, String> _pullStates = {};

  /// messages for the page (a toast): (text, error)
  void Function(String text, bool error)? onMessage;
  /// the questions of a connection (the page has the context)
  Future<bool> Function(Map hostKey)? askHostKey;
  Future<bool> Function(String message)? askSudo;
  /// the page shows a tab (0 containers … 5 files)
  void Function(int tab)? onShowTab;

  /// the session shown in the Sessions tab
  String? activeSession;
  /// what the Files tab shows: `c:<container id>` or `v:<volume name>`
  String? filesTarget;
  /// a search to put in a tab's field: (tab, text)
  (int, String)? searchRequest;

  void showTab(int tab) => onShowTab?.call(tab);

  void showSession(J session) {
    final id = str(session['id']);
    live = {...live, 'sessions': [...sessions.where((s) => s['id'] != id), session]};
    activeSession = id;
    notifyListeners();
    showTab(4);
  }

  void showFiles(String target) {
    filesTarget = target;
    notifyListeners();
    showTab(5);
  }

  void search(int tab, String text) {
    searchRequest = (tab, text);
    notifyListeners();
    showTab(tab);
  }

  void changed() => notifyListeners();

  Api? get api => AppState.instance.api;

  bool _disposed = false;

  @override
  void dispose() {
    _disposed = true;
    _statsTimer?.cancel();
    super.dispose();
  }

  // ---------- live stats ----------

  /// the last reading of each running container (by id): cpu (%; 100 = one core), cpus, mem, memLimit, netRx,
  /// netTx, blockRead, blockWrite, pids
  Map<String, J> stats = {};
  /// the server is older than 0.5.3 (no stats route): not asked again
  bool statsMissing = false;
  Timer? _statsTimer;
  bool _statsBusy = false;

  J? statsOf(String id) => stats[id];

  /// Reads the stats while the menu is shown and connected, else stops.
  void _watchStats() {
    final want = shown && connected && !_disposed && !statsMissing;
    if (want && _statsTimer == null) {
      _statsTimer = Timer.periodic(const Duration(seconds: 4), (_) => _loadStats());
      _loadStats();
    } else if (!want && _statsTimer != null) {
      _statsTimer!.cancel();
      _statsTimer = null;
    }
  }

  Future<void> _loadStats() async {
    final a = api;
    if (_statsBusy || a == null) return;
    if (!shown || !connected) return _watchStats();
    _statsBusy = true;
    final id = hostId;
    try {
      final list = await a.get('${base(id)}/stats', timeout: const Duration(seconds: 30));
      if (id != hostId || _disposed) return;
      stats = {for (final s in asList(list)) str(s['id']): s};
      notifyListeners();
    } on ApiError catch (e) {
      if (e.status == 404 || e.status == 405) {
        statsMissing = true;
        _watchStats();
      }
    } catch (_) {
      // (a slow engine: the next tick tries again)
    } finally {
      _statsBusy = false;
    }
  }

  @override
  void notifyListeners() {
    if (!_disposed) super.notifyListeners();
  }

  // ---------- hosts ----------

  List<EngineHost> get hosts => [
        const EngineHost(localHost, 'This server', 'the machine Neximus runs on'),
        for (final s in servers.where((s) => (s['protocol'] ?? 'ssh') == 'ssh'))
          EngineHost(str(s['id']), str(s['name']).isEmpty ? str(s['host']) : str(s['name']), _target(s), color: s['color']?.toString()),
      ];

  static String _target(J s) {
    final u = str(s['username']);
    final p = s['port'];
    return '${u.isEmpty ? '' : '$u@'}${str(s['host'])}${p == null || '$p'.isEmpty ? '' : ':$p'}';
  }

  EngineHost hostOf(String id) => hosts.firstWhere((h) => h.id == id, orElse: () => EngineHost(id, 'removed server', ''));
  EngineHost get host => hostOf(hostId);

  J statusOf(String id) => asMap(asMap(live['hosts'])[id]);
  J get status => statusOf(hostId);
  bool get connected => status['connected'] == true;
  bool get busyConnecting => connecting || status['connecting'] == true;
  int get revision => numOf(status['revision']).toInt();

  String base([String? id]) => '/api/$key/${Uri.encodeComponent(id ?? hostId)}';
  String containerUrl(String cid) => '${base()}/containers/${Uri.encodeComponent(cid)}';
  String volumeUrl(String name) => '${base()}/volumes/${Uri.encodeComponent(name)}';

  List<J> get sessions => asList(live['sessions']);
  List<J> get pulls => asList(live['pulls']).where((p) => p['hostId'] == hostId).toList();

  // ---------- live state ----------

  void setServers(Object? list) {
    servers = asList(list);
    if (!hosts.any((h) => h.id == hostId)) selectHost(localHost);
    notifyListeners();
  }

  void setLive(Object? v) {
    if (v is! Map) return;
    live = v.cast<String, dynamic>();
    _watchStats();
    if (!connected && loadedHost == hostId) {
      _clear();
    } else if (connected && shown && (loadedHost != hostId || loadedRevision != revision)) {
      refresh();
    }
    for (final p in asList(live['pulls'])) {
      final id = str(p['id']);
      final before = _pullStates[id];
      _pullStates[id] = str(p['state']);
      if (before == 'running' && p['state'] == 'done') onMessage?.call('Pulled ${p['image']}', false);
      if (before == 'running' && p['state'] == 'error') onMessage?.call('Could not pull ${p['image']}: ${p['error']}', true);
    }
    notifyListeners();
  }

  void _clear() {
    stats = {};
    containers = [];
    images = [];
    volumes = [];
    networks = [];
    usage = null;
    usageHost = null;
    loadedHost = null;
    loadedRevision = -1;
  }

  @override
  void onShown(bool shown) {
    _watchStats();
    if (!shown || _disposed) return;
    if (!connected && hostId == localHost && !triedLocal && !busyConnecting) {
      triedLocal = true;
      connect(quiet: true);
    } else if (connected && (loadedHost != hostId || loadedRevision != revision)) {
      refresh();
    }
  }

  void selectHost(String id) {
    if (id == hostId) return;
    hostId = id;
    Prefs.setStr('$key.host', id);
    _clear();
    listError = null;
    if (connected) refresh();
    notifyListeners();
  }

  // ---------- lists ----------

  Future<void> refresh() async {
    final a = api;
    if (a == null || !connected) return;
    if (loading) {
      _loadAgain = true;
      return;
    }
    loading = true;
    notifyListeners();
    final id = hostId;
    final rev = revision;
    try {
      final r = await Future.wait([
        a.get('${base(id)}/containers'),
        a.get('${base(id)}/images'),
        a.get('${base(id)}/volumes').catchError((_) => <dynamic>[]),
        a.get('${base(id)}/networks').catchError((_) => <dynamic>[]),
      ]);
      if (id != hostId) return;
      containers = asList(r[0]);
      images = asList(r[1]);
      volumes = asList(r[2]);
      networks = asList(r[3]);
      loadedHost = id;
      loadedRevision = rev;
      listError = null;
    } catch (e) {
      if (id == hostId) listError = '$e';
    } finally {
      loading = false;
      notifyListeners();
      if (_loadAgain) {
        _loadAgain = false;
        refresh();
      }
    }
  }

  /// `system df` (slow on a big host): at most once a minute unless [force].
  Future<void> loadUsage({bool force = false}) async {
    final a = api;
    if (a == null || !connected || usageLoading) return;
    if (!force && usageHost == hostId && DateTime.now().difference(usageAt).inSeconds < 60) return;
    final id = hostId;
    usageHost = id;
    usageLoading = true;
    usageError = null;
    notifyListeners();
    try {
      final d = asMap(await a.get('${base(id)}/df', timeout: const Duration(minutes: 3)));
      if (id == hostId) {
        usage = d;
        usageAt = DateTime.now();
      }
    } catch (e) {
      usageError = '$e';
    } finally {
      usageLoading = false;
      notifyListeners();
    }
  }

  void afterChange() {
    refresh();
    loadUsage(force: true);
  }

  // ---------- lookups ----------

  J? container(String id) => containers.where((c) => c['id'] == id).firstOrNull;
  J? volume(String name) => volumes.where((v) => v['name'] == name).firstOrNull;
  J? image(String id) => images.where((i) => i['id'] == id).firstOrNull;
  J? network(String id) => networks.where((n) => n['id'] == id).firstOrNull;

  static bool isLive(J? c) => c != null && const ['running', 'paused', 'restarting'].contains(c['state']);
  List<J> imageUsers(String id) => containers.where((c) => c['imageId'] == id).toList();
  List<J> netUsers(String name) => containers.where((c) => strList(c['networks']).contains(name)).toList();

  /// volume name → the containers that mount it (with where and how)
  Map<String, List<({J c, String dest, bool rw})>> volumeUsers() {
    final out = <String, List<({J c, String dest, bool rw})>>{};
    for (final c in containers) {
      for (final m in asList(c['mounts'])) {
        if (m['type'] != 'volume' || str(m['name']).isEmpty) continue;
        out.putIfAbsent(str(m['name']), () => []).add((c: c, dest: str(m['destination']), rw: m['rw'] != false));
      }
    }
    return out;
  }

  static String volumeLabel(J v) => v['anonymous'] == true ? shortId(v['name']) : str(v['name']);
  static String imageLabel(J i) {
    final tags = strList(i['tags']);
    return tags.isNotEmpty ? tags.first : '${shortId(i['id'])} (untagged)';
  }

  /// where a volume's data lives
  static String volumeWhere(J v) {
    final kind = str(v['kind']);
    if (kind == 'nfs') {
      final o = str(asMap(v['options'])['o']);
      final addr = RegExp(r'(?:^|,)addr=([^,]+)').firstMatch(o)?.group(1) ?? '';
      return '$addr${str(v['device'])}';
    }
    if (kind == 'bind' || kind == 'cifs') return str(v['device']);
    return str(v['mountpoint']);
  }

  int exitCodeOf(J c) => int.tryParse(RegExp(r'Exited \((\d+)\)').firstMatch(str(c['status']))?.group(1) ?? '0') ?? 0;

  /// the measured size of a volume (null: unknown, -1: not measured)
  num? volumeSize(String name) {
    if (usageHost != hostId) return null;
    final s = asMap(asMap(usage?['volumeSizes'])[name]);
    return s.isEmpty ? null : numOf(s['size']);
  }

  // ---------- calls ----------

  /// Runs [fn] with [id] marked busy; its error as a message. The result, or null.
  Future<T?> busy<T>(String id, Future<T> Function() fn) async {
    pending.add(id);
    notifyListeners();
    try {
      return await fn();
    } catch (e) {
      onMessage?.call('$e', true);
      return null;
    } finally {
      pending.remove(id);
      notifyListeners();
    }
  }

  /// Connects to the engine of the current host: 409 {hostKey} asks to trust it, 403 {needsSudo} asks for the sudo
  /// password (not when [quiet]: the automatic try when the menu opens).
  Future<void> connect({bool quiet = false, String? trust}) async {
    final a = api;
    if (a == null || connecting) return;
    final id = hostId;
    connecting = true;
    notifyListeners();
    var again = false;
    String? nextTrust = trust;
    try {
      final r = await rawRequest(a, 'POST', '${base(id)}/connect', body: {'trustHostKey': trust});
      if (r.status == 409 && r.map['hostKey'] is Map) {
        connecting = false;
        final hk = r.map['hostKey'] as Map;
        if (await askHostKey?.call(hk) == true) {
          again = true;
          nextTrust = '${hk['fingerprint']}';
        }
        return;
      }
      if (r.status == 403 && r.map['needsSudo'] == true) {
        if (quiet) throw ApiError(r.error);
        connecting = false;
        if (await askSudo?.call(r.error) == true) {
          again = true;
          return;
        }
        throw ApiError('$name on this machine needs root: connect again and type the sudo password.');
      }
      if (!r.ok) throw ApiError(r.error);
      live = {...live, 'hosts': {...asMap(live['hosts']), id: r.body}};
      if (!quiet) onMessage?.call('Connected to $name on ${hostOf(id).name}', false);
      if (id == hostId) refresh();
    } catch (e) {
      live = {...live, 'hosts': {...asMap(live['hosts']), id: {'connected': false, 'error': '$e'}}};
      if (!quiet) onMessage?.call('$e', true);
    } finally {
      connecting = false;
      notifyListeners();
      if (again) connect(trust: nextTrust);
    }
  }

  Future<void> disconnect() async {
    try {
      await api?.post('${base()}/disconnect');
      live = {...live, 'hosts': {...asMap(live['hosts']), hostId: {'connected': false}}};
      if (hostId == localHost) triedLocal = true;
      _clear();
    } catch (e) {
      onMessage?.call('$e', true);
    }
    notifyListeners();
  }

  /// The bulk route: `{results: [{id, ok, error, result}]}`.
  Future<List<J>> bulk(String action, List<String> ids, [Map<String, bool> options = const {}]) async {
    final r = asMap(await api!.post('${base()}/bulk', {'action': action, 'ids': ids, 'options': options}));
    return asList(r['results']);
  }
}
