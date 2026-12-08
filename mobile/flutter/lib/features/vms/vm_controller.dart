// The state of the Virtual machines view (web/js/vms.js): the hosts (the Neximus server and the saved SSH servers it
// logged in to), the last /api/vms of the chosen host (its VMs, their live rates, the selected VM's graphs, the
// template jobs), polled every 2 s while the view is shown and the app is in the foreground. The ends of work done on
// the server (a start, a clone, a template) are told once.
import 'dart:async';

import 'package:flutter/foundation.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../docker/engine/engine_controller.dart' show J, asMap, asList, str, numOf;
import '../docker/engine/net.dart';

export '../docker/engine/engine_controller.dart' show J, asMap, asList, str, numOf, strList;

String gib(num mib) => mib >= 1024 ? '${(mib / 1024).toStringAsFixed(mib % 1024 == 0 ? 0 : 1)} GiB' : '${mib.round()} MiB';
String shortPath(Object? p) => str(p).replaceFirst(RegExp(r'^/home/[^/]+'), '~');

class VmController extends ChangeNotifier with LiveHolders {
  // remembered (Prefs 'vms.host', 'vms.selected')
  static String get _lastHost => Prefs.str('vms.host') ?? '';
  static set _lastHost(String v) => Prefs.setStr('vms.host', v);
  static String? get _lastSelected => Prefs.str('vms.selected');
  static set _lastSelected(String? v) => Prefs.setStr('vms.selected', v);

  List<J> hosts = [];
  String hostId = _lastHost;
  J? data;
  String? selected = _lastSelected;
  String? pollError;
  bool connecting = false;
  bool _loading = false;
  Timer? _timer;
  bool _disposed = false;
  bool _seeded = false;
  final Map<String, Object?> _seen = {};

  /// ops sent, until the list says busy: "host|key" → label
  final Map<String, String> localBusy = {};

  void Function(String text, bool error)? onMessage;
  Future<bool> Function(Map hostKey, String name)? askHostKey;
  /// opens a VM (the list's open: the detail beside it, or pushed on a phone)
  void Function(String key)? openVm;

  Api? get api => AppState.instance.api;

  @override
  void dispose() {
    _disposed = true;
    _timer?.cancel();
    super.dispose();
  }

  @override
  void notifyListeners() {
    if (!_disposed) super.notifyListeners();
  }

  void changed() => notifyListeners();

  // ---------- shown / polling ----------

  @override
  void onShown(bool shown) {
    _timer?.cancel();
    _timer = null;
    if (!shown || _disposed) return;
    loadHosts().then((_) => poll());
    _timer = Timer.periodic(const Duration(seconds: 2), (_) {
      if (AppState.instance.foreground && !_disposed) poll();
    });
  }

  J get host => asMap(data?['host']).isNotEmpty ? asMap(data!['host']) : (hosts.where((h) => h['id'] == hostId).firstOrNull ?? {'id': hostId, 'name': hostId.isEmpty ? 'This machine' : 'server', 'connected': hostId.isEmpty});
  bool get connected => host['connected'] == true || hostId.isEmpty;
  List<J> get vms => asList(data?['vms']);
  List<J> get jobs => asList(data?['jobs']);
  J? vm([String? key]) => vms.where((v) => v['key'] == (key ?? selected)).firstOrNull;
  String? busyOf(J v) => v['busy']?.toString() ?? localBusy['$hostId|${v['key']}'];

  Future<void> loadHosts() async {
    try {
      hosts = asList(asMap(await api?.get('/api/vms/hosts'))['hosts']);
    } catch (e) {
      onMessage?.call('$e', true);
    }
    if (!hosts.any((h) => h['id'] == hostId)) hostId = '';
    notifyListeners();
  }

  Future<void> poll() async {
    final a = api;
    if (a == null || _loading) return;
    _loading = true;
    try {
      final next = asMap(await a.get('/api/vms', query: {'host': hostId, if (selected != null) 'sel': selected}));
      if (asMap(next['host'])['id'] == hostId) {
        data = next;
        pollError = null;
        _announce();
      }
    } catch (e) {
      pollError = '$e';
    } finally {
      _loading = false;
      notifyListeners();
    }
  }

  void _announce() {
    for (final v in vms) {
      final k = '$hostId|${v['key']}';
      if (v['busy'] != null) localBusy.remove(k);
      final done = asMap(v['done']);
      if (done.isEmpty) continue;
      if (_seeded && _seen[k] != done['at']) {
        final m = str(done['message']);
        if (m.isNotEmpty || done['ok'] != true) onMessage?.call(m.isEmpty ? 'Failed' : m, done['ok'] != true);
        localBusy.remove(k);
      }
      _seen[k] = done['at'];
    }
    for (final j in jobs) {
      final k = 'job|${j['id']}';
      final state = j['error'] != null ? 'error' : (j['done'] == true ? 'done' : '');
      if (_seeded && state.isNotEmpty && _seen[k] != state) {
        onMessage?.call(j['error'] != null ? str(j['error']) : '${j['title']}: ${j['text']}', j['error'] != null);
        if (j['done'] == true && str(j['key']).isNotEmpty) openVm?.call(str(j['key']));
      }
      _seen[k] = state;
    }
    _seeded = true;
  }

  void selectHost(String id) {
    if (id == hostId) return;
    hostId = id;
    _lastHost = id;
    data = null;
    selected = null;
    _seeded = false;
    notifyListeners();
    poll();
  }

  void select(String? key) {
    if (key == selected) return;
    selected = key;
    _lastSelected = key;
    notifyListeners();
    poll();
  }

  // ---------- hosts ----------

  Future<void> connect({String? trust}) async {
    final a = api;
    if (a == null || connecting) return;
    connecting = true;
    notifyListeners();
    String? again;
    try {
      final r = await rawRequest(a, 'POST', '/api/vms/hosts/${Uri.encodeComponent(hostId)}/connect', body: {'trustHostKey': trust});
      if (r.status == 409 && r.map['hostKey'] is Map) {
        final hk = r.map['hostKey'] as Map;
        connecting = false;
        if (await askHostKey?.call(hk, str(host['name'])) == true) again = '${hk['fingerprint']}';
        return;
      }
      if (!r.ok) throw ApiError(r.error);
      onMessage?.call(str(r.map['message']).isEmpty ? 'Connected' : str(r.map['message']), false);
    } catch (e) {
      onMessage?.call('$e', true);
    } finally {
      connecting = false;
      await loadHosts();
      await poll();
      if (again != null) connect(trust: again);
    }
  }

  Future<void> disconnect() async {
    try {
      await api?.post('/api/vms/hosts/${Uri.encodeComponent(hostId)}/disconnect');
    } catch (e) {
      onMessage?.call('$e', true);
    }
    await loadHosts();
    await poll();
  }

  // ---------- operations ----------

  /// `POST /api/vms/op {host, key, op, ...}`: quick ones answer a message, long ones mark the VM busy.
  Future<J?> op(String name, J v, [J extra = const {}]) async {
    try {
      final r = asMap(await api!.post('/api/vms/op', {'host': hostId, 'key': v['key'], 'op': name, ...extra}));
      if (r['busy'] != null) {
        localBusy['$hostId|${v['key']}'] = str(r['busy']);
      } else if (str(r['message']).isNotEmpty) {
        onMessage?.call(str(r['message']), false);
      }
      notifyListeners();
      Future.delayed(const Duration(milliseconds: 300), poll);
      return r;
    } catch (e) {
      onMessage?.call('$e', true);
      return null;
    }
  }

  /// An op and the end of its work (for the bulk actions): its message, or throws.
  Future<String> opAndWait(J v, String name, [J extra = const {}]) async {
    final before = asMap(v['done'])['at'];
    final r = asMap(await api!.post('/api/vms/op', {'host': hostId, 'key': v['key'], 'op': name, ...extra}));
    if (r['busy'] == null) return str(r['message']);
    for (var i = 0; i < 1800; i++) {
      await Future<void>.delayed(const Duration(milliseconds: 700));
      final next = asMap(await api!.get('/api/vms', query: {'host': hostId}));
      final now = asList(next['vms']).where((x) => x['key'] == v['key']).firstOrNull;
      if (now == null) return str(r['message']);
      if (now['busy'] != null) continue;
      final done = asMap(now['done']);
      if (done.isNotEmpty && done['at'] != before) {
        if (done['ok'] == true) return str(done['message']);
        throw ApiError(str(done['message']).isEmpty ? 'It failed.' : str(done['message']));
      }
      if (i > 6) return '';
    }
    throw ApiError('Still busy after 20 minutes: see the list.');
  }

  String q(J v) => 'host=${Uri.encodeComponent(hostId)}&key=${Uri.encodeComponent(str(v['key']))}';
  Map<String, dynamic> sel(J v) => {'host': hostId, 'key': str(v['key'])};

  static num n(Object? v) => numOf(v);
}
