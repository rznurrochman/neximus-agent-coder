// The state of the Kubernetes tab (web/js/k8s.js): kubectl / helm on the Neximus server, against a context of a
// kubeconfig; the kubeconfig, context and namespace are sent with every call (the user's kubeconfig is never
// changed). The tab's views read and change this model.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/prefs.dart';
import 'linux_api.dart';

const newManifest = '# A manifest to apply, e.g.\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: example\ndata:\n  key: value\n';

class K8sModel extends ChangeNotifier {
  K8sModel(this.api);
  final Api api;

  Map<String, dynamic>? status;
  Map<String, dynamic> prefs = {};
  String kc = '', ctx = '', ns = 'default';
  List<Map<String, dynamic>> contexts = [];
  String? configError;
  List<String> namespaces = [];
  List<Map<String, dynamic>> kinds = [];
  final List<Map<String, dynamic>> customs = [];
  String kind = 'pods';
  /// the view shown: remembered (Prefs 'services.k8sTab')
  static String get tab => Prefs.str('services.k8sTab') ?? 'cluster';
  static set tab(String v) => Prefs.setStr('services.k8sTab', v);
  bool auto = true;

  Map<String, dynamic>? list;
  String? listError;
  bool loading = false;
  bool started = false;
  bool _disposed = false;

  // YAML
  final yaml = TextEditingController(text: newManifest);
  Map<String, dynamic>? yOrigin;
  String yTitle = 'New manifest';
  String yOutTitle = 'Output';
  String yOut = '';
  final yPath = TextEditingController();
  bool yKustomize = false, yRecursive = false;

  // logs
  WebSocket? _logWs;
  Map<String, dynamic>? logPod; // {name, namespace, containers}
  String logContainer = '';
  bool logFollow = true, logPrevious = false, logTimestamps = false;
  final logTail = TextEditingController(text: '500');
  final List<String> logLines = [];
  String logEnded = '';
  String logQuery = '';
  int logVersion = 0;

  // shells
  List<Map<String, dynamic>> shells = [];
  String? activeShell;

  @override
  void dispose() {
    _disposed = true;
    stopLogs();
    yaml.dispose();
    yPath.dispose();
    logTail.dispose();
    super.dispose();
  }

  void changed() {
    if (!_disposed) notifyListeners();
  }

  Map<String, dynamic> get scope => {'kc': kc, 'ctx': ctx, 'ns': ns};
  Map<String, dynamic> q([Map<String, dynamic> extra = const {}]) => {...scope, ...extra};

  /// The kind shown: a custom one (from a CRD), a known one, or a guess.
  Map<String, dynamic> get res =>
      customs.where((c) => c['resource'] == kind).firstOrNull ?? kinds.where((k) => k['resource'] == kind).firstOrNull ?? {'resource': kind, 'kind': kind, 'label': kind, 'namespaced': true};

  bool get isCustom => customs.any((c) => c['resource'] == kind);

  void savePrefs(Map<String, dynamic> p) {
    prefs.addAll(p);
    api.put('/api/k8s/prefs', p).catchError((_) => null);
  }

  // ---------- tools, kubeconfig, contexts, namespaces ----------

  Future<void> loadStatus() async {
    final first = status == null;
    status = asMap(await api.get('/api/k8s/status'));
    kinds = mapList(status!['kinds']);
    if (first) {
      prefs = asMap(status!['prefs']);
      kc = '${prefs['kubeconfig'] ?? ''}';
      if (kinds.any((k) => k['resource'] == prefs['kind'])) kind = '${prefs['kind']}';
      auto = prefs['auto'] != false;
    }
    if (!mapList(status!['configs']).any((c) => c['id'] == kc)) kc = '';
  }

  Future<void> reloadAll() async {
    started = true;
    try {
      await loadStatus();
    } catch (e) {
      configError = '$e';
      changed();
      return;
    }
    if (status!['kubectl'] == null || status!['kubectl'] == false) {
      configError = 'kubectl is not installed.';
      listError = 'kubectl is not installed. Install it with: ${status!['kubectlHint'] ?? ''}';
      list = null;
      changed();
      return;
    }
    try {
      final r = asMap(await api.get('/api/k8s/contexts', query: {'kc': kc}));
      contexts = mapList(r['contexts']);
      configError = r['error']?.toString();
      final remembered = prefs['context:$kc'];
      final pick = [ctx, remembered, r['current']].where((c) => c != null && '$c'.isNotEmpty && contexts.any((x) => x['name'] == c)).firstOrNull;
      ctx = pick != null ? '$pick' : (contexts.isNotEmpty ? '${contexts.first['name']}' : '');
      // never picked: the context's own namespace
      final own = '${contexts.where((c) => c['name'] == ctx).firstOrNull?['namespace'] ?? ''}';
      ns = prefs.containsKey('namespace') ? '${prefs['namespace'] ?? ''}' : (own.isNotEmpty ? own : 'default');
    } catch (e) {
      contexts = [];
      ctx = '';
      configError = '$e';
    }
    changed();
    if (configError != null) {
      listError = configError;
      list = null;
      changed();
      return;
    }
    listError = null;
    api.get('/api/k8s/namespaces', query: q()).then((r) {
      namespaces = strList(asMap(r)['namespaces']);
      changed();
    }).catchError((_) {});
    await refreshTab();
  }

  bool get ready => status != null && status!['kubectl'] != null && status!['kubectl'] != false && configError == null;

  /// What the open sub-tab needs, loaded again.
  Future<void> refreshTab() async {
    if (tab == 'cluster') await refreshList();
    changed();
  }

  void setNamespace(String n) {
    if (n == ns) return;
    ns = n;
    savePrefs({'namespace': n});
    list = null;
    changed();
    refreshTab();
  }

  void setKubeconfig(String id) {
    kc = id;
    ctx = '';
    savePrefs({'kubeconfig': id});
    reloadAll();
  }

  void setContext(String c) {
    ctx = c;
    savePrefs({'context:$kc': c});
    list = null;
    reloadAll();
  }

  // ---------- the cluster list ----------

  void chooseKind(String r) {
    kind = r;
    if (!customs.any((c) => c['resource'] == r)) savePrefs({'kind': r});
    list = null;
    changed();
    refreshList();
  }

  Future<void> refreshList() async {
    if (!ready) return;
    loading = true;
    changed();
    final r = res;
    final extra = <String, dynamic>{'resource': r['resource']};
    if (isCustom) extra.addAll({'kind': r['kind'], 'namespaced': r['namespaced'] == true ? '1' : '0'});
    final want = '$kc|$ctx|$ns|${r['resource']}';
    try {
      final next = asMap(await api.get('/api/k8s/list', query: q(extra)));
      if (want != '$kc|$ctx|$ns|${res['resource']}') return;
      list = next;
      listError = null;
    } catch (e) {
      if (want != '$kc|$ctx|$ns|${res['resource']}') return;
      list = null;
      listError = '$e';
    } finally {
      loading = false;
      changed();
    }
  }

  List<Map<String, dynamic>> get rows => mapList(list?['rows']);

  static String idOf(Map<String, dynamic> r) => '${r['namespace'] ?? ''}'.isNotEmpty ? '${r['namespace']}/${r['name']}' : '${r['name']}';

  Map<String, dynamic>? rowOf(String id) => rows.where((r) => idOf(r) == id).firstOrNull;

  /// A change of one object (delete, scale, restart, undo); answers the server's message.
  Future<String> change(Map<String, dynamic> row, String act, [Map<String, dynamic> extra = const {}]) async {
    final r = res;
    final out = asMap(await api.post('/api/k8s/change', {
      ...scope,
      'resource': r['resource'],
      'kind': r['kind'],
      'namespaced': r['namespaced'],
      'name': row['name'],
      'namespace': row['namespace'],
      'act': act,
      ...extra,
    }));
    return '${out['message'] ?? 'Done'}';
  }

  /// describe, events, rstatus, rhistory, data, secret (reveal: the values decoded).
  Future<String> detail(Map<String, dynamic> row, String what, {bool reveal = false}) async {
    final r = res;
    final out = asMap(await api.post('/api/k8s/detail', {
      ...scope,
      'resource': r['resource'],
      'kind': r['kind'],
      'namespaced': r['namespaced'],
      'name': row['name'],
      'namespace': row['namespace'],
      'what': what,
      'reveal': reveal,
    }));
    final t = '${out['text'] ?? ''}';
    return t.isEmpty ? '(empty)' : t;
  }

  // ---------- YAML ----------

  Future<void> loadYaml(Map<String, dynamic> o) async {
    yOrigin = o;
    tab = 'yaml';
    final title = '${o['namespace'] ?? ''}'.isNotEmpty ? '${o['kind']} ${o['namespace']}/${o['name']}' : '${o['kind']} ${o['name']}';
    yTitle = '$title (loading…)';
    changed();
    try {
      final r = asMap(await api.get('/api/k8s/yaml', query: {'kc': kc, 'ctx': ctx, 'resource': o['resource'], 'name': o['name'], 'namespace': o['namespace'] ?? ''}));
      yaml.text = '${r['yaml'] ?? ''}';
      yOutTitle = 'Output';
      yOut = 'Edit the YAML, then Diff to see what changes, Dry run to let the API server check it, Apply to save it.';
    } catch (e) {
      yOutTitle = 'Error';
      yOut = '$e';
    }
    yTitle = title;
    changed();
  }

  void newYaml() {
    yOrigin = null;
    yaml.text = newManifest;
    yTitle = 'New manifest';
    yOutTitle = 'Output';
    yOut = '';
    changed();
  }

  /// diff, dry or apply of the editor's text, or of the path on the server.
  Future<bool> yamlRun(String mode, {bool fromDisk = false}) async {
    final body = <String, dynamic>{...scope, 'mode': mode};
    if (fromDisk) {
      body.addAll({'path': yPath.text, 'kustomize': yKustomize, 'recursive': yRecursive});
    } else {
      body['yaml'] = yaml.text;
    }
    yOutTitle = mode == 'diff' ? 'Diff' : (mode == 'dry' ? 'Dry run' : 'Apply');
    yOut = 'running…';
    changed();
    var ok = false;
    try {
      final r = asMap(await api.post('/api/k8s/apply', body));
      yOutTitle = '${r['title'] ?? yOutTitle}';
      yOut = '${r['text'] ?? ''}';
      ok = r['ok'] == true;
      if (ok && mode == 'apply') list = null;
    } catch (e) {
      yOutTitle = 'Failed';
      yOut = '$e';
    }
    changed();
    return ok;
  }

  // ---------- logs ----------

  void openLogs(Map<String, dynamic> row) {
    final containers = strList(asMap(row['extra'])['containers']);
    logPod = {'name': row['name'], 'namespace': row['namespace'] ?? '', 'containers': containers};
    logContainer = containers.isNotEmpty ? containers.first : '';
    tab = 'logs';
    startLogs();
  }

  void stopLogs() {
    final ws = _logWs;
    _logWs = null;
    ws?.close();
  }

  bool get logLive => _logWs != null;

  Future<void> startLogs() async {
    final pod = logPod;
    if (pod == null) return;
    stopLogs();
    logLines.clear();
    logEnded = '';
    logVersion++;
    changed();
    try {
      final ws = await api.ws('/ws/k8s/logs', {
        'kc': kc,
        'ctx': ctx,
        'pod': pod['name'],
        'namespace': pod['namespace'],
        'container': logContainer,
        'follow': logFollow ? '1' : '0',
        'previous': logPrevious ? '1' : '0',
        'timestamps': logTimestamps ? '1' : '0',
        'tail': logTail.text.trim(),
      });
      if (_disposed) {
        ws.close();
        return;
      }
      _logWs = ws;
      changed();
      ws.listen((m) {
        if (m is! String) return;
        try {
          final v = asMap(jsonDecode(m));
          if (v['t'] == 'lines') {
            logLines.addAll(strList(v['d']));
            if (logLines.length > 10000) logLines.removeRange(0, logLines.length - 10000);
          } else if (v['t'] == 'end') {
            logEnded = '${v['d'] ?? 'ended'}';
          }
          logVersion++;
          changed();
        } catch (_) {}
      }, onDone: () {
        if (!identical(_logWs, ws)) return;
        _logWs = null;
        if (logEnded.isEmpty) logEnded = 'ended';
        logVersion++;
        changed();
      }, cancelOnError: true);
    } catch (e) {
      logEnded = '$e';
      changed();
    }
  }

  // ---------- shells ----------

  Future<void> loadShells() async {
    try {
      shells = mapList(asMap(await api.get('/api/k8s/shells'))['shells']);
    } catch (_) {
      shells = [];
    }
    if (!shells.any((s) => s['id'] == activeShell)) activeShell = shells.isNotEmpty ? '${shells.first['id']}' : null;
    changed();
  }

  Future<void> openShell(Map<String, dynamic> row, String container, String command) async {
    final s = asMap(await api.post('/api/k8s/shells', {...scope, 'pod': row['name'], 'namespace': row['namespace'] ?? '', 'container': container, 'command': command}));
    activeShell = '${s['id']}';
    tab = 'term';
    await loadShells();
  }

  Future<void> closeShell(String id) async {
    try {
      await api.delete('/api/k8s/shells/$id');
    } catch (_) {}
    await loadShells();
  }

  // ---------- port-forwards ----------

  Future<String> startForward(String target, String namespace, String remote, String? local) async {
    final r = asMap(await api.post('/api/k8s/forwards', {...scope, 'ns': namespace, 'target': target, 'remote': remote, 'local': local}));
    return '${r['message'] ?? 'Started'}';
  }
}
