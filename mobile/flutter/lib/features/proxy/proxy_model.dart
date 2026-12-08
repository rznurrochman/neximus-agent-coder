// The Proxy menu's constants and what its screens share (web/js/proxy.js): the engines, their tabs, the installs,
// and `ProxyCtx`, the state the forms read (engine, overview, items, the machine).
import 'package:flutter/material.dart';

import '../../core/theme.dart';
import 'common.dart';

class TabInfo {
  const TabInfo(this.label, [this.add]);
  final String label;
  final String? add;
}

const proxyTabs = {
  'proxy': TabInfo('Proxy hosts', 'Proxy host'),
  'redirect': TabInfo('Redirections', 'Redirection'),
  'dead': TabInfo('404 hosts', '404 host'),
  'static': TabInfo('Static sites', 'Static site'),
  'stream': TabInfo('Streams', 'Stream'),
  'access': TabInfo('Access lists', 'Access list'),
  'certs': TabInfo('Certificates', 'Certificate'),
  'tunnel': TabInfo('Public hostnames', 'Hostname'),
  'log': TabInfo('Log'),
  'setup': TabInfo('Setup'),
};

const kindLabel = {'proxy': 'proxy host', 'redirect': 'redirection', 'dead': '404 host', 'static': 'static site', 'stream': 'stream', 'access': 'access list', 'tunnel': 'public hostname'};

const hostKinds = ['proxy', 'redirect', 'dead', 'static'];
const bulkTabs = ['proxy', 'redirect', 'dead', 'static', 'stream', 'tunnel'];
const bulkNouns = {
  'proxy': ('proxy host', 'proxy hosts'),
  'redirect': ('redirection', 'redirections'),
  'dead': ('404 host', '404 hosts'),
  'static': ('static site', 'static sites'),
  'stream': ('stream', 'streams'),
  'tunnel': ('hostname', 'hostnames'),
};

/// the tabs each engine has (Caddy has no streams; the tunnel only hostnames)
const engineTabs = {
  'nginx': ['proxy', 'redirect', 'dead', 'static', 'stream', 'access', 'certs', 'log', 'setup'],
  'openresty': ['proxy', 'redirect', 'dead', 'static', 'stream', 'access', 'certs', 'log', 'setup'],
  'npm': ['proxy', 'redirect', 'dead', 'stream', 'access', 'certs', 'log', 'setup'],
  'caddy': ['proxy', 'redirect', 'dead', 'static', 'access', 'certs', 'setup'],
  'tunnel': ['tunnel', 'setup'],
  '': ['setup'],
};

const engineLabel = {'nginx': 'Nginx', 'openresty': 'OpenResty', 'caddy': 'Caddy', 'npm': 'Nginx Proxy Manager', 'tunnel': 'Cloudflare Tunnel'};
const testCmd = {'nginx': 'nginx -t', 'openresty': 'openresty -t', 'caddy': 'caddy validate'};

/// install buttons: (detection key, label, install route, what it does)
const installs = [
  ('nginx', 'Nginx', 'nginx', "from the distribution's packages"),
  ('openresty', 'OpenResty', 'openresty', 'from the official OpenResty repository (nginx with Lua)'),
  ('caddy', 'Caddy', 'caddy', 'from the official Caddy repository (automatic HTTPS)'),
  ('caddy', 'Caddy with Cloudflare DNS', 'caddy-cloudflare', "Caddy's official build with the caddy-dns/cloudflare module (wildcards, no port 80 needed)"),
  ('npm', 'Nginx Proxy Manager', 'npm', 'the jc21/nginx-proxy-manager container (needs Docker)'),
  ('tunnel', 'cloudflared', 'cloudflared', 'Cloudflare Tunnel: hostnames reach this server without open ports'),
];

const luaPhases = [
  ('access', 'Access', 'access_by_lua_block'),
  ('rewrite', 'Rewrite', 'rewrite_by_lua_block'),
  ('content', 'Content', 'content_by_lua_block'),
  ('headerFilter', 'Header filter', 'header_filter_by_lua_block'),
  ('bodyFilter', 'Body filter', 'body_filter_by_lua_block'),
  ('log', 'Log', 'log_by_lua_block'),
];

const caddyTls = [
  ('auto', 'Automatic (Caddy gets and renews the certificate)'),
  ('internal', "Internal (Caddy's own CA, for local names)"),
  ('email', 'Automatic, with my e-mail for the CA'),
  ('dns', 'Cloudflare DNS challenge (wildcards, no port 80)'),
  ('custom', 'Uploaded certificate'),
  ('files', 'Certificate files on the server'),
  ('off', 'Off (HTTP only)'),
];

const npmContainer = 'neximus-npm';

bool isChanged(String msg) => RegExp(r'changed on the server|is gone\. Refresh|gone\. Refresh', caseSensitive: false).hasMatch(msg);
bool needsDnsReplace(String msg) => msg.contains('Replace the DNS record');

/// Days left of a certificate (ms expiry), null when unknown.
int? daysLeft(Object? t) {
  final ms = asInt(t);
  if (ms == null || ms == 0) return null;
  return ((ms - DateTime.now().millisecondsSinceEpoch) / 86400000).floor();
}

/// "12 d left" / "expired 3 d ago" in its colour.
Widget expiryText(BuildContext context, Object? t) {
  final nx = Nx.of(context);
  final d = daysLeft(t);
  if (d == null) return Text('unknown', style: TextStyle(color: nx.muted, fontSize: 13));
  final c = d < 0
      ? nx.bad
      : d < 14
      ? nx.warn
      : nx.good;
  return Text(d < 0 ? 'expired ${-d} d ago' : '$d d left', style: TextStyle(color: c, fontSize: 13));
}

/// Where a detected engine runs, short ("on the server", "docker web-1").
String placeText(Map<String, dynamic>? t) {
  final p = asMap(t?['place']);
  return p['kind'] == 'container' ? '${str(p['runtime'])} ${str(p['name'])}' : 'on the server';
}

Object stateDot(Map<String, dynamic> t) => t['state'] == 'running'
    ? true
    : t['state'] == 'stopped'
    ? false
    : 'warn';

/// What the forms of the menu read: the machine, the engine and its data at the time the form opened.
class ProxyCtx {
  ProxyCtx({required this.host, required this.overview, required this.data, required this.zones});
  final LinuxHost host;
  final Map<String, dynamic> overview;
  final Map<String, dynamic> data;

  /// the Cloudflare zones (the domain picker), loaded once
  final Future<ZoneList> Function({bool force}) zones;

  Map<String, dynamic>? get target => overview['target'] == null ? null : asMap(overview['target']);
  Map<String, dynamic> get settings => asMap(overview['settings']);
  Map<String, dynamic> get server => asMap(overview['server']);

  String get engine {
    final t = target;
    if (t != null) return str(t['engine']);
    final m = str(settings['mode']);
    return m == 'native'
        ? 'nginx'
        : m == 'npm'
        ? 'npm'
        : '';
  }

  bool get caddy => engine == 'caddy';
  bool get isNginx => engine == 'nginx' || engine == 'openresty';
  bool get inContainer => asMap(target?['place'])['kind'] == 'container';
  String get engineName => engineLabel[engine] ?? 'the proxy';
  String get base => host.base;

  List<Map<String, dynamic>> get hosts => asMaps(data['hosts']);
  List<Map<String, dynamic>> get streams => asMaps(data['streams']);
  List<Map<String, dynamic>> get accessLists => asMaps(data['accessLists']);
  List<Map<String, dynamic>> get certificates => asMaps(data['certificates']);

  String certName(String id) {
    if (id.isEmpty) return '';
    final c = certificates.where((x) => x['id'] == id).firstOrNull;
    return c != null ? str(c['name']) : id.replaceFirst(RegExp(r'^(le|custom|npm|caddy):'), '');
  }

  /// The certificates a host can use (not Caddy's own), plus the host's one when it is missing.
  List<(String, String)> certOptions(String value) {
    final certs = certificates.where((c) => !str(c['id']).startsWith('caddy:')).toList();
    return [
      ('', 'None (HTTP only)'),
      for (final c in certs)
        (
          str(c['id']),
          '${str(c['name'])}  (${strs(c['domains']).take(3).join(', ')}${strs(c['domains']).length > 3 ? ', ...' : ''}${daysLeft(c['expires']) != null ? ' · ${daysLeft(c['expires'])} d' : ''})',
        ),
      if (value.isNotEmpty && !certs.any((c) => c['id'] == value)) (value, '$value (missing)'),
    ];
  }
}

/// The Cloudflare zones of the saved token: [{id, name}], or why there are none.
class ZoneList {
  ZoneList(this.list, [this.error]);
  final List<Map<String, dynamic>> list;
  final String? error;

  /// The zone of a hostname ("app.example.com" → example.com) and the subdomain in it.
  (Map<String, dynamic>, String)? split(String hostname) {
    final h = hostname.toLowerCase().replaceFirst(RegExp(r'^\*\.'), '');
    final zones = list.where((z) => h == z['name'] || h.endsWith('.${z['name']}')).toList()..sort((a, b) => str(b['name']).length - str(a['name']).length);
    if (zones.isEmpty) return null;
    final z = zones.first;
    final name = str(z['name']);
    return (z, h == name ? '' : h.substring(0, h.length - name.length - 1));
  }
}
