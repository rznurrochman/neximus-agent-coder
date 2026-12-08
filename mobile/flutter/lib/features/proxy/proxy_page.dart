// The Proxy menu (web/js/proxy.js; like Nginx Proxy Manager) on the Linux machine picked in the Services / Cron Jobs /
// Firewall / Proxy / Sites menus. It follows what the machine already runs: detection finds Nginx, OpenResty, Caddy,
// Nginx Proxy Manager and cloudflared (on the machine or in containers), and the menu works on the chosen one.
// Server blocks Neximus did not write show as "existing" items, edited in the form when that is lossless, else as
// text. API: src/server/api_system/netops.rs (/api/linux/:host/proxy/...).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/native.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'common.dart';
import 'proxy_forms.dart';
import 'proxy_model.dart';
import 'proxy_setup.dart';

class ProxyPage extends StatefulWidget {
  const ProxyPage({super.key});

  @override
  State<ProxyPage> createState() => _ProxyPageState();
}

class _ProxyPageState extends State<ProxyPage> {
  final host = LinuxHost(AppState.instance, prefKey: 'proxy.host');
  final _view = GlobalKey<ProxyViewState>();

  @override
  void dispose() {
    host.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: 'Proxy',
      actions: [PageAction(Icons.refresh, 'Refresh (detect again)', () => _view.currentState?.refresh(fresh: true), primary: true)],
      body: LinuxGate(
        host: host,
        child: (_) => ProxyView(key: _view, host: host),
      ),
    );
  }
}

class ProxyView extends StatefulWidget {
  const ProxyView({super.key, required this.host});
  final LinuxHost host;

  @override
  State<ProxyView> createState() => ProxyViewState();
}

class ProxyViewState extends State<ProxyView> {
  Map<String, dynamic>? overview, detect, tunnel, data;
  bool loading = false;
  String error = '';
  String tab = Prefs.str('proxy.tab') ?? 'proxy';
  bool _loadedOnce = false;
  String query = '';
  final Set<String> selected = {};
  final jobs = Jobs();
  String logWhich = 'error';
  int logLines = Prefs.number('proxy.logLines') ?? 200;
  String logText = '';
  ZoneList? _zones;
  Future<ZoneList>? _zonesLoading;

  LinuxHost get host => widget.host;
  ProxyCtx get ctx => ProxyCtx(host: host, overview: overview ?? {}, data: data ?? {}, zones: loadZones);
  String get engine => overview == null ? '' : ctx.engine;
  Map<String, dynamic>? get target => overview?['target'] == null ? null : asMap(overview!['target']);
  bool get isNginx => engine == 'nginx' || engine == 'openresty';
  String get mode => str(asMap(overview?['settings'])['mode']);

  /// An Nginx Proxy Manager the user installed (not Neximus's own container).
  bool get foreignNpm => engine == 'npm' && asMap(target?['place'])['kind'] == 'container' && asMap(target?['place'])['name'] != npmContainer;

  bool get ready {
    final o = overview;
    if (o == null) return false;
    final s = asMap(o['settings']);
    if (o['target'] == null) return s['mode'] == 'native' && truthy(asMap(asMap(o['server'])['nginx'])['ready']);
    if (engine == 'npm') return truthy(target?['running']) && truthy(s['npmLoggedIn']) && asMap(o['npm'])['reachable'] != false;
    return true;
  }

  List<String> get tabs => engineTabs[engine] ?? engineTabs['']!;

  /// New items can be added on this tab (a fresh nginx needs Setup first, except certificates).
  bool get canAdd => !(isNginx && target != null && !truthy(asMap(asMap(overview?['server'])['nginx'])['ready']) && tab != 'certs');

  @override
  void initState() {
    super.initState();
    jobs.addListener(_redraw);
    refresh();
  }

  @override
  void dispose() {
    jobs.removeListener(_redraw);
    jobs.dispose();
    super.dispose();
  }

  void _redraw() {
    if (mounted) setState(() {});
  }

  Future<dynamic> req(String method, String path, {Object? body, Map<String, dynamic>? query}) => host.request(context, method, path, body: body, query: query);

  Future<void> refresh({bool fresh = false}) async {
    if (!mounted) return;
    setState(() => loading = true);
    final base = host.base;
    try {
      // the overview (fresh) re-detects; the detection then comes from that 30-second cache
      final o = asMap(await req('GET', '$base/proxy', query: fresh ? {'fresh': '1'} : null));
      Map<String, dynamic> d;
      try {
        d = asMap(await req('GET', '$base/proxy/detect'));
      } catch (e) {
        d = {'targets': [], 'ports': {}, 'chosen': null, 'installable': [], 'error': '$e'};
      }
      if (!mounted) return;
      overview = o;
      detect = d;
      error = '';
      if (engine == 'tunnel') {
        try {
          tunnel = asMap(await req('GET', '$base/proxy/tunnel'));
        } catch (e) {
          tunnel = {'error': '$e'};
        }
      } else {
        tunnel = null;
      }
      data = ready ? asMap(await req('GET', '$base/proxy/items')) : null;
      final t = tabs;
      if (!ready) {
        tab = 'setup';
      } else if (!t.contains(tab) || (!_loadedOnce && tab == 'setup')) {
        tab = t.first;
      }
      _loadedOnce = true;
      selected.removeWhere((k) => _find(k) == null);
    } catch (e) {
      error = '$e';
      if (RegExp('Log in to Nginx Proxy Manager|saved Nginx Proxy Manager login|Choose how this server is managed').hasMatch(error)) tab = 'setup';
    } finally {
      if (mounted) setState(() => loading = false);
    }
    if (tab == 'log' && ready) loadLog();
  }

  Future<ZoneList> loadZones({bool force = false}) {
    if (_zones != null && !force) return Future.value(_zones);
    if (_zonesLoading != null && !force) return _zonesLoading!;
    return _zonesLoading = () async {
      try {
        final r = asMap(await host.api.get('/api/cloudflare/zones'));
        _zones = ZoneList(asMaps(r['zones']));
      } catch (e) {
        _zones = ZoneList([], '$e');
      }
      _zonesLoading = null;
      return _zones!;
    }();
  }

  Future<void> loadLog() async {
    try {
      final r = asMap(await req('GET', '${host.base}/proxy/log', query: {'which': logWhich, 'lines': '$logLines'}));
      logText = str(r['text']).isEmpty ? '(empty)' : str(r['text']);
    } catch (e) {
      logText = '$e';
    }
    _redraw();
  }

  void setTab(String t) {
    setState(() {
      tab = t;
      query = '';
      selected.clear();
    });
    Prefs.setStr('proxy.tab', t);
    if (t == 'log') loadLog();
  }

  // ---------------------------------------------------------------- actions

  /// A change; its message as a toast, then the overview again. A multi-line error shows as text.
  Future<dynamic> act(Future<dynamic> Function() fn, [String? okMessage]) async {
    try {
      final r = await fn();
      if (mounted) toast(context, str(asMap(r)['message']).isNotEmpty ? str(asMap(r)['message']) : okMessage ?? 'Done.');
      await refresh(fresh: true);
      return r ?? true;
    } catch (e) {
      if (!mounted) return null;
      if ('$e'.contains('\n')) {
        await showTextDialog(context, 'Not changed', text: '$e');
      } else {
        toast(context, '$e', error: true);
      }
      return null;
    }
  }

  Future<void> startJob(String path, {Object? body, void Function(Map<String, dynamic> job)? onDone}) async {
    try {
      final r = asMap(await req('POST', path, body: body ?? const {}));
      if (!mounted) return;
      final job = await jobs.follow(context, asMap(r['job']), (id) => '/api/proxy/jobs/$id');
      await refresh(fresh: true);
      if (job['state'] == 'done') onDone?.call(job);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> useTarget(String id) async {
    if (id == target?['id']) return;
    try {
      await req('PUT', '${host.base}/proxy/settings', body: {'target': id});
      data = null;
      tab = 'proxy';
      await refresh();
      if (mounted) toast(context, 'Working on ${engineLabel[engine] ?? id}.');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> installEngine(String what) async {
    final item = installs.where((i) => i.$3 == what).firstOrNull;
    if (what == 'npm') return npmDeploy();
    final cmd = str(asMap(asMap(overview?['server'])['installs'])['nginx']);
    if (what == 'nginx' && cmd.isNotEmpty) {
      if (!await confirmRun(context, 'Install nginx', cmd)) return;
    } else {
      final ok = await confirm(
        context,
        'Install ${item?.$2 ?? what}',
        message:
            'Neximus installs ${item?.$2 ?? what} on the server as root: ${item?.$4 ?? ''}.'
            '${what == 'caddy-cloudflare' ? "\n\nThe caddy binary is replaced by Caddy's official build with the caddy-dns/cloudflare module; the saved Cloudflare token goes into its service environment." : ''}'
            '\n\nThe job\'s output shows here when it ends.',
        ok: 'Install',
      );
      if (!ok) return;
    }
    await startJob('${host.base}/proxy/install/$what');
  }

  /// An install of the Setup tab (certbot, the Cloudflare plugin, renewal, the stream module, Docker).
  Future<void> installTool(String what) async {
    final cmd = str(asMap(asMap(overview?['server'])['installs'])[what]);
    if (!await confirmRun(context, 'Install $what', cmd)) return;
    await startJob('${host.base}/proxy/install/$what');
  }

  Future<void> setupNeximus() async {
    final n = asMap(asMap(overview?['server'])['nginx']);
    final name = engineLabel[engine] ?? 'nginx';
    final dir = '${str(n['conf']).isEmpty ? '/etc/nginx' : str(n['conf']).replaceFirst(RegExp(r'/[^/]*$'), '')}/neximus';
    final file = str(n['includeFile']).isNotEmpty ? str(n['includeFile']) : '${str(n['includeDir'])}/neximus.conf';
    final ok = await confirm(
      context,
      'Set up Neximus in $name',
      message:
          'Neximus adds one file with one include line to $file and its own folder $dir (snippets, hosts, streams, access lists). Nothing else in your config is changed. It is tested with ${testCmd[engine] ?? 'nginx -t'} before $name reloads.',
      ok: 'Set up',
    );
    if (ok) await act(() => req('POST', '${host.base}/proxy/setup'));
  }

  Future<void> setupStreams() async {
    final n = asMap(asMap(overview?['server'])['nginx']);
    final ok = await confirm(
      context,
      'Switch streams on',
      message:
          "TCP/UDP streams live in nginx's stream { } context, at the top level of ${str(n['conf'])}, so this once adds a marked block at its end:\n\n"
          '# neximus-stream-begin ...\nstream {\n    include .../neximus/stream/*.conf;\n}\n# neximus-stream-end\n\nIt is tested first; if the test fails (e.g. no stream module), the file is put back as it was.',
      ok: 'Switch on',
    );
    if (ok) await act(() => req('POST', '${host.base}/proxy/streams'));
  }

  Future<void> npmDeploy() async {
    final o = overview;
    if (o == null) return;
    final docker = asMap(asMap(o['server'])['docker']);
    if (!truthy(docker['installed'])) {
      toast(context, 'Docker is not installed on this server. Install it first.', error: true);
      return;
    }
    final running = truthy(asMap(asMap(o['server'])['nginx'])['running']);
    final r = await showTextDialog(
      context,
      truthy(docker['npm']) ? 'Re-deploy Nginx Proxy Manager' : 'Deploy Nginx Proxy Manager',
      message:
          '${running ? 'A native nginx is running here and holds ports 80/443: stop it first, or the container cannot start.\n\n' : ''}'
          'Neximus runs this on the server as root. Hosts, certificates and the login are kept in /opt/neximus-npm, so a re-deploy keeps them. The admin port 81 is published on 127.0.0.1 only; Neximus reaches it through SSH.',
      text: strs(asMap(o['commands'])['npmDeploy']).join('\n'),
      buttons: [('ok', 'Deploy', false)],
      close: 'Cancel',
    );
    if (r != 'ok') return;
    await startJob(
      '${host.base}/proxy/npm/deploy',
      onDone: (_) {
        Timer(const Duration(seconds: 4), () {
          if (mounted) openNpm('npm-login');
        });
      },
    );
  }

  Future<void> savePorts(String ports) => act(() => req('PUT', '${host.base}/proxy/settings', body: {'npmPorts': ports}), 'Stream ports saved. Re-deploy to publish them.');

  Future<void> saveCertSettings(String email, String token) =>
      act(() => req('PUT', '${host.base}/proxy/settings', body: {'email': email, if (token.trim().isNotEmpty) 'cloudflareToken': token.trim()}), 'Saved.');

  Future<void> forgetToken() => act(() => req('PUT', '${host.base}/proxy/settings', body: {'cloudflareToken': ''}), 'Token forgotten.');

  Future<bool> saveTunnelToken(String token) async {
    if (token.trim().isEmpty) {
      toast(context, 'Paste the token first.', error: true);
      return false;
    }
    try {
      final r = asMap(await req('PUT', '${host.base}/proxy/tunnel/token', body: {'token': token.trim()}));
      _zones = null;
      final n = asList(r['zones']).length;
      if (mounted) toast(context, 'Token saved${n > 0 ? ': $n domain${n == 1 ? '' : 's'}' : ''}.');
      await refresh();
      return true;
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
      return false;
    }
  }

  Future<void> tunnelSetup() async {
    final t = tunnel?['tunnel'] == null ? null : asMap(tunnel!['tunnel']);
    final r = await showTextDialog(
      context,
      t != null ? 'Start the tunnel' : 'Set up Cloudflare Tunnel',
      message:
          (t != null
              ? 'Neximus installs cloudflared when needed and starts it for the tunnel ${str(t['name']).isEmpty ? str(t['id']) : str(t['name'])}.'
              : 'Neximus creates a tunnel in your Cloudflare account (or adopts the one the Remote Access menu made for this server: never two), installs cloudflared on the server as a service and starts it.') +
          (truthy(tunnel?['token']) ? '' : '\n\nSave a Cloudflare API token first: it is needed to create the tunnel.'),
      buttons: [('ok', t != null ? 'Start' : 'Set up', false)],
      close: 'Cancel',
    );
    if (r == 'ok') await startJob('${host.base}/proxy/tunnel/setup', body: const {});
  }

  /// Connects to an Nginx Proxy Manager the user installed; its default login must be replaced first (login form).
  Future<String?> npmConnect(String email, String password) async {
    try {
      final res = asMap(await req('POST', '${host.base}/proxy/npm/connect', body: {'email': email, 'password': password, 'target': str(target?['id'])}));
      if (!truthy(res['ok'])) {
        if (mounted) await openNpm('npm-login', error: str(res['message']), email: email);
        return null;
      }
      if (mounted) toast(context, 'Connected as ${str(res['email'])}');
      tab = 'proxy';
      await refresh(fresh: true);
      return null;
    } catch (e) {
      return '$e';
    }
  }

  Future<void> openNpm(String kind, {String? error, String? email}) async {
    final r = await openForm<String>(context, NpmForm(ctx: ctx, kind: kind, foreign: foreignNpm, error: error, email: email));
    if (!mounted || r == null) return;
    if (r.startsWith('login:')) {
      toast(context, 'Logged in as ${r.substring(6)}');
      if (tab == 'setup') tab = 'proxy';
    } else if (r.startsWith('connected:')) {
      toast(context, 'Connected as ${r.substring(10)}');
      tab = 'proxy';
    } else if (r.startsWith('needNew:')) {
      // NPM's default login must be replaced first: the login form asks for the new e-mail and password
      final parts = r.substring(8).split('\n');
      await openNpm('npm-login', error: parts.skip(1).join('\n'), email: parts.first);
      return;
    }
    await refresh(fresh: true);
  }

  // ---------------------------------------------------------------- items

  /// The item of a row key (`proxy:ID`, `stream:ID`, `access:ID`, `cert:ID`, `tunnel:ID`).
  (String, Map<String, dynamic>)? _find(String key) {
    final i = key.indexOf(':');
    if (i < 0 || data == null) return null;
    final kind = key.substring(0, i);
    final id = key.substring(i + 1);
    Map<String, dynamic>? it;
    if (kind == 'cert') {
      it = ctx.certificates.where((c) => c['id'] == id).firstOrNull;
    } else if (kind == 'stream') {
      it = ctx.streams.where((c) => str(c['id']) == id).firstOrNull;
    } else if (kind == 'access') {
      it = ctx.accessLists.where((c) => str(c['id']) == id).firstOrNull;
    } else if (kind == 'tunnel') {
      it = ctx.hosts.where((c) => str(c['id']) == id).firstOrNull;
    } else {
      it = ctx.hosts.where((h) => h['kind'] == kind && str(h['id']) == id).firstOrNull;
    }
    return it == null ? null : (kind, it);
  }

  /// Opens the form of an item (null: a new one). raw: an existing block as text.
  Future<void> openItem(String kind, Map<String, dynamic>? item, {bool raw = false, bool overwrite = false, String? error}) async {
    final r = await openForm<ProxyFormResult>(context, ProxyItemForm(ctx: ctx, kind: kind, item: item, raw: raw, overwrite: overwrite, error: error));
    if (!mounted || r == null) return;
    switch (r.kind) {
      case 'saved':
        toast(context, r.message, error: r.message.contains('Cloudflare Tunnel: '));
        await refresh();
      case 'dns':
        // the host itself was saved; its tunnel hostname is taken in DNS: the form comes back with "Replace the DNS record"
        await refresh();
        final again = _findAgain(kind, item, r.hostname);
        if (!mounted) return;
        if (again == null) {
          toast(context, r.message, error: true);
          return;
        }
        final shown = r.tunnel != null && !truthy(asMap(again['tunnel'])['on']) ? {...again, 'tunnel': r.tunnel} : again;
        await openItem(kind, shown, overwrite: true, error: r.message);
      case 'reload':
        await refresh(fresh: true);
        final again = _findAgain(kind, item, null);
        if (!mounted) return;
        if (again != null) {
          await openItem(kind, again, raw: raw, error: 'Loaded again from the server. Make your change once more.');
        } else {
          toast(context, 'That block is not there any more.', error: true);
        }
      case 'cert-for':
        await openCert(domains: r.domains);
      case 'install-caddy-cf':
        await installEngine('caddy-cloudflare');
    }
  }

  /// After a refresh: the form's item again (an external block's id changes with its text: found by file and place).
  Map<String, dynamic>? _findAgain(String kind, Map<String, dynamic>? item, String? hostname) {
    final hosts = ctx.hosts;
    if (item != null) {
      final same =
          hosts.where((h) => str(h['id']) == str(item['id'])).firstOrNull ??
          (str(item['file']).isNotEmpty ? hosts.where((h) => h['file'] == item['file'] && str(h['blockIndex']) == str(item['blockIndex'])).firstOrNull : null);
      if (same != null) return same;
    }
    final want = hostname ?? (strs(item?['domains']).isEmpty ? null : strs(item?['domains']).first);
    if (want == null) return null;
    return hosts.where((h) => (kind == 'tunnel' || h['kind'] == kind) && strs(h['domains']).contains(want)).firstOrNull;
  }

  Future<void> openCert({List<String> domains = const []}) async {
    final r = await openForm<Map<String, dynamic>>(context, CertForm(ctx: ctx, domains: domains));
    if (!mounted || r == null) return;
    if (r['job'] != null) {
      final job = await jobs.follow(context, asMap(r['job']), (id) => '/api/proxy/jobs/$id');
      if (job.isNotEmpty) await refresh(fresh: true);
    } else {
      toast(context, str(r['message']).isEmpty ? 'Saved.' : str(r['message']));
      await refresh();
    }
  }

  void newItem() {
    final kind = tab == 'certs' ? 'cert' : tab;
    if (kind == 'cert') {
      openCert();
    } else if (kindLabel.containsKey(kind)) {
      openItem(kind, null);
    }
  }

  Future<void> toggle(String kind, Map<String, dynamic> item, bool on) async {
    final urlKind = kind == 'tunnel' ? 'proxy' : kind;
    await act(() => req('POST', '${host.base}/proxy/$urlKind/${Uri.encodeComponent(str(item['id']))}/enabled', body: {'enabled': on}), on ? 'Switched on.' : 'Switched off.');
  }

  Future<void> deleteItem(String kind, Map<String, dynamic> item) async {
    final domains = strs(item['domains']);
    final label = str(item['name']).isNotEmpty
        ? str(item['name'])
        : domains.isNotEmpty
        ? domains.join(', ')
        : str(item['id']);
    final ext = item['origin'] == 'external' && str(item['file']).isNotEmpty;
    final ok = await confirm(context, 'Delete this?', message: '$label${ext ? '\n\nThis removes the block from ${str(item['file'])}; a copy of the file is kept.' : ''}', ok: 'Delete', danger: true);
    if (!ok) return;
    final id = Uri.encodeComponent(str(item['id']));
    if (kind == 'cert') {
      await act(() => req('DELETE', '${host.base}/proxy/certificates/$id'), 'Deleted.');
    } else {
      await act(() => req('DELETE', '${host.base}/proxy/${kind == 'tunnel' ? 'proxy' : kind}/$id'), 'Deleted.');
    }
  }

  void showLogOf(Map<String, dynamic> h) {
    logWhich = 'host:${str(h['id'])}';
    setTab('log');
  }

  /// The actions of a row (long press / ⋮), as the desktop's right-click menu.
  void rowActions(String key) {
    final f = _find(key);
    if (f == null) return;
    final (kind, item) = f;
    final domains = strs(item['domains']);
    final readonly = truthy(item['readonly']);
    final managed = (kind != 'cert' || truthy(item['managed'])) && !readonly && item['host'] == null;
    final https =
        item['certificate'] != null && str(item['certificate']).isNotEmpty || truthy(item['ssl']) || (str(item['engine']).isEmpty ? engine : str(item['engine'])) == 'caddy' && item['tls'] != 'off';
    showActions(
      context,
      title: domains.isNotEmpty ? domains.first : str(item['name']),
      actions: [
        if (kind != 'cert') PageAction(readonly ? Icons.visibility_outlined : Icons.edit_outlined, readonly ? 'View' : 'Edit', () => openItem(kind, item)),
        if (item['origin'] == 'external' && item['editable'] == 'form' && !readonly) PageAction(Icons.code, 'Edit as text', () => openItem(kind, item, raw: true)),
        if (hostKinds.contains(kind) && isNginx && item['origin'] != 'external') PageAction(Icons.article_outlined, 'Log', () => showLogOf(item)),
        if (kind == 'cert' && str(item['provider']) == 'letsencrypt' && !str(item['id']).startsWith('caddy:'))
          PageAction(Icons.autorenew, 'Renew now', () => startJob('${host.base}/proxy/certificates/${Uri.encodeComponent(str(item['id']))}/renew')),
        if ((hostKinds.contains(kind) || kind == 'tunnel') && domains.isNotEmpty)
          PageAction(
            Icons.open_in_new,
            'Open ${domains.first}',
            () => Native.openUrl('${https || kind == 'tunnel' ? 'https' : 'http'}://${domains.first.replaceFirst(RegExp(r'^\*\.'), '')}${str(item['path'])}'),
          ),
        if (str(item['file']).isNotEmpty) PageAction(Icons.content_copy, 'Copy the file path', () => copyText(context, str(item['file']))),
        if (domains.isNotEmpty) PageAction(Icons.content_copy, 'Copy the domains', () => copyText(context, domains.join(' '))),
        if (bulkTabs.contains(tab) && !readonly)
          PageAction(Icons.check_box_outlined, selected.contains(key) ? 'Unselect' : 'Select', () => setState(() => selected.contains(key) ? selected.remove(key) : selected.add(key))),
        if (managed) PageAction(Icons.delete_outline, 'Delete', () => deleteItem(kind, item), primary: true),
      ],
    );
  }

  // ---------------------------------------------------------------- bulk

  /// Why an item cannot take a bulk action (null: it can).
  String? _blocked(Map<String, dynamic> it) {
    if (it['owner'] == 'remote-access') return 'made in the Remote Access menu: change it there';
    if (truthy(it['readonly'])) return str(it['why']).isNotEmpty ? 'read-only: ${str(it['why'])}' : 'read-only here';
    return null;
  }

  List<String> get _bulkNotes {
    if (engine == 'npm') return ['Nginx Proxy Manager applies each change itself, one after the other.'];
    if (engine == 'tunnel') return ['Each hostname is changed at Cloudflare, one after the other.'];
    if (engine == 'caddy') return ['One transaction: every file is changed, caddy validates once and reloads once; if it refuses, everything is put back.'];
    return ['One transaction: every file is changed, ${engine == 'openresty' ? 'openresty' : 'nginx'} -t tests once and it reloads once; if the test fails, everything is put back.'];
  }

  String _label(String key) {
    final f = _find(key);
    if (f == null) return key;
    final it = f.$2;
    if (f.$1 == 'stream') return ':${str(it['port'])} → ${str(it['forwardHost'])}:${str(it['forwardPort'])}';
    final d = strs(it['domains']);
    return d.isNotEmpty ? d.first : '(default server)';
  }

  Future<void> bulk(String action) async {
    final keys = selected.toList();
    final go = <String>[], skip = <String>[], warns = <String>[];
    for (final k in keys) {
      final f = _find(k);
      if (f == null) {
        skip.add('${_label(k)}: gone');
        continue;
      }
      final it = f.$2;
      final why = _blocked(it) ?? (action == 'delete' ? null : (truthy(it['enabled']) == (action == 'enable') ? (action == 'enable' ? 'already on' : 'already off') : null));
      if (why != null) {
        skip.add('${_label(k)}: $why');
        continue;
      }
      go.add(k);
      if (it['origin'] == 'external' && str(it['file']).isNotEmpty) {
        warns.add(
          action == 'delete'
              ? '${_label(k)}: existing block: cut from ${str(it['file'])} (a copy of the file is kept in /var/backups/neximus-nginx)'
              : '${_label(k)}: existing block: changed in place in ${str(it['file'])}',
        );
      }
      if (action == 'delete' && truthy(asMap(it['tunnel'])['on']) && it['engine'] != 'tunnel') warns.add('${_label(k)}: its Cloudflare Tunnel route ${str(asMap(it['tunnel'])['hostname'])} goes too');
    }
    final nouns = bulkNouns[tab] ?? ('item', 'items');
    final verb = {'enable': 'Switch on', 'disable': 'Switch off', 'delete': 'Delete'}[action]!;
    if (go.isEmpty) {
      await showTextDialog(context, '$verb: nothing to do', text: skip.join('\n'));
      return;
    }
    if (!mounted) return;
    final ok = await confirm(
      context,
      '$verb ${go.length} ${go.length == 1 ? nouns.$1 : nouns.$2}?',
      message: [
        if (action == 'delete') "They are removed from the server's configuration.",
        ..._bulkNotes,
        if (warns.isNotEmpty) '\n${warns.join('\n')}',
        if (skip.isNotEmpty) '\nSkipped (${skip.length}):\n${skip.join('\n')}',
      ].join('\n'),
      ok: verb,
      danger: action == 'delete',
    );
    if (!ok) return;
    try {
      // all ids in one call: one transaction on the server (the page's "tunnel:" rows are the server's "proxy:" items)
      final r = asMap(
        await req(
          'POST',
          '${host.base}/proxy/bulk',
          body: {
            'action': action,
            'ids': [for (final k in go) k.replaceFirst(RegExp('^tunnel:'), 'proxy:')],
          },
        ),
      );
      final results = asMaps(r['results']);
      final failed = <String>[];
      for (var i = 0; i < results.length && i < go.length; i++) {
        if (!truthy(results[i]['ok'])) failed.add('${_label(go[i])}: ${str(results[i]['error'])}');
      }
      selected.clear();
      if (!mounted) return;
      if (failed.isEmpty) {
        toast(context, '$verb: ${go.length} done');
      } else {
        await showTextDialog(context, '$verb: ${go.length - failed.length} done, ${failed.length} failed', text: failed.join('\n'));
      }
    } catch (e) {
      if (mounted) {
        if ('$e'.contains('\n')) {
          await showTextDialog(context, 'Not changed', text: '$e');
        } else {
          toast(context, '$e', error: true);
        }
      }
    }
    await refresh(fresh: true);
  }

  // ---------------------------------------------------------------- view

  bool _matches(String text) => query.trim().isEmpty || text.toLowerCase().contains(query.trim().toLowerCase());

  @override
  Widget build(BuildContext context) {
    final t = proxyTabs[tab]!;
    final rows = _rows();
    final headers = _headers(context);
    final showFab = t.add != null && ready && canAdd && data != null;
    return Scaffold(
      backgroundColor: Colors.transparent,
      floatingActionButton: showFab ? FloatingActionButton.extended(onPressed: newItem, icon: const Icon(Icons.add), label: Text(t.add!)) : null,
      body: RefreshIndicator(
        onRefresh: () => refresh(fresh: true),
        child: ListView.builder(
          padding: const EdgeInsets.only(bottom: 96),
          itemCount: headers.length + rows.length,
          itemBuilder: (context, i) => _wrap(i < headers.length ? headers[i] : rows[i - headers.length](context)),
        ),
      ),
    );
  }

  Widget _wrap(Widget w) => Align(
    alignment: Alignment.topCenter,
    child: ConstrainedBox(constraints: const BoxConstraints(maxWidth: 1100), child: w),
  );

  List<Widget> _headers(BuildContext context) {
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    final out = <Widget>[];
    out.add(_engines(context));
    final notes = _noteLines(context);
    if (notes.isNotEmpty) out.add(Section(children: notes));
    // the tabs
    final counts = <String, int>{'stream': ctx.streams.length, 'access': ctx.accessLists.length, 'certs': ctx.certificates.length, if (engine == 'tunnel') 'tunnel': ctx.hosts.length};
    if (engine != 'tunnel') {
      for (final h in ctx.hosts) {
        counts[str(h['kind'])] = (counts[str(h['kind'])] ?? 0) + 1;
      }
    }
    out.add(
      SizedBox(
        height: 52,
        child: ListView(
          scrollDirection: Axis.horizontal,
          padding: EdgeInsets.symmetric(horizontal: pad, vertical: 8),
          children: [
            for (final k in tabs)
              Padding(
                padding: const EdgeInsets.only(right: 6),
                child: ChoiceChip(
                  label: Text('${proxyTabs[k]!.label}${ready && (counts[k] ?? 0) > 0 ? '  ${counts[k]}' : ''}'),
                  selected: k == tab,
                  onSelected: !ready && k != 'setup' && k != 'log' ? null : (_) => setTab(k),
                ),
              ),
          ],
        ),
      ),
    );
    final listTab = !['log', 'setup'].contains(tab);
    if (listTab && data != null) {
      out.add(
        Padding(
          padding: EdgeInsets.fromLTRB(pad, 0, pad, 8),
          child: SearchField(onChanged: (v) => setState(() => query = v), hint: 'Search ${proxyTabs[tab]!.label.toLowerCase()}'),
        ),
      );
    }
    if (selected.isNotEmpty && bulkTabs.contains(tab)) {
      final nouns = bulkNouns[tab] ?? ('item', 'items');
      out.add(
        Card(
          color: nx.accentSoft,
          child: Padding(
            padding: const EdgeInsets.fromLTRB(12, 6, 6, 6),
            child: Wrap(
              spacing: 6,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text('${selected.length} ${selected.length == 1 ? nouns.$1 : nouns.$2} selected', style: const TextStyle(fontWeight: FontWeight.w600)),
                TextButton(onPressed: () => setState(() => selected.addAll(_bulkKeys())), child: const Text('Select all')),
                TextButton.icon(onPressed: () => bulk('enable'), icon: const Icon(Icons.toggle_on_outlined), label: const Text('On')),
                TextButton.icon(onPressed: () => bulk('disable'), icon: const Icon(Icons.toggle_off_outlined), label: const Text('Off')),
                TextButton.icon(
                  onPressed: () => bulk('delete'),
                  icon: Icon(Icons.delete_outline, color: nx.bad),
                  label: Text('Delete', style: TextStyle(color: nx.bad)),
                ),
                IconButton(onPressed: () => setState(selected.clear), icon: const Icon(Icons.close), tooltip: 'Clear the selection'),
              ],
            ),
          ),
        ),
      );
    }
    if (tab == 'stream' && data != null) {
      final h = _streamsHint(context);
      if (h != null) out.add(h);
    }
    if (tab == 'certs' && data != null) {
      final renew = str(asMap(asMap(overview?['server'])['certbot'])['renew']);
      final text = engine == 'caddy'
          ? 'Caddy gets and renews its certificates by itself; they show here read-only. Uploaded certificates can be picked in a host\'s HTTPS tab ("Uploaded certificate").'
          : isNginx
          ? (renew.isNotEmpty
                ? "Let's Encrypt certificates renew on their own ($renew); ${engineLabel[engine]} reloads after each renewal."
                : 'No automatic renewal was found for certbot on this server. Add it in the Setup tab.')
          : '';
      if (text.isNotEmpty) {
        out.add(
          Padding(
            padding: EdgeInsets.symmetric(horizontal: pad),
            child: Hint(text),
          ),
        );
      }
    }
    if (tab == 'tunnel') out.add(TunnelCard(view: this));
    return out;
  }

  List<String> _bulkKeys() {
    if (data == null) return [];
    if (tab == 'stream') return [for (final s in _streamRows()) 'stream:${str(s['id'])}'];
    if (tab == 'tunnel') {
      return [
        for (final h in _tunnelRows())
          if (!truthy(h['readonly'])) 'tunnel:${str(h['id'])}',
      ];
    }
    return [
      for (final h in _hostRows())
        if (!truthy(h['readonly'])) '${str(h['kind'])}:${str(h['id'])}',
    ];
  }

  Widget _engines(BuildContext context) {
    final nx = Nx.of(context);
    final d = detect;
    final pad = pagePadding(context);
    if (d == null) {
      return loading
          ? Padding(
              padding: EdgeInsets.all(pad),
              child: Text('Looking for proxies on the server…', style: TextStyle(color: nx.muted)),
            )
          : const SizedBox.shrink();
    }
    final chosen = str(target?['id'] ?? d['chosen']);
    final targets = asMaps(d['targets']);
    final conflicts = _conflicts();
    return Padding(
      padding: EdgeInsets.fromLTRB(pad, 10, pad, 0),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              if (targets.isEmpty) Text(str(d['error']).isNotEmpty ? str(d['error']) : 'No proxy found on this server. Install one in the Setup tab.', style: TextStyle(color: nx.muted)),
              for (final t in targets)
                Tooltip(
                  message: truthy(t['usable'])
                      ? '${str(t['label'])} ${placeText(t)}${str(t['version']).isNotEmpty ? ' · ${str(t['version'])}' : ''} · ${str(t['state'])}'
                      : (str(t['why']).isEmpty ? 'Not usable' : str(t['why'])),
                  child: ChoiceChip(
                    avatar: Dot(stateDot(t)),
                    label: Text('${str(t['label'])} · ${placeText(t)}', overflow: TextOverflow.ellipsis),
                    selected: str(t['id']) == chosen,
                    onSelected: truthy(t['usable']) ? (_) => useTarget(str(t['id'])) : null,
                  ),
                ),
              TextButton.icon(onPressed: () => refresh(fresh: true), icon: const Icon(Icons.radar, size: 18), label: const Text('Detect again')),
            ],
          ),
          if (chosen.isEmpty && targets.any((t) => truthy(t['usable'])))
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: Text('↑ Several engines run here and none holds ports 80/443: pick the one this menu should work on.', style: TextStyle(color: nx.warn)),
            ),
          for (final c in conflicts)
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: Text('⚠ $c', style: TextStyle(color: nx.warn, fontSize: 13)),
            ),
        ],
      ),
    );
  }

  /// One warning per pair of engines that want the same port.
  List<String> _conflicts() {
    final d = detect;
    final targets = asMaps(d?['targets']);
    if (targets.isEmpty) return [];
    final byId = {for (final t in targets) str(t['id']): t};
    final seen = <String>{};
    final out = <String>[];
    final ports = asMap(d?['ports']);
    for (final t in targets) {
      for (final other in strs(t['conflicts'])) {
        final pair = ([str(t['id']), other]..sort()).join('|');
        if (!seen.add(pair)) continue;
        final o = byId[other];
        final both = strs(t['ports']).where((p) => strs(o?['ports']).contains(p) && (p == '80' || p == '443')).toList();
        final portText = both.isNotEmpty ? 'port${both.length > 1 ? 's' : ''} ${both.join(' and ')}' : 'ports 80/443';
        final owners = ['80', '443'].where((p) => str(ports[p]).isNotEmpty).map((p) => '$p: ${str(ports[p])}').join(', ');
        out.add(
          '${str(t['label'])} (${placeText(t)}) and ${str(o?['label'] ?? other)} (${o == null ? '' : placeText(o)}) both want $portText. Only one can listen on a port${owners.isNotEmpty ? '; now $owners' : ''}. Stop one of them, or move it to other ports.',
        );
      }
    }
    return out;
  }

  List<Widget> _noteLines(BuildContext context) {
    final nx = Nx.of(context);
    final out = <Widget>[];
    Widget line(String text, {Color? color}) => Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Text(text, style: TextStyle(color: color ?? nx.text2, fontSize: 13)),
    );
    if (loading) {
      out.add(
        Row(
          children: [
            const SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2)),
            const Gap.h(8),
            Text('Reading the server…', style: TextStyle(color: nx.text2)),
          ],
        ),
      );
    }
    if (error.isNotEmpty) out.add(line(error, color: nx.bad));
    for (final j in jobs.running.values) {
      out.add(
        Row(
          children: [
            Expanded(child: line('⏳ ${str(j['title'])}: running for ${duration(j['startedAt'])}…')),
            TextButton(onPressed: () => jobs.show(context, str(j['id'])), child: const Text('Show')),
          ],
        ),
      );
    }
    for (final w in strs(data?['warnings'])) {
      out.add(line('⚠ $w', color: nx.warn));
    }
    final listTab = ['proxy', 'redirect', 'dead', 'static', 'stream', 'access'].contains(tab);
    if (testCmd[engine] != null && ready && listTab) {
      out.add(line('Every change is tested with ${testCmd[engine]} before ${engineLabel[engine]} reloads; existing files are backed up first, and put back when the test fails.', color: nx.muted));
    }
    if (isNginx && target != null && !truthy(asMap(asMap(overview?['server'])['nginx'])['ready']) && listTab) {
      out.add(
        Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            line('Existing server blocks can be edited now. To add new hosts, set Neximus up in ${engineLabel[engine]} first.'),
            TextButton(onPressed: setupNeximus, child: const Text('Set up')),
          ],
        ),
      );
    }
    return out;
  }

  Widget? _streamsHint(BuildContext context) {
    final pad = pagePadding(context);
    if (engine == 'npm') {
      if (foreignNpm) {
        return Padding(
          padding: EdgeInsets.symmetric(horizontal: pad),
          child: const Hint('This Nginx Proxy Manager was not deployed by Neximus: a stream port must be published by its container (in its compose file or run command).'),
        );
      }
      final ports = strs(asMap(overview?['settings'])['npmPorts']);
      return Padding(
        padding: EdgeInsets.symmetric(horizontal: pad),
        child: Hint(
          'Nginx Proxy Manager runs in a container: a stream port must be published by it. Published: ${ports.isEmpty ? 'none' : ports.join(' ')} (change them in the Setup tab, then re-deploy).',
        ),
      );
    }
    final n = asMap(asMap(overview?['server'])['nginx']);
    if (truthy(n['ready']) && !truthy(n['streamsEnabled'])) {
      return Padding(
        padding: EdgeInsets.symmetric(horizontal: pad),
        child: Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Hint('Streams are off on this server. Switching them on adds one marked stream { include ...; } block to ${str(n['conf'])}, tested before ${engineLabel[engine] ?? 'nginx'} reloads.'),
            FilledButton.tonal(onPressed: setupStreams, child: const Text('Switch streams on')),
          ],
        ),
      );
    }
    return null;
  }

  List<Map<String, dynamic>> _hostRows() =>
      ctx.hosts.where((h) => h['kind'] == tab && _matches('${strs(h['domains']).join(' ')} ${str(h['forwardHost'])} ${str(h['redirectTo'])} ${str(h['root'])} ${str(h['file'])}')).toList();
  List<Map<String, dynamic>> _streamRows() => ctx.streams.where((s) => _matches('${str(s['port'])} ${str(s['forwardHost'])} ${str(s['forwardPort'])}')).toList();
  List<Map<String, dynamic>> _tunnelRows() => ctx.hosts.where((h) => _matches('${strs(h['domains']).join(' ')} ${str(h['service'])} ${str(h['forwardHost'])}')).toList();

  /// The rows of the open tab (lazily built).
  List<WidgetBuilder> _rows() {
    if (tab == 'setup') return [(c) => ProxySetup(view: this)];
    if (tab == 'log') return [(c) => _logView(c)];
    if (data == null) {
      return [
        if (!loading)
          (c) => const Padding(
            padding: EdgeInsets.only(top: 40),
            child: EmptyState(icon: Icons.alt_route, title: 'Nothing to show yet'),
          ),
      ];
    }
    Widget empty(String what) => Padding(
      padding: const EdgeInsets.only(top: 30),
      child: EmptyState(
        icon: Icons.inbox_outlined,
        title: query.isNotEmpty ? 'No match' : 'No $what yet',
        action: query.isEmpty && canAdd && proxyTabs[tab]!.add != null ? FilledButton.icon(onPressed: newItem, icon: const Icon(Icons.add), label: Text(proxyTabs[tab]!.add!)) : null,
      ),
    );
    if (hostKinds.contains(tab)) {
      final rows = _hostRows();
      if (rows.isEmpty) return [(c) => empty(proxyTabs[tab]!.label.toLowerCase())];
      return [for (final h in rows) (c) => _hostCard(c, h, '${str(h['kind'])}:${str(h['id'])}')];
    }
    if (tab == 'tunnel') {
      final rows = _tunnelRows();
      if (rows.isEmpty) return [(c) => empty('public hostnames')];
      return [for (final h in rows) (c) => _hostCard(c, h, 'tunnel:${str(h['id'])}')];
    }
    if (tab == 'stream') {
      final rows = _streamRows();
      if (rows.isEmpty) return [(c) => empty('streams')];
      return [for (final s in rows) (c) => _streamCard(c, s)];
    }
    if (tab == 'access') {
      final rows = ctx.accessLists
          .where((a) => _matches('${str(a['name'])} ${asMaps(a['users']).map((u) => str(u['username'])).join(' ')} ${asMaps(a['clients']).map((x) => str(x['address'])).join(' ')}'))
          .toList();
      if (rows.isEmpty) return [(c) => empty('access lists')];
      return [for (final a in rows) (c) => _accessCard(c, a)];
    }
    if (tab == 'certs') {
      final rows = ctx.certificates.where((c) => _matches('${str(c['name'])} ${strs(c['domains']).join(' ')}')).toList();
      if (rows.isEmpty) return [(c) => empty('certificates')];
      return [for (final c in rows) (ctx0) => _certCard(ctx0, c)];
    }
    return [];
  }

  /// The badges under a host's domains: existing file, read-only, Remote Access, tunnel, off.
  List<Widget> _badges(BuildContext context, Map<String, dynamic> h) {
    final nx = Nx.of(context);
    final out = <Widget>[];
    if (h['origin'] == 'external' && str(h['file']).isNotEmpty) {
      out.add(
        Badge0(
          'existing: ${str(h['file'])}${str(h['line']).isNotEmpty ? ':${str(h['line'])}' : ''}',
          color: nx.accent2,
          tooltip: h['editable'] == 'raw' ? 'Found in a config Neximus did not write; edited as text' : 'Found in a config Neximus did not write',
        ),
      );
    }
    if (h['owner'] == 'remote-access') {
      out.add(Badge0('Remote Access', color: nx.warn, tooltip: 'Made by the Remote Access menu: change it there'));
    } else if (truthy(h['readonly'])) {
      out.add(Badge0('read-only', tooltip: str(h['why']).isNotEmpty ? str(h['why']) : (h['engine'] == 'tunnel' ? 'Only http:// and https:// services can be changed here' : 'Shown only')));
    }
    if (h['origin'] == 'external' && h['editable'] == 'raw' && !truthy(h['readonly'])) out.add(const Badge0('text', tooltip: 'Too complex for the form: edited as text'));
    if (truthy(asMap(h['tunnel'])['on']) && h['engine'] != 'tunnel') out.add(Badge0('☁ Tunnel', color: nx.accent, tooltip: str(asMap(h['tunnel'])['hostname'])));
    if (h['enabled'] == false) out.add(const Badge0('off'));
    return out;
  }

  (String, bool) _ssl(Map<String, dynamic> h) {
    final e = str(h['engine']).isEmpty ? engine : str(h['engine']);
    if (e == 'caddy') {
      final tls = str(h['tls']).isNotEmpty ? str(h['tls']) : (str(h['certificate']).isNotEmpty ? 'custom' : 'auto');
      if (tls == 'off') return ('HTTP only', false);
      final text =
          {'auto': 'Automatic', 'internal': 'Internal CA', 'email': 'Automatic', 'dns': 'Cloudflare DNS', 'custom': ctx.certName(str(h['certificate'])), 'files': 'Certificate files'}[tls] ?? tls;
      return ('$text${truthy(h['hsts']) ? ' · HSTS' : ''}', true);
    }
    if (str(h['certificate']).isNotEmpty) return ('${ctx.certName(str(h['certificate']))}${truthy(h['forceSsl']) ? ' · forced' : ''}', true);
    if (truthy(h['ssl'])) {
      final p = str(h['sslCertificate']).split('/');
      return (p.length >= 2 ? p.sublist(p.length - 2).join('/') : 'SSL', true);
    }
    return ('HTTP only', false);
  }

  Widget _selectable(BuildContext context, String key, Map<String, dynamic> item, Widget child, {required VoidCallback open, Widget? trailing}) {
    final selecting = selected.isNotEmpty && bulkTabs.contains(tab);
    final sel = selected.contains(key);
    final nx = Nx.of(context);
    return Card(
      color: sel ? nx.accentSoft : null,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: selecting ? (truthy(item['readonly']) ? null : () => setState(() => sel ? selected.remove(key) : selected.add(key))) : open,
        onLongPress: () => rowActions(key),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 4, 10),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              if (selecting) Checkbox(value: sel, onChanged: truthy(item['readonly']) ? null : (v) => setState(() => v == true ? selected.add(key) : selected.remove(key))),
              Expanded(
                child: Opacity(opacity: item['enabled'] == false ? 0.6 : 1, child: child),
              ),
              ?trailing,
              IconButton(icon: const Icon(Icons.more_vert), tooltip: 'Actions', onPressed: () => rowActions(key)),
            ],
          ),
        ),
      ),
    );
  }

  Widget _switch(String kind, Map<String, dynamic> item) => Switch(value: truthy(item['enabled']), onChanged: (v) => toggle(kind, item, v));

  Widget _hostCard(BuildContext context, Map<String, dynamic> h, String key) {
    final nx = Nx.of(context);
    final kind = key.substring(0, key.indexOf(':'));
    final domains = strs(h['domains']);
    final small = TextStyle(color: nx.text2, fontSize: 13);
    final monoSmall = TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text);
    final lines = <Widget>[];
    String extra(List<String> parts) => parts.where((p) => p.isNotEmpty).join(' · ');
    if (kind == 'tunnel') {
      final target0 = str(h['forwardHost']).isNotEmpty ? '${str(h['scheme'])}://${str(h['forwardHost'])}${str(h['forwardPort']).isNotEmpty ? ':${str(h['forwardPort'])}' : ''}' : str(h['service']);
      lines.add(Text('→ $target0', style: monoSmall, overflow: TextOverflow.ellipsis));
      final opts = extra([
        if (str(h['path']).isNotEmpty) 'path ${str(h['path'])}',
        if (truthy(h['noTLSVerify'])) 'no TLS verify',
        if (str(h['httpHostHeader']).isNotEmpty) 'Host: ${str(h['httpHostHeader'])}',
        if (str(h['originServerName']).isNotEmpty) 'SNI ${str(h['originServerName'])}',
      ]);
      if (opts.isNotEmpty) lines.add(Text(opts, style: small));
    } else {
      if (kind == 'proxy') {
        lines.add(
          Text(str(h['forwardHost']).isNotEmpty ? '→ ${str(h['scheme'])}://${str(h['forwardHost'])}:${str(h['forwardPort'])}' : '→ see the text', style: monoSmall, overflow: TextOverflow.ellipsis),
        );
        final ex = extra([
          if (asList(h['locations']).isNotEmpty) '+${asList(h['locations']).length} locations',
          if (truthy(h['websockets']) && h['engine'] != 'caddy') 'websockets',
          if (h['lua'] != null && asMap(h['lua']).values.any((v) => str(v).isNotEmpty)) 'Lua',
        ]);
        if (ex.isNotEmpty) lines.add(Text(ex, style: small));
        final al = str(h['accessList']);
        final access = al.isEmpty ? 'public' : str(ctx.accessLists.where((a) => str(a['id']) == al || 'npm:${str(a['id'])}' == al).firstOrNull?['name'] ?? '?');
        lines.add(Text('Access: $access', style: small));
      } else if (kind == 'redirect') {
        lines.add(
          Text(
            str(h['redirectTo']).isNotEmpty ? '${str(h['code'])} → ${str(h['redirectTo'])}${truthy(h['preservePath']) ? ' (+path)' : ''}' : 'see the text',
            style: monoSmall,
            overflow: TextOverflow.ellipsis,
          ),
        );
      } else if (kind == 'static') {
        lines.add(Text(str(h['root']).isNotEmpty ? '${str(h['root'])}${str(h['index']).isNotEmpty ? '  ${str(h['index'])}' : ''}' : 'see the text', style: monoSmall, overflow: TextOverflow.ellipsis));
      } else if (kind == 'dead' && str(asMap(h['lua'])['content']).isNotEmpty) {
        lines.add(Text('Lua content', style: small));
      }
      final (ssl, good) = _ssl(h);
      lines.add(
        Row(
          children: [
            Icon(good ? Icons.lock_outline : Icons.lock_open, size: 14, color: good ? nx.good : nx.muted),
            const Gap.h(4),
            Flexible(
              child: Text(
                ssl,
                style: TextStyle(fontSize: 13, color: good ? nx.good : nx.muted),
                overflow: TextOverflow.ellipsis,
              ),
            ),
          ],
        ),
      );
    }
    final badges = _badges(context, h);
    final readonly = truthy(h['readonly']);
    return _selectable(
      context,
      key,
      h,
      Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (domains.isEmpty)
            Text(
              '(any name: the default server)',
              style: TextStyle(color: nx.muted, fontStyle: FontStyle.italic),
            )
          else
            for (final d in domains.take(4))
              Text(
                d,
                style: const TextStyle(fontWeight: FontWeight.w600),
                overflow: TextOverflow.ellipsis,
              ),
          if (domains.length > 4) Text('+${domains.length - 4} more', style: small),
          if (badges.isNotEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 4),
              child: Wrap(spacing: 4, runSpacing: 4, children: badges),
            ),
          const Gap(2),
          ...lines,
        ],
      ),
      open: () => openItem(kind, h),
      trailing: readonly ? null : _switch(kind, h),
    );
  }

  Widget _streamCard(BuildContext context, Map<String, dynamic> s) {
    final nx = Nx.of(context);
    final key = 'stream:${str(s['id'])}';
    final proto = [if (truthy(s['tcp'])) 'TCP', if (truthy(s['udp'])) 'UDP'].join(' + ');
    return _selectable(
      context,
      key,
      s,
      Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text('Port ${str(s['port'])}', style: const TextStyle(fontWeight: FontWeight.w600)),
          Text(
            '→ ${str(s['forwardHost'])}:${str(s['forwardPort'])}',
            style: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text),
          ),
          Text(proto, style: TextStyle(color: nx.text2, fontSize: 13)),
        ],
      ),
      open: () => openItem('stream', s),
      trailing: _switch('stream', s),
    );
  }

  Widget _accessCard(BuildContext context, Map<String, dynamic> a) {
    final nx = Nx.of(context);
    final key = 'access:${str(a['id'])}';
    final used = ctx.hosts
        .where((h) => str(h['accessList']) == str(a['id']) || str(h['accessList']) == 'npm:${str(a['id'])}' || (a['host'] != null && str(h['id']) == str(a['host'])))
        .map((h) => strs(h['domains']).isEmpty ? '' : strs(h['domains']).first)
        .toList();
    final users = asMaps(a['users']).map((u) => str(u['username'])).join(', ');
    final clients = asMaps(a['clients']).map((c) => '${str(c['directive'])} ${str(c['address'])}').join(' · ');
    final small = TextStyle(color: nx.text2, fontSize: 13);
    return _selectable(
      context,
      key,
      a,
      Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            '${str(a['name']).isNotEmpty ? str(a['name']) : (a['host'] != null ? 'basic auth' : '')}${truthy(a['satisfyAny']) ? '  (any of)' : ''}',
            style: const TextStyle(fontWeight: FontWeight.w600),
          ),
          if (a['host'] != null)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 3),
              child: Badge0('existing: in the site block', color: nx.accent2, tooltip: 'The basic_auth of an existing site block'),
            ),
          Text('Users: ${users.isEmpty ? 'none' : users}', style: small),
          Text('IP rules: ${clients.isEmpty ? 'none' : clients}', style: small),
          Text('Used by: ${used.isEmpty ? 'nothing' : used.join(', ')}', style: small),
        ],
      ),
      open: () => openItem('access', a),
    );
  }

  Widget _certCard(BuildContext context, Map<String, dynamic> c) {
    final nx = Nx.of(context);
    final id = str(c['id']);
    final key = 'cert:$id';
    final used = ctx.hosts.where((h) => str(h['certificate']) == id).map((h) => strs(h['domains']).isEmpty ? '' : strs(h['domains']).first).toList();
    final caddyCert = id.startsWith('caddy:');
    final type = caddyCert
        ? 'Caddy (${str(c['provider']).isEmpty ? 'managed' : str(c['provider'])})'
        : c['provider'] == 'letsencrypt'
        ? "Let's Encrypt"
        : 'uploaded';
    final canRenew = c['provider'] == 'letsencrypt' && !caddyCert;
    final small = TextStyle(color: nx.text2, fontSize: 13);
    return _selectable(
      context,
      key,
      c,
      Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(str(c['name']), style: const TextStyle(fontWeight: FontWeight.w600)),
              if (caddyCert)
                const Badge0('read-only', tooltip: 'Managed by Caddy: it renews them itself')
              else if (!truthy(c['managed']))
                const Badge0('external', tooltip: 'Not made by Neximus: it can be used, but Neximus does not delete it'),
            ],
          ),
          for (final d in strs(c['domains']).take(4)) Text(d, style: small, overflow: TextOverflow.ellipsis),
          Wrap(
            spacing: 10,
            children: [
              Text('$type${truthy(c['dns']) ? ' (DNS)' : ''}', style: small),
              expiryText(context, c['expires']),
            ],
          ),
          Text('Used by: ${used.isEmpty ? 'nothing' : used.join(', ')}', style: small),
          if (canRenew)
            Align(
              alignment: Alignment.centerLeft,
              child: TextButton.icon(
                onPressed: () => startJob('${host.base}/proxy/certificates/${Uri.encodeComponent(id)}/renew'),
                icon: const Icon(Icons.autorenew, size: 18),
                label: const Text('Renew now'),
              ),
            ),
        ],
      ),
      open: () => rowActions(key),
    );
  }

  Widget _logView(BuildContext context) {
    final pad = pagePadding(context);
    if (!ready) {
      return const Padding(
        padding: EdgeInsets.only(top: 40),
        child: EmptyState(icon: Icons.article_outlined, title: 'Finish the Setup tab first'),
      );
    }
    final native = isNginx || mode == 'native';
    final name = engineLabel[engine] ?? 'nginx';
    final opts = native
        ? <(String, String)>[
            ('error', '$name error.log'),
            ('access', '$name access.log'),
            ('test', '${testCmd[engine] ?? 'nginx -t'} and status'),
            ('certbot', 'certbot log'),
            for (final h in ctx.hosts.where((h) => h['origin'] != 'external')) ('host:${str(h['id'])}', 'host ${strs(h['domains']).isEmpty ? str(h['id']) : strs(h['domains']).first}'),
          ]
        : <(String, String)>[('npm', 'Nginx Proxy Manager container')];
    if (!opts.any((o) => o.$1 == logWhich)) logWhich = opts.first.$1;
    return Padding(
      padding: EdgeInsets.fromLTRB(pad, 0, pad, 0),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Wrap(
            spacing: 10,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.end,
            children: [
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 320),
                child: Pick<String>('Log', logWhich, opts, (v) {
                  logWhich = v;
                  loadLog();
                }),
              ),
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 160),
                child: Pick<int>('Lines', logLines, const [(100, '100 lines'), (200, '200 lines'), (500, '500 lines'), (2000, '2000 lines')], (v) {
                  logLines = v;
                  Prefs.setNumber('proxy.logLines', v);
                  loadLog();
                }),
              ),
              Padding(
                padding: const EdgeInsets.only(bottom: 12),
                child: IconButton.filledTonal(onPressed: loadLog, icon: const Icon(Icons.refresh), tooltip: 'Refresh'),
              ),
            ],
          ),
          LogView(text: logText.isEmpty ? 'Loading…' : logText, maxHeight: MediaQuery.sizeOf(context).height * 0.65),
        ],
      ),
    );
  }
}
