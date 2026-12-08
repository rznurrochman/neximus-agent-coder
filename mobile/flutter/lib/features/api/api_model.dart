// The state of the API menu (web/js/apiclient.js): the server's state (workspaces, the collections of the workspace,
// environments, the lists of methods, auth kinds, body modes...), the open request tabs with their answers, and what
// the collections tree has open. Everything runs on the server (/api/apiclient/*).
import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/prefs.dart';
import '../../core/widgets.dart';
import '../sql/dev_shared.dart';

/// The auth fields of each kind (src/api/view/editor.rs auth_fields): (key, label, kind: text | secret | [(v, l)], placeholder).
const authFields = <String, List<(String, String, Object, String)>>{
  'basic': [('username', 'Username', 'text', ''), ('password', 'Password', 'secret', '')],
  'bearer': [('token', 'Token', 'text', '{{token}}')],
  'apikey': [
    ('key', 'Key', 'text', 'X-API-Key'),
    ('value', 'Value', 'text', '{{apiKey}}'),
    ('in', 'Add to', [('header', 'Header'), ('query', 'Query parameter')], ''),
  ],
  'oauth2': [
    ('grant_type', 'Grant', [('client_credentials', 'Client credentials'), ('authorization_code_with_pkce', 'Authorization code (PKCE, in the browser)')], ''),
    ('authUrl', 'Auth URL', 'text', 'https://auth.example.com/authorize'),
    ('accessTokenUrl', 'Token URL', 'text', 'https://auth.example.com/token'),
    ('clientId', 'Client ID', 'text', ''),
    ('clientSecret', 'Client secret', 'secret', '{{clientSecret}}'),
    ('scope', 'Scope', 'text', 'read write'),
    ('redirect_uri', 'Redirect URL', 'text', ''),
    ('client_authentication', 'Client auth', [('header', 'Basic auth header'), ('body', 'In the body')], ''),
    ('addTokenTo', 'Add token to', [('header', 'Header'), ('queryParams', 'Query parameter')], ''),
    ('headerPrefix', 'Header prefix', 'text', 'Bearer'),
    ('accessToken', 'Access token', 'text', 'Get one below, or paste it'),
  ],
};

const snippets = <String, List<(String, String)>>{
  'pre': [('+ header', 'set header X-Request-Id = {{\$guid}}'), ('+ variable', 'set var started = now()'), ('+ timestamp', 'set var ts = {{\$timestamp}}')],
  'test': [('+ status 200', 'assert status == 200'), ('+ time', 'assert time < 500'), ('+ JSON value', 'assert json.id exists'), ('+ header', 'assert header Content-Type contains json'), ('+ save token', 'set env token = json.token')],
};

String newId() {
  final r = Random.secure();
  String h(int n) => List.generate(n, (_) => r.nextInt(16).toRadixString(16)).join();
  return '${h(8)}-${h(4)}-4${h(3)}-${(8 + r.nextInt(4)).toRadixString(16)}${h(3)}-${h(12)}';
}

Map<String, dynamic> blankReq([String name = 'New request']) => {
      'id': newId(),
      'name': name,
      'method': 'GET',
      'url': '',
      'params': [],
      'headers': [],
      'auth': {'kind': 'inherit', 'p': {}},
      'body': {'mode': 'none', 'raw': '', 'lang': 'json', 'urlencoded': [], 'formdata': [], 'file': '', 'gqlQuery': '', 'gqlVars': ''},
      'pre': '',
      'test': '',
      'settings': {'timeoutMs': 30000, 'follow': true, 'verify': true},
      'desc': '',
      'examples': [],
    };

Map<String, dynamic> cloneMap(Map<String, dynamic> m) => asMap(jsonDecode(jsonEncode(m)));

class ReqTab {
  ReqTab(Map<String, dynamic> req, this.col, {bool saved = false, this.preview = false}) : req = cloneMap(req) {
    this.saved = saved ? jsonEncode(req) : null;
  }
  Map<String, dynamic> req;
  String? col;
  String? saved;
  Map<String, dynamic>? resp;
  bool busy = false;
  bool preview;
  bool get dirty => saved == null || saved != jsonEncode(req);
  String get id => '${req['id']}';
}

// ---------------------------------------------------------------- params kept in step with the URL

(String, List<(String, String)>) splitQuery(String url) {
  final hash = url.indexOf('#');
  final noHash = hash >= 0 ? url.substring(0, hash) : url;
  final q = noHash.indexOf('?');
  if (q < 0) return (noHash, []);
  final pairs = noHash.substring(q + 1).split('&').where((p) => p.isNotEmpty).map((p) {
    final i = p.indexOf('=');
    return i < 0 ? (p, '') : (p.substring(0, i), p.substring(i + 1));
  }).toList();
  return (noHash.substring(0, q), pairs);
}

List<Map<String, dynamic>> paramsFromUrl(String url, List<dynamic> old) {
  final (_, pairs) = splitQuery(url);
  final olds = old.map(asMap).toList();
  return [
    for (final p in pairs) {'key': p.$1, 'value': p.$2, 'enabled': true, 'desc': olds.where((o) => o['enabled'] == true && o['key'] == p.$1).firstOrNull?['desc'] ?? '', 'file': false},
    ...olds.where((p) => p['enabled'] != true && '${p['key'] ?? ''}'.isNotEmpty),
  ];
}

String urlWithParams(String url, List<dynamic> params) {
  final hash = url.indexOf('#');
  final frag = hash >= 0 ? url.substring(hash) : '';
  final (base, _) = splitQuery(url);
  final on = params.map(asMap).where((p) => p['enabled'] == true && '${p['key'] ?? ''}'.isNotEmpty).toList();
  return '$base${on.isEmpty ? '' : '?${on.map((p) => '${p['value'] ?? ''}' == '' ? '${p['key']}' : '${p['key']}=${p['value']}').join('&')}'}$frag';
}

// ---------------------------------------------------------------- the model

class ApiModel extends ChangeNotifier {
  ApiModel(this.api) {
    addListener(_scheduleSave);
  }
  final Api api;

  // ----- remembered on the phone (the web keeps them in the browser): the request tabs ('api.tabs'), the page, the
  // side's view and the folders open. The secrets of a tab's auth are not kept (a {{variable}} is): a tab unchanged
  // since it was opened from a collection is read again from the server instead.

  static const _secretAuth = {'password', 'token', 'value', 'clientSecret', 'accessToken'};
  Timer? _saveTimer;
  String _savedState = '';
  bool _restored = false;

  static Map<String, dynamic> _scrub(Map<String, dynamic> req) {
    final r = cloneMap(req);
    final p = asMap(asMap(r['auth'])['p']);
    for (final k in _secretAuth) {
      final v = '${p[k] ?? ''}';
      if (v.isNotEmpty && !v.contains('{{')) p[k] = '';
    }
    if (r['auth'] is Map) (r['auth'] as Map)['p'] = p;
    return r;
  }

  void _scheduleSave() {
    if (!_restored) return;
    _saveTimer?.cancel();
    _saveTimer = Timer(const Duration(milliseconds: 500), _saveNow);
  }

  void _saveNow() {
    final value = {
      'tabs': [
        for (final t in tabs)
          if (t.saved != null && !t.dirty && t.col != null) {'col': t.col, 'id': t.id, 'name': '${t.req['name'] ?? ''}', 'ref': true} else {'req': _scrub(t.req), 'col': t.col, 'saved': t.saved == null ? null : jsonEncode(_scrub(asMap(jsonDecode(t.saved!))))},
      ],
      'active': active,
      'page': page,
      'side': side,
      'expanded': expanded.toList(),
    };
    final text = jsonEncode(value);
    if (text == _savedState) return;
    _savedState = text;
    Prefs.setJson('api.tabs', value);
  }

  /// Puts back what was open last time (once, before the first load).
  void restore() {
    if (_restored) return;
    final saved = asMap(Prefs.json('api.tabs'));
    for (final x in asList(saved['tabs'])) {
      final t = asMap(x);
      if (t['ref'] == true) {
        // a placeholder until the request comes from the server
        final ph = ReqTab({...blankReq('${t['name'] ?? 'Request'}'), 'id': '${t['id']}'}, '${t['col']}', saved: true);
        tabs.add(ph);
        _reload(ph);
      } else if (t['req'] is Map) {
        final tab = ReqTab(asMap(t['req']), t['col'] == null ? null : '${t['col']}');
        tab.saved = t['saved'] is String ? t['saved'] as String : null;
        tabs.add(tab);
      }
    }
    final a = saved['active'] is int ? saved['active'] as int : 0;
    active = tabs.isEmpty ? -1 : a.clamp(0, tabs.length - 1);
    if (saved['page'] is String) page = saved['page'] as String;
    if (saved['side'] is String) side = saved['side'] as String;
    expanded.addAll(asList(saved['expanded']).map((e) => '$e'));
    _restored = true;
  }

  Future<void> _reload(ReqTab ph) async {
    try {
      final r = asMap(await api.get('/api/apiclient/request', query: {'col': ph.col, 'id': ph.id}));
      final i = tabs.indexOf(ph);
      if (i < 0 || ph.dirty) return;
      tabs[i] = ReqTab(asMap(r['req']), '${r['col']}', saved: true);
    } on ApiError catch (e) {
      // gone from its collection: the tab closes (offline / refused: the placeholder stays, read again next time)
      if (e.status != 400 && e.status != 404) return;
      final i = tabs.indexOf(ph);
      if (i >= 0 && !ph.dirty) {
        tabs.removeAt(i);
        if (active >= tabs.length) active = tabs.length - 1;
      }
    }
    notifyListeners();
  }

  @override
  void dispose() {
    if (_saveTimer?.isActive ?? false) {
      _saveTimer!.cancel();
      _saveNow();
    }
    super.dispose();
  }
  Map<String, dynamic>? s;
  Object? error;
  final List<ReqTab> tabs = [];
  int active = -1;
  final Set<String> expanded = {};
  String treeFilter = '';
  String side = 'cols';
  String envEdit = 'globals';
  /// the page shown: requests | runner | rt | mock | load
  String page = 'requests';
  /// set by "Load test" of a request: the Load page takes it
  ({Map<String, dynamic> req, String? col})? loadPick;
  /// set by "Run" of a collection / folder: the Runner page takes it
  ({String col, String? folder})? runPick;

  ReqTab? get tab => active >= 0 && active < tabs.length ? tabs[active] : null;
  List<Map<String, dynamic>> get collections => asList(s?['collections']).map(asMap).toList();
  List<Map<String, dynamic>> get environments => asList(s?['environments']).map(asMap).toList();
  List<(String, String)> pairs(String key, [List<(String, String)> fallback = const []]) {
    final l = asList(s?[key]);
    if (l.isEmpty) return fallback;
    return [for (final x in l) x is List ? ('${x[0]}', '${x.length > 1 ? x[1] : x[0]}') : ('$x', '$x')];
  }

  List<String> get methods => asList(s?['methods']).map((x) => '$x').toList().isEmpty ? const ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'] : asList(s?['methods']).map((x) => '$x').toList();

  void changed() => notifyListeners();

  Future<void> refresh() async {
    try {
      s = asMap(await api.get('/api/apiclient/state'));
      error = null;
    } catch (e) {
      error = e;
    }
    notifyListeners();
  }

  Future<void> setEnv(String id) async {
    await api.post('/api/apiclient/env/active', {'id': id});
    s?['activeEnv'] = id.isEmpty ? null : id;
    notifyListeners();
  }

  void openTab(Map<String, dynamic> req, String? col, {bool saved = false, bool preview = false}) {
    final at = tabs.indexWhere((t) => t.id == '${req['id']}' && t.col == col);
    if (at >= 0) {
      active = at;
    } else {
      final t = ReqTab(req, col, saved: saved, preview: preview);
      final p = tabs.indexWhere((x) => x.preview && !x.dirty && !x.busy);
      if (preview && p >= 0) {
        tabs[p] = t;
        active = p;
      } else {
        tabs.add(t);
        active = tabs.length - 1;
      }
    }
    page = 'requests';
    notifyListeners();
  }

  Future<void> openSaved(String col, String id) async {
    final r = asMap(await api.get('/api/apiclient/request', query: {'col': col, 'id': id}));
    openTab(asMap(r['req']), '${r['col']}', saved: true, preview: true);
  }

  void closeTab(int i) {
    tabs.removeAt(i);
    if (active >= tabs.length) active = tabs.length - 1;
    notifyListeners();
  }

  /// A request of the tab changed: the dirty mark, the tab stays.
  void edit(void Function(Map<String, dynamic> r) f) {
    final t = tab;
    if (t == null) return;
    f(t.req);
    t.preview = false;
    notifyListeners();
  }

  Map<String, dynamic>? findNode(String col, String? id) {
    final c = collections.where((x) => x['id'] == col).firstOrNull;
    if (c == null || id == null) return c;
    Map<String, dynamic>? walk(List<dynamic> items) {
      for (final n in items.map(asMap)) {
        if (n['id'] == id) return n;
        final f = n['folder'] == true ? walk(asList(n['item'])) : null;
        if (f != null) return f;
      }
      return null;
    }

    return walk(asList(c['item']));
  }

  /// The folders of a collection, as choices ("" is its top).
  List<(String, String)> folderOptions(String? colId) {
    final c = collections.where((x) => x['id'] == colId).firstOrNull;
    final out = <(String, String)>[('', '(top of the collection)')];
    void walk(List<dynamic> items, String prefix) {
      for (final n in items.map(asMap).where((x) => x['folder'] == true)) {
        out.add(('${n['id']}', '$prefix${n['name']}'));
        walk(asList(n['item']), '$prefix${n['name']} / ');
      }
    }

    if (c != null) walk(asList(c['item']), '');
    return out;
  }

  Future<Map<String, dynamic>?> nodeAct(BuildContext context, String col, String? item, String act, [Map<String, dynamic> extra = const {}]) async {
    try {
      final r = asMap(await api.post('/api/apiclient/collections/${Uri.encodeComponent(col)}/node', {'act': act, 'item': item ?? '', ...extra}));
      await refresh();
      return r;
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
      return null;
    }
  }

  Future<void> send(BuildContext context) async {
    final t = tab;
    if (t == null || t.busy) return;
    if ('${t.req['url']}'.trim().isEmpty) {
      toast(context, 'Type a URL first.', error: true);
      return;
    }
    t.busy = true;
    t.preview = false;
    notifyListeners();
    try {
      final r = asMap(await api.post('/api/apiclient/send', {'req': t.req, 'col': t.col}));
      t.resp = r;
      if (r['auth'] != null) t.req['auth'] = asMap(r['auth']);
    } catch (e) {
      t.resp = {'notSent': '$e', 'pre': {'tests': [], 'logs': [], 'errors': []}, 'tests': {'tests': [], 'logs': [], 'errors': []}};
    }
    t.busy = false;
    notifyListeners();
  }

  Future<void> importText(BuildContext context, String text, String from) async {
    try {
      final r = asMap(await api.post('/api/apiclient/import', {'text': text}));
      final parts = [if ((r['collections'] as num? ?? 0) > 0) plural((r['collections'] as num).toInt(), 'collection'), if ((r['environments'] as num? ?? 0) > 0) plural((r['environments'] as num).toInt(), 'environment')];
      if (context.mounted) toast(context, 'Imported ${parts.isEmpty ? 'nothing' : parts.join(' and ')} (${r['kind']}) from $from.');
      await refresh();
      if (r['open'] != null) openTab(asMap(asMap(r['open'])['req']), '${asMap(r['open'])['col']}', saved: true);
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
  }
}
