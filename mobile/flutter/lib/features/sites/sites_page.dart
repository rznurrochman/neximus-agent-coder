// The Sites menu (web/js/sites.js; Nginx Manager): static and PHP websites on the Linux machine picked in the
// Services / Cron Jobs / Firewall / Proxy / Sites menus (same connection), on the Proxy menu's nginx. Deploys make
// releases with an atomic switch and one-tap rollback. API: src/server/api_system/netops.rs (/api/linux/:host/sites).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/native.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import '../proxy/common.dart';
import 'sites_forms.dart';

const presetColors = {'static': Color(0xFF22D3EE), 'spa': Color(0xFFA78BFA), 'php': Color(0xFF818CF8), 'laravel': Color(0xFFF87171), 'wordpress': Color(0xFF38BDF8)};

/// A release name (20261201-140312...) as a local time; '' for the placeholder release.
String releaseTime(String r) {
  final m = RegExp(r'^(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})').firstMatch(r);
  if (m == null || r.startsWith('00000000')) return '';
  final d = DateTime.utc(int.parse(m[1]!), int.parse(m[2]!), int.parse(m[3]!), int.parse(m[4]!), int.parse(m[5]!), int.parse(m[6]!));
  return when(d.millisecondsSinceEpoch);
}

class SitesPage extends StatefulWidget {
  const SitesPage({super.key});

  @override
  State<SitesPage> createState() => _SitesPageState();
}

class _SitesPageState extends State<SitesPage> {
  final host = LinuxHost(AppState.instance, prefKey: 'sites.host');
  final _view = GlobalKey<SitesViewState>();

  @override
  void dispose() {
    host.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: 'Sites',
      actions: [PageAction(Icons.refresh, 'Refresh', () => _view.currentState?.refresh(fresh: true), primary: true)],
      body: LinuxGate(
        host: host,
        child: (_) => SitesView(key: _view, host: host),
      ),
    );
  }
}

class SitesView extends StatefulWidget {
  const SitesView({super.key, required this.host});
  final LinuxHost host;
  @override
  State<SitesView> createState() => SitesViewState();
}

class SitesViewState extends State<SitesView> {
  Map<String, dynamic>? overview, data;
  bool loading = false;
  String error = '';
  String tab = Prefs.str('sites.tab') ?? 'sites';
  String query = '';
  final jobs = Jobs();
  String logSite = '', logWhich = 'error';
  int logLines = Prefs.number('sites.logLines') ?? 200;
  String logText = '';
  bool logLive = false;
  Timer? _live;

  LinuxHost get host => widget.host;
  bool get ready => truthy(asMap(asMap(overview?['server'])['nginx'])['ready']);
  List<Map<String, dynamic>> get sites => asMaps(data?['sites']);
  SitesCtx get ctx => SitesCtx(host: host, overview: overview ?? {}, data: data ?? {});

  @override
  void initState() {
    super.initState();
    jobs.addListener(_redraw);
    refresh();
  }

  @override
  void dispose() {
    _live?.cancel();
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
    try {
      overview = asMap(await req('GET', '${host.base}/sites', query: fresh ? {'fresh': '1'} : null));
      error = '';
      data = ready ? asMap(await req('GET', '${host.base}/sites/list')) : null;
      if (!ready && tab != 'setup') tab = 'setup';
    } catch (e) {
      error = '$e';
    } finally {
      if (mounted) setState(() => loading = false);
    }
    if (tab == 'log') loadLog();
  }

  Future<void> loadLog() async {
    final list = sites;
    if (list.isEmpty) return;
    if (!list.any((s) => str(s['id']) == logSite)) logSite = str(list.first['id']);
    try {
      final r = asMap(await req('GET', '${host.base}/sites/${Uri.encodeComponent(logSite)}/log', query: {'which': logWhich, 'lines': '$logLines'}));
      logText = str(r['text']).isEmpty ? '(empty)' : str(r['text']);
    } catch (e) {
      logText = '$e';
    }
    _redraw();
  }

  void _setLive(bool on) {
    logLive = on;
    _live?.cancel();
    if (on) {
      _live = Timer.periodic(const Duration(seconds: 3), (_) {
        if (mounted && tab == 'log' && AppState.instance.foreground && TickerMode.valuesOf(context).enabled && host.connected) loadLog();
      });
    }
    setState(() {});
  }

  void setTab(String t) {
    setState(() {
      tab = t;
      query = '';
    });
    Prefs.setStr('sites.tab', t);
    if (t == 'log') loadLog();
  }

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

  /// Follows a job (deploys show their output live).
  Future<void> follow(Map<String, dynamic> res, {bool live = false}) async {
    if (!mounted) return;
    final job = asMap(res['job']);
    final f = jobs.follow(context, job, (id) => '/api/sites/jobs/$id', live: live);
    refresh();
    await f;
    await refresh(fresh: true);
  }

  Future<void> install(String what, {String version = ''}) async {
    final installs = asMap(overview?['installs']);
    final cmd = what == 'php'
        ? str(asMap(installs['php'])[version])
        : what == 'db'
        ? str(installs['db'])
        : str(installs['composer']);
    if (!await confirmRun(
      context,
      what == 'php'
          ? 'Install PHP $version'
          : what == 'db'
          ? 'Install MariaDB'
          : 'Install composer',
      cmd,
    )) {
      return;
    }
    try {
      final r = asMap(await req('POST', '${host.base}/sites/install/$what', body: {'version': version}));
      await follow(r);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> setup() async {
    final ok = await confirm(
      context,
      'Set up Neximus in nginx',
      message:
          'Neximus adds one include line and its own folder /etc/nginx/neximus to nginx (the same setup as the Proxy menu). Nothing else in your nginx config changes; nginx -t checks it before nginx reloads.',
      ok: 'Set up',
    );
    if (ok) await act(() => req('POST', '${host.base}/sites/setup'));
  }

  Map<String, dynamic>? findSite(String id) => sites.where((s) => str(s['id']) == id).firstOrNull;

  Future<void> openSite([Map<String, dynamic>? site]) async {
    final agents = await loadAgents(host.api);
    if (!mounted) return;
    final r = await openForm<String>(context, SiteForm(ctx: ctx, site: site, agents: agents));
    if (r != null && mounted) {
      toast(context, r);
      await refresh();
    }
  }

  Future<void> openDeploy(Map<String, dynamic> site) async {
    final agents = await loadAgents(host.api);
    if (!mounted) return;
    final r = await openForm<Map<String, dynamic>>(context, DeployForm(ctx: ctx, site: site, agents: agents));
    if (r != null && mounted) await follow(r, live: true);
  }

  Future<void> openReleases(Map<String, dynamic> site) async {
    final r = await openForm<String>(context, ReleasesPage(ctx: ctx, site: site));
    if (r != null && mounted) {
      toast(context, r);
      await refresh(fresh: true);
    }
  }

  Future<void> openDatabase(Map<String, dynamic> site) async {
    final changed = await openForm<bool>(context, DatabasePage(ctx: ctx, site: site));
    if (changed != true || !mounted) return;
    await refresh();
    final next = findSite(str(site['id']));
    if (next != null && mounted) await openDatabase(next);
  }

  void openLog(String id) {
    logSite = id;
    setTab('log');
  }

  Future<void> showDeployKey(Map<String, dynamic> site) async {
    try {
      final r = asMap(await req('POST', '${host.base}/sites/${Uri.encodeComponent(str(site['id']))}/deploy-key'));
      final key = str(r['key']);
      if (!mounted) return;
      final b = await showTextDialog(
        context,
        'Deploy key of ${str(site['name'])}',
        message:
            'Add this public key to the repository as a read-only deploy key (GitHub: Settings › Deploy keys; GitLab: Settings › Repository › Deploy keys). The private key stays on the server, readable only by nx-${str(site['name'])}.',
        text: key,
        buttons: [('copy', 'Copy', false)],
      );
      if (b == 'copy' && mounted) copyText(context, key);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> confirmDelete(Map<String, dynamic> site) async {
    final db = site['database'] == null ? null : asMap(site['database']);
    var files = false, database = false;
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setD) => AlertDialog(
          title: Text('Delete ${str(site['name'])}?'),
          scrollable: true,
          content: SizedBox(
            width: 460,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('nginx stops serving ${strs(site['domains']).join(', ')} and its PHP pool is removed.'),
                CheckboxListTile(
                  contentPadding: EdgeInsets.zero,
                  value: files,
                  onChanged: (v) => setD(() => files = v == true),
                  title: Text('Also delete /var/www/${str(site['name'])} (every release and the shared files) and the user nx-${str(site['name'])}'),
                ),
                if (db != null)
                  CheckboxListTile(
                    contentPadding: EdgeInsets.zero,
                    value: database,
                    onChanged: (v) => setD(() => database = v == true),
                    title: Text('Also drop the database ${str(db['name'])} and its user'),
                  ),
                Text('Without the boxes ticked, the files${db != null ? ' and the database' : ''} stay on the server.', style: TextStyle(color: Nx.of(ctx).muted, fontSize: 13)),
              ],
            ),
          ),
          actions: [
            TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
            FilledButton(
              style: FilledButton.styleFrom(backgroundColor: Nx.of(ctx).bad),
              onPressed: () => Navigator.pop(ctx, true),
              child: const Text('Delete'),
            ),
          ],
        ),
      ),
    );
    if (ok != true) return;
    await act(() => req('DELETE', '${host.base}/sites/${Uri.encodeComponent(str(site['id']))}', query: {'files': files ? '1' : '0', 'database': database ? '1' : '0'}));
  }

  void more(Map<String, dynamic> site) {
    final rt = asMap(site['runtime']);
    final maint = truthy(rt['maintenance']);
    final id = Uri.encodeComponent(str(site['id']));
    final folder = '/var/www/${str(site['name'])}';
    showActions(
      context,
      title: str(site['name']),
      actions: [
        PageAction(Icons.rocket_launch_outlined, 'Deploy', truthy(site['deploying']) ? null : () => openDeploy(site)),
        PageAction(Icons.history, 'Releases', () => openReleases(site)),
        PageAction(Icons.edit_outlined, 'Edit', () => openSite(site)),
        PageAction(
          maint ? Icons.play_circle_outline : Icons.construction,
          maint ? 'Maintenance off (back online)' : 'Maintenance on (503 page)',
          () => act(() => req('POST', '${host.base}/sites/$id/maintenance', body: {'on': !maint})),
        ),
        PageAction(Icons.folder_open, 'Open the folder in Files', () {
          if ((host.id ?? 'local') == 'local') return Shell.open(context, 'files', target: folder);
          // (Files shows the server's own folders: the site of an SSH server is reached there by its path)
          copyText(context, folder);
          toast(context, 'Path copied: $folder');
          Shell.open(context, 'files');
        }),
        PageAction(Icons.article_outlined, 'Logs', () => openLog(str(site['id']))),
        PageAction(Icons.storage, site['database'] != null ? 'Database' : 'Create a database', () => openDatabase(site)),
        if (site['source'] == 'git' || str(site['repo']).isNotEmpty) PageAction(Icons.key, 'Deploy key', () => showDeployKey(site)),
        if (strs(site['domains']).isNotEmpty)
          PageAction(Icons.open_in_new, 'Open ${strs(site['domains']).first}', () => Native.openUrl('${str(site['certificate']).isNotEmpty ? 'https' : 'http'}://${strs(site['domains']).first}')),
        if (strs(site['domains']).isNotEmpty) PageAction(Icons.content_copy, 'Copy the domains', () => copyText(context, strs(site['domains']).join(' '))),
        PageAction(Icons.delete_outline, 'Delete', () => confirmDelete(site), primary: true),
      ],
    );
  }

  // ---------------------------------------------------------------- view

  @override
  Widget build(BuildContext context) {
    final rows = _rows();
    final headers = _headers(context);
    return Scaffold(
      backgroundColor: Colors.transparent,
      floatingActionButton: ready && tab == 'sites' ? FloatingActionButton.extended(onPressed: () => openSite(), icon: const Icon(Icons.add), label: const Text('Site')) : null,
      body: RefreshIndicator(
        onRefresh: () => refresh(fresh: true),
        child: ListView.builder(
          padding: const EdgeInsets.only(bottom: 96),
          itemCount: headers.length + rows.length,
          itemBuilder: (context, i) => Align(
            alignment: Alignment.topCenter,
            child: ConstrainedBox(constraints: const BoxConstraints(maxWidth: 1100), child: i < headers.length ? headers[i] : rows[i - headers.length](context)),
          ),
        ),
      ),
    );
  }

  List<Widget> _headers(BuildContext context) {
    final nx = Nx.of(context);
    final pad = pagePadding(context);
    final out = <Widget>[];
    final notes = <Widget>[];
    if (loading) {
      notes.add(
        Row(
          children: [
            const SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2)),
            const Gap.h(8),
            Text('Reading the server…', style: TextStyle(color: nx.text2)),
          ],
        ),
      );
    }
    if (error.isNotEmpty) notes.add(Text(error, style: TextStyle(color: nx.bad)));
    for (final j in jobs.running.values) {
      notes.add(
        Row(
          children: [
            Expanded(
              child: Text('⏳ ${str(j['title'])}: running for ${duration(j['startedAt'])}…', style: TextStyle(color: nx.text2, fontSize: 13)),
            ),
            TextButton(onPressed: () => jobs.show(context, str(j['id'])), child: const Text('Show')),
          ],
        ),
      );
    }
    if (ready && tab == 'sites' && error.isEmpty) {
      notes.add(
        Text(
          'Sites share nginx, certificates and access lists with the Proxy menu; a domain can be served by one of them only. Every nginx change is tested with nginx -t first.',
          style: TextStyle(color: nx.muted, fontSize: 13),
        ),
      );
    }
    if (notes.isNotEmpty) out.add(Section(children: notes));
    final count = sites.length;
    out.add(
      SizedBox(
        height: 52,
        child: ListView(
          scrollDirection: Axis.horizontal,
          padding: EdgeInsets.symmetric(horizontal: pad, vertical: 8),
          children: [
            for (final t in const [('sites', 'Sites'), ('log', 'Log'), ('setup', 'Setup')])
              Padding(
                padding: const EdgeInsets.only(right: 6),
                child: ChoiceChip(
                  label: Text('${t.$2}${t.$1 == 'sites' && ready && count > 0 ? '  $count' : ''}'),
                  selected: tab == t.$1,
                  onSelected: !ready && t.$1 != 'setup' ? null : (_) => setTab(t.$1),
                ),
              ),
          ],
        ),
      ),
    );
    if (tab == 'sites' && data != null) {
      out.add(
        Padding(
          padding: EdgeInsets.fromLTRB(pad, 0, pad, 8),
          child: SearchField(onChanged: (v) => setState(() => query = v), hint: 'Search sites'),
        ),
      );
    }
    return out;
  }

  List<WidgetBuilder> _rows() {
    if (tab == 'setup') return [(c) => _setup(c)];
    if (tab == 'log') return [(c) => _log(c)];
    if (data == null) {
      return [
        if (!loading)
          (c) => const Padding(
            padding: EdgeInsets.only(top: 40),
            child: EmptyState(icon: Icons.public, title: 'Nothing to show yet'),
          ),
      ];
    }
    final q = query.trim().toLowerCase();
    final rows = sites.where((s) => q.isEmpty || '${str(s['name'])} ${strs(s['domains']).join(' ')} ${str(s['preset'])} ${str(asMap(s['php'])['version'])}'.toLowerCase().contains(q)).toList();
    if (rows.isEmpty) {
      return [
        (c) => Padding(
          padding: const EdgeInsets.only(top: 30),
          child: q.isNotEmpty
              ? const EmptyState(icon: Icons.search_off, title: 'No match')
              : EmptyState(
                  icon: Icons.public,
                  title: 'No sites yet',
                  message:
                      'A site is a folder in /var/www served by nginx: static files, a single-page app, PHP, Laravel or WordPress. Deploy from a folder on the Neximus machine (an agent\'s project), from git, or from a ZIP.',
                  action: FilledButton.icon(onPressed: () => openSite(), icon: const Icon(Icons.add), label: const Text('Site')),
                ),
        ),
      ];
    }
    return [for (final s in rows) (c) => _siteCard(c, s)];
  }

  String _certName(String id) {
    if (id.isEmpty) return '';
    final c = asMaps(data?['certificates']).where((x) => x['id'] == id).firstOrNull;
    return c != null ? str(c['name']) : id.replaceFirst(RegExp(r'^(le|custom):'), '');
  }

  Widget _siteCard(BuildContext context, Map<String, dynamic> s) {
    final nx = Nx.of(context);
    final rt = s['runtime'] == null ? null : asMap(s['runtime']);
    final color = presetColors[str(s['preset'])] ?? nx.muted;
    final presetLabel = str(asMap(asMap(overview?['presets'])[str(s['preset'])])['label']);
    final current = str(rt?['current']);
    final releases = asList(rt?['releases']).length;
    final live = rt == null || !truthy(rt['present'])
        ? 'not on the server yet'
        : current.isNotEmpty && !current.startsWith('00000000')
        ? '${releaseTime(current)} · $releases release${releases == 1 ? '' : 's'}'
        : 'nothing deployed yet';
    final ssl = str(s['certificate']).isNotEmpty ? '${_certName(str(s['certificate']))}${truthy(s['forceSsl']) ? ' · forced' : ''}' : 'HTTP only';
    final small = TextStyle(color: nx.text2, fontSize: 13);
    final deploying = truthy(s['deploying']);
    return Card(
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: () => openSite(s),
        onLongPress: () => more(s),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 6, 6),
          child: Opacity(
            opacity: truthy(s['enabled']) ? 1 : 0.6,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Container(
                      width: 4,
                      height: 40,
                      margin: const EdgeInsets.only(right: 10, top: 2),
                      decoration: BoxDecoration(color: truthy(s['enabled']) ? color : nx.muted, borderRadius: BorderRadius.circular(2)),
                    ),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(str(s['name']), style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15)),
                          const Gap(3),
                          Wrap(
                            spacing: 6,
                            runSpacing: 4,
                            children: [
                              Badge0(presetLabel.isEmpty ? str(s['preset']) : presetLabel, color: color),
                              if (s['php'] != null) Badge0('PHP ${str(asMap(s['php'])['version'])}'),
                              if (truthy(rt?['maintenance'])) Badge0('maintenance', color: nx.warn, tooltip: 'Visitors see the maintenance page (503)'),
                              if (deploying) Badge0('deploying…', color: nx.accent2),
                            ],
                          ),
                        ],
                      ),
                    ),
                    Switch(
                      value: truthy(s['enabled']),
                      onChanged: (v) => act(() => req('POST', '${host.base}/sites/${Uri.encodeComponent(str(s['id']))}/enabled', body: {'enabled': v}), v ? 'Switched on.' : 'Switched off.'),
                    ),
                  ],
                ),
                const Gap(6),
                for (final d in strs(s['domains']).take(4))
                  Text(
                    d,
                    style: TextStyle(color: nx.accent2, fontSize: 13.5),
                    overflow: TextOverflow.ellipsis,
                  ),
                Text('Live: $live', style: small),
                Row(
                  children: [
                    Icon(str(s['certificate']).isNotEmpty ? Icons.lock_outline : Icons.lock_open, size: 14, color: str(s['certificate']).isNotEmpty ? nx.good : nx.muted),
                    const Gap.h(4),
                    Flexible(
                      child: Text(
                        ssl,
                        style: TextStyle(fontSize: 13, color: str(s['certificate']).isNotEmpty ? nx.good : nx.muted),
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                  ],
                ),
                const Gap(4),
                Wrap(
                  spacing: 4,
                  runSpacing: 0,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    FilledButton.tonalIcon(onPressed: deploying ? null : () => openDeploy(s), icon: const Icon(Icons.rocket_launch_outlined, size: 18), label: const Text('Deploy')),
                    TextButton(onPressed: () => openReleases(s), child: const Text('Releases')),
                    TextButton(onPressed: () => openSite(s), child: const Text('Edit')),
                    IconButton(onPressed: () => more(s), icon: const Icon(Icons.more_horiz), tooltip: 'More: maintenance, files, logs, database, delete'),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _setup(BuildContext context) {
    final nx = Nx.of(context);
    final o = overview;
    if (o == null) {
      return loading
          ? const SizedBox.shrink()
          : Padding(
              padding: const EdgeInsets.only(top: 40),
              child: EmptyState(icon: Icons.error_outline, title: error.isNotEmpty ? error : 'Could not read the server.'),
            );
    }
    final server = asMap(o['server']);
    final n = asMap(server['nginx']);
    final php = asMap(o['php']);
    final fpm = asMaps(php['fpm']);
    final db = asMap(php['db']);
    final installsPhp = asMap(asMap(o['installs'])['php']);
    final installed = fpm.map((f) => str(f['version'])).toSet();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Section(
          title: 'nginx (shared with the Proxy menu)',
          children: [
            if (asMap(server['docker'])['npm'] == 'running')
              const Hint('The Nginx Proxy Manager container runs on this server and holds ports 80 and 443: sites need the native nginx. Use one or the other.', bad: true),
            CheckLine(
              truthy(n['installed']),
              'nginx',
              truthy(n['installed'])
                  ? '${str(n['version'])} · ${truthy(n['running']) ? 'running' : 'not running'} · runs as ${str(php['nginxUser'])}'
                  : "not installed: install it in the Proxy menu's Setup tab",
              action: truthy(n['installed']) ? null : OutlinedButton(onPressed: () => Shell.open(context, 'proxy'), child: const Text('Open Proxy setup')),
            ),
            CheckLine(
              truthy(n['ready']),
              'Neximus in nginx',
              truthy(n['ready']) ? 'Sites live in /etc/nginx/neximus/http/site-*.conf; their files in /var/www/<name>' : 'not set up yet',
              action: truthy(n['installed']) && !truthy(n['ready']) ? FilledButton(onPressed: setup, child: const Text('Set up')) : null,
            ),
            CheckLine(truthy(php['brotli']) ? true : 'warn', 'Brotli module', truthy(php['brotli']) ? 'available: sites can switch brotli on' : 'not found: sites use gzip'),
          ],
        ),
        Section(
          title: 'PHP',
          children: [
            const Hint("Each PHP site gets its own PHP-FPM pool running as its own system user (nx-<name>), so one site cannot read another's files."),
            for (final v in strs(o['versions']))
              () {
                final f = fpm.where((x) => str(x['version']) == v).firstOrNull;
                return CheckLine(
                  f != null,
                  'PHP $v (FPM)',
                  f != null ? '${str(f['bin'])} · pools in ${str(f['poolDir'])} · service ${str(f['service'])}' : 'not installed',
                  action: f != null
                      ? null
                      : str(installsPhp[v]).isNotEmpty
                      ? OutlinedButton(
                          onPressed: () => install('php', version: v),
                          child: Text('Install PHP $v'),
                        )
                      : Text('install by hand', style: TextStyle(color: nx.muted, fontSize: 13)),
                );
              }(),
            CheckLine(
              str(php['composer']).isNotEmpty ? true : (installed.isNotEmpty ? false : 'warn'),
              'composer',
              str(php['composer']).isNotEmpty ? str(php['composer']) : 'not installed: Laravel and other composer projects need it',
              action: str(php['composer']).isEmpty && installed.isNotEmpty ? OutlinedButton(onPressed: () => install('composer'), child: const Text('Install composer')) : null,
            ),
          ],
        ),
        Section(
          title: 'Deploy tools & database',
          children: [
            CheckLine(truthy(php['git']) ? true : 'warn', 'git', truthy(php['git']) ? 'installed: sites can deploy from a repository' : 'not installed: only needed for git deploys'),
            CheckLine(truthy(php['unzip']) ? true : 'warn', 'unzip', truthy(php['unzip']) ? 'installed' : 'not installed: only needed to deploy a .zip (a .tar.gz works without it)'),
            CheckLine(
              truthy(db['installed']) ? (truthy(db['rootAccess']) ? true : 'warn') : false,
              'MariaDB / MySQL',
              truthy(db['installed'])
                  ? '${str(db['version'])}${truthy(db['rootAccess']) ? ' · Neximus can create databases' : ' · root needs a password here, so Neximus cannot create databases'}'
                  : 'not installed',
              action: !truthy(db['installed']) && str(asMap(o['installs'])['db']).isNotEmpty ? OutlinedButton(onPressed: () => install('db'), child: const Text('Install MariaDB')) : null,
            ),
          ],
        ),
        Section(
          title: 'Certificates',
          children: [
            const Hint("Let's Encrypt and uploaded certificates are made in the Proxy menu › Certificates; every site can use them."),
            Align(
              alignment: Alignment.centerLeft,
              child: OutlinedButton(onPressed: () => Shell.open(context, 'proxy'), child: const Text('Open the Proxy menu')),
            ),
          ],
        ),
      ],
    );
  }

  Widget _log(BuildContext context) {
    final pad = pagePadding(context);
    final list = sites;
    if (list.isEmpty) {
      return const Padding(
        padding: EdgeInsets.only(top: 40),
        child: EmptyState(icon: Icons.article_outlined, title: 'No sites yet'),
      );
    }
    if (!list.any((s) => str(s['id']) == logSite)) logSite = str(list.first['id']);
    return Padding(
      padding: EdgeInsets.symmetric(horizontal: pad),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Wrap(
            spacing: 10,
            runSpacing: 0,
            crossAxisAlignment: WrapCrossAlignment.end,
            children: [
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 260),
                child: Pick<String>('Site', logSite, [for (final s in list) (str(s['id']), str(s['name']))], (v) {
                  logSite = v;
                  loadLog();
                }),
              ),
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 200),
                child: Pick<String>('Log', logWhich, const [('error', 'nginx errors'), ('access', 'nginx requests'), ('php', 'PHP errors'), ('deploy', 'deploys')], (v) {
                  logWhich = v;
                  loadLog();
                }),
              ),
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 150),
                child: Pick<int>('Lines', logLines, const [(100, '100 lines'), (200, '200 lines'), (500, '500 lines'), (2000, '2000 lines')], (v) {
                  logLines = v;
                  Prefs.setNumber('sites.logLines', v);
                  loadLog();
                }),
              ),
              Padding(
                padding: const EdgeInsets.only(bottom: 12),
                child: IconButton.filledTonal(onPressed: loadLog, icon: const Icon(Icons.refresh), tooltip: 'Refresh'),
              ),
              Padding(
                padding: const EdgeInsets.only(bottom: 12),
                child: FilterChip(label: const Text('Live'), selected: logLive, onSelected: _setLive),
              ),
            ],
          ),
          LogView(text: logText.isEmpty ? 'Loading…' : logText, maxHeight: MediaQuery.sizeOf(context).height * 0.65),
        ],
      ),
    );
  }
}
