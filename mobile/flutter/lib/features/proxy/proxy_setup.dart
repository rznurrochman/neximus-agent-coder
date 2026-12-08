// The Proxy menu's Setup tab (what detection found, the engine's checks and installs, certificates, Nginx Proxy
// Manager) and the Cloudflare Tunnel card of the Public hostnames tab (web/js/proxy.js setupHtml / tunnelCardHtml).
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'common.dart';
import 'proxy_model.dart';
import 'proxy_page.dart';

class ProxySetup extends StatefulWidget {
  const ProxySetup({super.key, required this.view});
  final ProxyViewState view;
  @override
  State<ProxySetup> createState() => _ProxySetupState();
}

class _ProxySetupState extends State<ProxySetup> {
  late final _email = TextEditingController(text: str(_settings['email']));
  final _token = TextEditingController();
  late final _ports = TextEditingController(text: strs(_settings['npmPorts']).join(', '));
  late final _connectEmail = TextEditingController(text: str(_settings['npmEmail']));
  final _connectPassword = TextEditingController();
  String? _connectError;
  bool _connecting = false;

  ProxyViewState get v => widget.view;
  Map<String, dynamic> get _settings => asMap(v.overview?['settings']);

  @override
  void dispose() {
    for (final c in [_email, _token, _ports, _connectEmail, _connectPassword]) {
      c.dispose();
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final o = v.overview;
    final pad = pagePadding(context);
    if (o == null) {
      if (v.loading) return const SizedBox.shrink();
      return Padding(
        padding: const EdgeInsets.only(top: 40),
        child: EmptyState(icon: Icons.error_outline, title: v.error.isNotEmpty ? v.error : 'Could not read the server.'),
      );
    }
    final s = asMap(o['server']);
    final e = v.engine;
    final installsOk = asMap(s['installs']);
    Widget install(String what, String label) =>
        str(installsOk[what]).isNotEmpty ? OutlinedButton(onPressed: () => v.installTool(what), child: Text(label)) : Text('install it by hand', style: TextStyle(color: nx.muted, fontSize: 13));
    final sections = <Widget>[];
    if (v.foreignNpm && !v.ready) sections.add(_npmConnect(context));
    sections.add(_found(context));

    if (v.isNginx || (e.isEmpty && v.mode == 'native')) {
      final n = asMap(s['nginx']);
      final certbot = asMap(s['certbot']);
      final name = engineLabel[e] ?? 'Nginx';
      final dir = '${(str(n['conf']).isEmpty ? '/etc/nginx/nginx.conf' : str(n['conf'])).replaceFirst(RegExp(r'/[^/]*$'), '')}/neximus';
      final test = testCmd[e] ?? 'nginx -t';
      final installed = truthy(n['installed']);
      final sm = n['streamModule'];
      sections.add(
        Section(
          title: '$name${v.ctx.inContainer ? ' (in ${placeText(v.target)})' : ''}',
          children: [
            CheckLine(
              installed,
              name,
              installed ? '${str(n['version'])} · ${truthy(n['running']) ? 'running' : 'not running'} · ${str(n['conf'])}' : 'not installed',
              action: installed || e == 'openresty' ? null : install('nginx', 'Install nginx'),
            ),
            CheckLine(
              truthy(n['ready']),
              'Neximus in $name',
              truthy(n['ready'])
                  ? 'include line in ${str(n['includeFile'])}; Neximus files in $dir'
                  : str(n['includeDir']).isNotEmpty
                  ? 'adds ${str(n['includeDir'])}/neximus.conf (one include line) and the snippets in $dir. Existing server blocks show without it.'
                  : 'no conf.d / http.d / sites-enabled include found in the main config',
              action: installed
                  ? (truthy(n['ready']) ? OutlinedButton(onPressed: v.setupNeximus, child: const Text('Set up again')) : FilledButton(onPressed: v.setupNeximus, child: const Text('Set up')))
                  : null,
            ),
            CheckLine(
              truthy(certbot['installed']),
              'certbot',
              truthy(certbot['installed']) ? str(certbot['version']) : "not installed: needed for Let's Encrypt certificates",
              action: truthy(certbot['installed']) ? null : install('certbot', 'Install certbot'),
            ),
            CheckLine(
              truthy(certbot['cloudflare']),
              'Cloudflare DNS plugin',
              truthy(certbot['cloudflare']) ? 'installed: wildcard certificates and servers without port 80 work' : 'for the DNS challenge (wildcards)',
              action: truthy(certbot['cloudflare']) || !truthy(certbot['installed']) ? null : install('cloudflare', 'Install plugin'),
            ),
            if (truthy(certbot['installed']))
              CheckLine(
                str(certbot['renew']).isNotEmpty ? true : 'warn',
                'Automatic renewal',
                str(certbot['renew']).isNotEmpty ? str(certbot['renew']) : 'no certbot timer or cron job found',
                action: str(certbot['renew']).isNotEmpty ? null : install('renew', 'Add cron job'),
              ),
            CheckLine(
              truthy(sm) || sm == 'dynamic' ? true : 'warn',
              'Stream module (TCP/UDP)',
              sm == 'dynamic'
                  ? 'dynamic module'
                  : truthy(sm)
                  ? 'available'
                  : 'not found in this $name',
              action: truthy(sm) || sm == 'dynamic' || !installed || e == 'openresty' ? null : install('stream', 'Install module'),
            ),
            if (truthy(n['ready']))
              CheckLine(
                truthy(n['streamsEnabled'])
                    ? true
                    : truthy(n['otherStreamBlock'])
                    ? 'warn'
                    : false,
                'Streams',
                truthy(n['streamsEnabled'])
                    ? 'on: $dir/stream/*.conf is included in a stream { } block'
                    : truthy(n['otherStreamBlock'])
                    ? 'the main config has its own stream { } block: add the include line inside it by hand'
                    : 'off',
                action: truthy(n['streamsEnabled']) ? null : OutlinedButton(onPressed: v.setupStreams, child: const Text('Switch on')),
              ),
            Hint('Every change runs $test before a reload.'),
          ],
        ),
      );
    }
    if (e == 'caddy') sections.add(_caddy(context));
    if (e == 'tunnel') {
      sections.add(
        Section(
          title: 'Cloudflare Tunnel',
          children: [
            const Hint('The tunnel, its token and its public hostnames are in the Public hostnames tab.'),
            Align(
              alignment: Alignment.centerLeft,
              child: OutlinedButton(onPressed: () => v.setTab('tunnel'), child: const Text('Open Public hostnames')),
            ),
          ],
        ),
      );
    }
    if (e == 'npm' && !v.foreignNpm) {
      final d = asMap(s['docker']);
      final npm = asMap(o['npm']);
      final loggedIn = truthy(_settings['npmLoggedIn']);
      sections.add(
        Section(
          title: 'Nginx Proxy Manager',
          children: [
            CheckLine(truthy(d['installed']), 'Docker', truthy(d['installed']) ? 'installed' : 'not installed', action: truthy(d['installed']) ? null : install('docker', 'Install Docker')),
            CheckLine(
              d['npm'] == 'running' ? true : (str(d['npm']).isNotEmpty ? 'warn' : false),
              'Container $npmContainer',
              str(d['npm']).isNotEmpty ? '${str(d['npm'])}${strs(d['npmPorts']).isNotEmpty ? ' · ${strs(d['npmPorts']).join(' ')}' : ''}' : 'not deployed',
              action: truthy(d['installed'])
                  ? (str(d['npm']).isNotEmpty ? OutlinedButton(onPressed: v.npmDeploy, child: const Text('Re-deploy')) : FilledButton(onPressed: v.npmDeploy, child: const Text('Deploy')))
                  : null,
            ),
            if (d['npm'] == 'running')
              CheckLine(
                truthy(npm['reachable']) && loggedIn ? true : 'warn',
                'Login',
                npm['reachable'] == false
                    ? 'not reachable yet: ${str(npm['error'])}'
                    : loggedIn
                    ? 'as ${str(_settings['npmEmail'])}${str(npm['version']).isNotEmpty ? ' · NPM ${str(npm['version'])}' : ''}'
                    : 'not logged in',
                action: loggedIn
                    ? OutlinedButton(onPressed: () => v.openNpm('npm-login'), child: const Text('Log in again'))
                    : FilledButton(onPressed: () => v.openNpm('npm-login'), child: const Text('Log in')),
              ),
            const Gap(6),
            Field('Stream ports', _ports, hint: 'e.g. 5432/tcp, 53/udp', help: 'published by the container; re-deploy after a change'),
            Align(
              alignment: Alignment.centerLeft,
              child: OutlinedButton(onPressed: () => v.savePorts(_ports.text), child: const Text('Save ports')),
            ),
            const Gap(8),
            Text('Deploy runs:', style: TextStyle(color: nx.muted, fontSize: 13)),
            const Gap(4),
            MonoBlock(strs(asMap(o['commands'])['npmDeploy']).join('\n')),
          ],
        ),
      );
    }
    if (e == 'npm' && v.foreignNpm && v.ready) {
      final npm = asMap(o['npm']);
      sections.add(
        Section(
          title: 'Nginx Proxy Manager',
          children: [
            CheckLine(
              true,
              'Login',
              'as ${str(_settings['npmEmail'])}${str(npm['version']).isNotEmpty ? ' · NPM ${str(npm['version'])}' : ''}',
              action: OutlinedButton(onPressed: () => v.openNpm('npm-connect'), child: const Text('Log in again')),
            ),
          ],
        ),
      );
    }
    if (v.isNginx || e == 'npm' || (e.isEmpty && v.mode == 'native')) {
      final has = truthy(_settings['hasCloudflareToken']);
      sections.add(
        Section(
          title: 'Certificates',
          children: [
            Field("Let's Encrypt e-mail", _email, hint: 'you@example.com', help: 'for expiry notices'),
            Field('Cloudflare API token', _token, password: true, hint: has ? 'saved (type to replace)' : 'Zone > DNS > Edit', help: 'for the DNS challenge; stored encrypted'),
            Wrap(
              spacing: 8,
              children: [
                FilledButton.tonal(
                  onPressed: () async {
                    await v.saveCertSettings(_email.text, _token.text);
                    _token.clear();
                  },
                  child: const Text('Save'),
                ),
                if (has) OutlinedButton(onPressed: v.forgetToken, child: const Text('Forget token')),
              ],
            ),
          ],
        ),
      );
    }
    final inst = _installs(context);
    if (inst != null) sections.add(inst);
    return Padding(
      padding: EdgeInsets.symmetric(horizontal: pad - 12 < 0 ? 0 : pad - 12),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: sections),
    );
  }

  /// Every engine detection found, with where it runs, its version, state and the owners of 80/443.
  Widget _found(BuildContext context) {
    final nx = Nx.of(context);
    final d = v.detect;
    if (d == null) return const SizedBox.shrink();
    final chosen = str(v.target?['id'] ?? d['chosen']);
    final targets = asMaps(d['targets']);
    final ports = asMap(d['ports']);
    return Section(
      title: 'Found on this server',
      trailing: TextButton(onPressed: () => v.refresh(fresh: true), child: const Text('Detect again')),
      children: [
        if (targets.isEmpty) Hint(str(d['error']).isNotEmpty ? str(d['error']) : 'No Nginx, OpenResty, Caddy, Nginx Proxy Manager or cloudflared was found. Install one below.'),
        for (final t in targets)
          Container(
            margin: const EdgeInsets.only(bottom: 6),
            padding: const EdgeInsets.all(10),
            decoration: BoxDecoration(
              color: str(t['id']) == chosen ? nx.accentSoft : null,
              borderRadius: BorderRadius.circular(10),
              border: Border.all(color: str(t['id']) == chosen ? nx.accent : nx.line),
            ),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Padding(padding: const EdgeInsets.only(top: 5, right: 10), child: Dot(stateDot(t))),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(str(t['label']), style: const TextStyle(fontWeight: FontWeight.w600)),
                      Text(
                        asMap(t['place'])['kind'] == 'container'
                            ? '${str(asMap(t['place'])['runtime'])} container ${str(asMap(t['place'])['name'])} · ${str(asMap(t['place'])['image'])}'
                            : 'on the server',
                        style: TextStyle(color: nx.text2, fontSize: 13),
                      ),
                      Text(
                        [
                          if (str(t['version']).isNotEmpty) str(t['version']),
                          str(t['state']),
                          if (strs(t['ports']).isNotEmpty) 'ports ${strs(t['ports']).join(', ')}',
                          if (str(t['conf']).isNotEmpty) str(t['conf']),
                        ].join(' · '),
                        style: TextStyle(color: nx.muted, fontSize: 12.5),
                      ),
                      if (str(t['why']).isNotEmpty) Text(str(t['why']), style: TextStyle(color: nx.warn, fontSize: 12.5)),
                      if (strs(t['conflicts']).isNotEmpty) Text('⚠ wants the same port as ${strs(t['conflicts']).join(', ')}', style: TextStyle(color: nx.warn, fontSize: 12.5)),
                      if (str(t['id']) != chosen && truthy(t['usable']))
                        Align(
                          alignment: Alignment.centerLeft,
                          child: TextButton(onPressed: () => v.useTarget(str(t['id'])), child: const Text('Use this')),
                        ),
                    ],
                  ),
                ),
                if (str(t['id']) == chosen)
                  Text(
                    'in use',
                    style: TextStyle(color: nx.accent2, fontStyle: FontStyle.italic, fontSize: 12.5),
                  ),
              ],
            ),
          ),
        Wrap(
          spacing: 16,
          children: [
            for (final p in ['80', '443']) Text('Port $p: ${str(ports[p]).isNotEmpty ? str(ports[p]) : 'free'}', style: TextStyle(color: nx.text2, fontSize: 13)),
          ],
        ),
      ],
    );
  }

  Widget? _installs(BuildContext context) {
    final nx = Nx.of(context);
    final can = strs(v.detect?['installable']).toSet();
    final engine = asMap(v.overview?['engine']);
    final caddyNoDns = v.engine == 'caddy' && v.overview?['engine'] != null && !truthy(engine['cloudflare']);
    final items = installs.where((i) => can.contains(i.$1) || (i.$3 == 'caddy-cloudflare' && caddyNoDns)).toList();
    if (items.isEmpty) return null;
    return Section(
      title: 'Install',
      children: [
        for (final i in items)
          Card(
            margin: const EdgeInsets.only(bottom: 8),
            color: nx.panel2,
            child: ListTile(
              title: Text(i.$2, style: const TextStyle(fontWeight: FontWeight.w600)),
              subtitle: Text(i.$4),
              trailing: const Icon(Icons.download_outlined),
              onTap: () => v.installEngine(i.$3),
            ),
          ),
        const Hint('Each install runs on the server as root, as a job you can follow here. Nothing that already runs is changed.'),
      ],
    );
  }

  Widget _caddy(BuildContext context) {
    final c = v.overview?['engine'] == null ? null : asMap(v.overview!['engine']);
    if (c == null) return const Section(title: 'Caddy', children: [Hint('Could not read Caddy.')]);
    final nx = Nx.of(context);
    return Section(
      title: 'Caddy${v.ctx.inContainer ? ' (in ${placeText(v.target)})' : ''}',
      children: [
        CheckLine(truthy(c['installed']), 'Caddy', truthy(c['installed']) ? '${str(c['version'])} · ${truthy(c['running']) ? 'running' : 'not running'} · ${str(c['conf'])}' : 'not installed'),
        CheckLine(
          truthy(c['confExists']) ? (truthy(c['importLine']) ? 'warn' : true) : false,
          'Neximus in the Caddyfile',
          truthy(c['confExists'])
              ? (truthy(c['importLine']) ? 'Neximus adds one import line for ${str(c['ourDir'])} when you add the first host' : 'new hosts go to ${str(c['ourDir'])}, imported by the Caddyfile')
              : 'no Caddyfile yet: Neximus makes one with the first host',
        ),
        CheckLine(
          truthy(c['cloudflare']) ? true : 'warn',
          'Cloudflare DNS module',
          truthy(c['cloudflare']) ? 'caddy-dns/cloudflare is built in: the DNS challenge works (wildcards, no port 80)' : 'not in this caddy: needed for the Cloudflare DNS challenge',
          action: truthy(c['cloudflare']) ? null : OutlinedButton(onPressed: () => v.installEngine('caddy-cloudflare'), child: const Text('Install Caddy with Cloudflare DNS')),
        ),
        for (final er in strs(c['errors'])) Text('⚠ $er', style: TextStyle(color: nx.warn, fontSize: 13)),
        const Hint('Every change runs caddy validate before caddy reload; the files are put back when it fails.'),
      ],
    );
  }

  Widget _npmConnect(BuildContext context) {
    final nx = Nx.of(context);
    final t = v.target ?? {};
    final p = asMap(t['place']);
    return Section(
      title: 'Connect to Nginx Proxy Manager',
      children: [
        Hint(
          'Found ${str(p['name'])} (${str(p['image'])})${str(t['version']).isNotEmpty ? ', version ${str(t['version'])}' : ''}. Neximus drives it through its API over SSH with your NPM admin login; its hosts, certificates and access lists show and can be edited. The password is stored encrypted on the Neximus server.',
        ),
        Field('E-mail', _connectEmail),
        Field('Password', _connectPassword, password: true),
        Wrap(
          spacing: 10,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            FilledButton(
              onPressed: _connecting
                  ? null
                  : () async {
                      setState(() {
                        _connecting = true;
                        _connectError = null;
                      });
                      final err = await v.npmConnect(_connectEmail.text, _connectPassword.text);
                      if (mounted) {
                        setState(() {
                          _connecting = false;
                          _connectError = err;
                        });
                      }
                    },
              child: const Text('Connect'),
            ),
            if (_connectError != null) Text(_connectError!, style: TextStyle(color: nx.bad)),
          ],
        ),
      ],
    );
  }
}

/// The Cloudflare Tunnel's state, its setup and the API token (above the public hostnames).
class TunnelCard extends StatefulWidget {
  const TunnelCard({super.key, required this.view});
  final ProxyViewState view;
  @override
  State<TunnelCard> createState() => _TunnelCardState();
}

class _TunnelCardState extends State<TunnelCard> {
  final _token = TextEditingController();
  bool _saving = false;
  bool _replace = false;

  @override
  void dispose() {
    _token.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final v = widget.view;
    final s = v.tunnel;
    if (s == null) return v.loading ? const SizedBox.shrink() : const Padding(padding: EdgeInsets.all(16), child: Text('Reading the tunnel…'));
    if (s['error'] != null) {
      return Section(
        children: [Text(str(s['error']), style: TextStyle(color: nx.bad))],
      );
    }
    final c = asMap(s['cloudflared']);
    final t = s['tunnel'] == null ? null : asMap(s['tunnel']);
    final status = str(t?['status']);
    final statusOk = RegExp('healthy|running', caseSensitive: false).hasMatch(status)
        ? true
        : RegExp('degraded|stopped|inactive', caseSensitive: false).hasMatch(status)
        ? 'warn'
        : false;
    final conns = asInt(t?['connections']) ?? 0;
    final needSetup = t == null || !truthy(c['running']);
    final hasToken = truthy(s['token']);
    final zones = asList(s['zones']).length;
    final tokenForm = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Field('Cloudflare API token', _token, password: true, hint: hasToken ? 'saved (paste to replace)' : 'paste the token', help: 'shared with the Remote Access menu; stored encrypted'),
        Align(
          alignment: Alignment.centerLeft,
          child: FilledButton.tonal(
            onPressed: _saving
                ? null
                : () async {
                    setState(() => _saving = true);
                    if (await v.saveTunnelToken(_token.text)) _token.clear();
                    if (mounted) setState(() => _saving = false);
                  },
            child: const Text('Save API token'),
          ),
        ),
        const Gap(6),
        const Hint(
          'Make it at dash.cloudflare.com › My Profile › API Tokens › Create Token › Custom, with the permissions Account › Cloudflare Tunnel › Edit and Zone › DNS › Edit (for the domains you want to use).',
        ),
      ],
    );
    return Section(
      title: 'Cloudflare Tunnel',
      children: [
        KV(
          'cloudflared',
          truthy(c['installed'])
              ? '${str(c['version']).isEmpty ? 'installed' : str(c['version'])} · ${truthy(c['running']) ? 'running' : 'not running'} · ${c['place'] == 'host' ? 'on the server' : str(c['place'])}'
              : 'not installed',
        ),
        KV('Tunnel', t == null ? 'none yet' : '${str(t['name']).isEmpty ? '(no name)' : str(t['name'])}${str(t['id']).isNotEmpty ? '\n${str(t['id'])}' : ''}'),
        KV('Managed', t == null ? '-' : (t['managed'] == 'remote' ? 'Remote (dashboard / API)' : 'Local (config.yml)${str(t['conf']).isNotEmpty ? '\n${str(t['conf'])}' : ''}')),
        Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: Row(
            children: [
              SizedBox(
                width: 130,
                child: Text('Status', style: TextStyle(color: nx.muted, fontSize: 13)),
              ),
              if (t != null) ...[Dot(statusOk), const Gap.h(6)],
              Expanded(child: Text(t == null ? 'none' : '${status.isEmpty ? 'unknown' : status} · $conns connection${conns == 1 ? '' : 's'}')),
            ],
          ),
        ),
        KV('API token', hasToken ? 'saved${zones > 0 ? ' · $zones domain${zones == 1 ? '' : 's'}' : ''}' : 'not saved'),
        for (final w in strs(s['warnings']))
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text('⚠ $w', style: TextStyle(color: nx.warn, fontSize: 13)),
          ),
        const Gap(8),
        if (needSetup)
          Wrap(
            spacing: 10,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              FilledButton(onPressed: v.tunnelSetup, child: Text(t != null ? 'Start the tunnel' : 'Set up tunnel')),
              Text(
                t != null ? 'installs or starts cloudflared for this tunnel' : 'creates a tunnel (or adopts the one Remote Access made), installs cloudflared and starts it',
                style: TextStyle(color: nx.muted, fontSize: 13),
              ),
            ],
          )
        else
          const Hint('The tunnel runs. New hostnames join it; Neximus adds their DNS records.'),
        const Gap(8),
        if (hasToken && !_replace)
          Align(
            alignment: Alignment.centerLeft,
            child: TextButton(onPressed: () => setState(() => _replace = true), child: const Text('Replace the API token')),
          )
        else
          tokenForm,
      ],
    );
  }
}
