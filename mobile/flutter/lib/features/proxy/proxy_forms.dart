// The Proxy menu's forms (web/js/proxy.js openDialog / formHtml / formValues / save): proxy hosts, redirections,
// 404 hosts, static sites, streams, access lists, public hostnames of a Cloudflare Tunnel, existing blocks as text,
// certificates and the Nginx Proxy Manager login.
import 'package:flutter/material.dart';

import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../core/responsive.dart';
import 'common.dart';
import 'proxy_model.dart';

/// What a form asks the menu to do once it closed.
class ProxyFormResult {
  ProxyFormResult(this.kind, {this.message = '', this.hostname, this.tunnel, this.domains = const []});

  /// saved, dns (saved, its DNS name is taken: open again with "Replace the DNS record"), reload (changed on the
  /// server: open again), cert-for (a certificate for these domains), install-caddy-cf
  final String kind;
  final String message;
  final String? hostname;
  final Map<String, dynamic>? tunnel;
  final List<String> domains;
}

// ---------------------------------------------------------------- the Cloudflare domain picker

/// Subdomain + domain (a zone of the saved Cloudflare token), or the full hostname when the zones cannot be listed.
class ZoneValue {
  ZoneValue(Map<String, dynamic> v) : zoneId = str(v['zoneId']), zoneName = str(v['zone']) {
    sub.text = str(v['subdomain']);
    hostname.text = str(v['hostname']);
  }
  final sub = TextEditingController();
  final hostname = TextEditingController();
  String zoneId, zoneName;
  bool fallback = false;
  bool overwrite = false;

  Map<String, dynamic> value() {
    if (fallback) return {'zoneId': '', 'zone': '', 'subdomain': '', 'hostname': hostname.text.trim().toLowerCase()};
    final s = sub.text.trim().toLowerCase().replaceAll(RegExp(r'^\.+|\.+$'), '');
    return {'zoneId': zoneId, 'zone': zoneName, 'subdomain': s, 'hostname': zoneName.isEmpty ? '' : (s.isEmpty ? zoneName : '$s.$zoneName')};
  }

  void dispose() {
    sub.dispose();
    hostname.dispose();
  }
}

class ZonePicker extends StatefulWidget {
  const ZonePicker({super.key, required this.value, required this.zones, required this.firstDomain, this.showOverwrite = false});
  final ZoneValue value;
  final Future<ZoneList> Function({bool force}) zones;
  final String? Function() firstDomain;
  final bool showOverwrite;
  @override
  State<ZonePicker> createState() => _ZonePickerState();
}

class _ZonePickerState extends State<ZonePicker> {
  ZoneList? _zones;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load({bool force = false}) async {
    final z = await widget.zones(force: force);
    if (!mounted) return;
    final v = widget.value;
    if (z.error != null || z.list.isEmpty) {
      v.fallback = true;
      if (v.hostname.text.isEmpty) v.hostname.text = widget.firstDomain() ?? '';
    } else {
      v.fallback = false;
      var want = v.zoneId.isNotEmpty ? v.zoneId : str(z.list.where((x) => x['name'] == v.zoneName).firstOrNull?['id']);
      if (want.isEmpty) {
        // prefill from the host's first domain when it is in one of the zones
        final split = z.split(widget.firstDomain() ?? '');
        if (split != null) {
          want = str(split.$1['id']);
          if (v.sub.text.isEmpty) v.sub.text = split.$2;
        }
      }
      final zone = z.list.where((x) => str(x['id']) == want).firstOrNull;
      v.zoneId = zone == null ? '' : str(zone['id']);
      v.zoneName = zone == null ? '' : str(zone['name']);
    }
    setState(() => _zones = z);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final z = _zones;
    final v = widget.value;
    if (z == null) return const Padding(padding: EdgeInsets.all(12), child: Text('Loading your domains…'));
    final children = <Widget>[];
    if (v.fallback) {
      children.add(Field('Full hostname', v.hostname, hint: 'app.example.com', help: 'without a token the domains cannot be listed', onChanged: (_) => setState(() {})));
      children.add(
        Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Hint(z.error ?? 'The token sees no domains. Add the Zone › DNS › Edit permission for your domains.'),
            if (z.error != null) TextButton(onPressed: () => _load(force: true), child: const Text('Try again')),
          ],
        ),
      );
    } else {
      children.add(Field('Subdomain', v.sub, hint: 'app', help: 'empty = the domain itself', onChanged: (_) => setState(() {})));
      children.add(
        Pick<String>('Domain', v.zoneId, [if (v.zoneId.isEmpty) ('', 'Pick a domain'), for (final x in z.list) (str(x['id']), str(x['name']))], (id) {
          final zone = z.list.where((x) => str(x['id']) == id).firstOrNull;
          setState(() {
            v.zoneId = id;
            v.zoneName = str(zone?['name']);
          });
        }),
      );
      final h = str(v.value()['hostname']);
      children.add(
        Padding(
          padding: const EdgeInsets.only(bottom: 8),
          child: Row(
            children: [
              Text('Full hostname: ', style: TextStyle(color: nx.muted, fontSize: 13)),
              Flexible(
                child: Text(
                  h.isEmpty ? '-' : h,
                  style: TextStyle(fontFamily: mono, fontSize: 13, color: nx.text),
                  overflow: TextOverflow.ellipsis,
                ),
              ),
            ],
          ),
        ),
      );
    }
    if (widget.showOverwrite) {
      children.add(CheckboxListTile(contentPadding: EdgeInsets.zero, title: const Text('Replace the DNS record'), value: v.overwrite, onChanged: (x) => setState(() => v.overwrite = x == true)));
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: children);
  }
}

// ---------------------------------------------------------------- hosts, streams, access lists, hostnames

class _Location {
  _Location(Map<String, dynamic> l)
    : scheme = str(l['scheme']).isEmpty ? 'http' : str(l['scheme']),
      path = TextEditingController(text: str(l['path'])),
      host = TextEditingController(text: str(l['forwardHost'])),
      port = TextEditingController(text: str(l['forwardPort'])),
      snippet = TextEditingController(text: str(l['snippet']));
  String scheme;
  final TextEditingController path, host, port, snippet;
  void dispose() {
    for (final c in [path, host, port, snippet]) {
      c.dispose();
    }
  }
}

class _User {
  _User(Map<String, dynamic> u) : name = TextEditingController(text: str(u['username'])), known = str(u['username']).isNotEmpty;
  final TextEditingController name;
  final password = TextEditingController();
  final bool known;
  void dispose() {
    name.dispose();
    password.dispose();
  }
}

class _Client {
  _Client(Map<String, dynamic> c) : directive = str(c['directive']).isEmpty ? 'allow' : str(c['directive']), address = TextEditingController(text: str(c['address']));
  String directive;
  final TextEditingController address;
}

/// The form of a proxy host, redirection, 404 host, static site, stream, access list or public hostname; an
/// existing block (not written by Neximus) as text with a dry run when `raw`.
class ProxyItemForm extends StatefulWidget {
  const ProxyItemForm({super.key, required this.ctx, required this.kind, this.item, this.raw = false, this.overwrite = false, this.error});
  final ProxyCtx ctx;
  final String kind;
  final Map<String, dynamic>? item;
  final bool raw, overwrite;
  final String? error;
  @override
  State<ProxyItemForm> createState() => _ProxyItemFormState();
}

class _ProxyItemFormState extends State<ProxyItemForm> {
  late final Map<String, dynamic> it = widget.item ?? {};
  late bool raw = widget.item != null && it['origin'] == 'external' && (it['editable'] == 'raw' || truthy(it['readonly']) || widget.raw);
  final _form = GlobalKey<FormPageState>();
  final Map<String, TextEditingController> _c = {};
  late final Map<String, dynamic> _v = {};
  final List<_Location> _locations = [];
  final List<_User> _users = [];
  final List<_Client> _clients = [];
  late final ZoneValue _tunnelZone;
  late final ZoneValue _mainZone;
  late bool _tunnelOn = truthy(asMap(it['tunnel'])['on']);
  String? _checkOut;
  bool? _checkOk;
  bool _checking = false;

  ProxyCtx get ctx => widget.ctx;
  String get kind => widget.kind;
  bool get ext => it['origin'] == 'external';
  bool get slim => ext && ctx.isNginx;
  bool get readonly => truthy(it['readonly']);

  TextEditingController c(String k, [Object? initial]) => _c.putIfAbsent(k, () => TextEditingController(text: str(initial ?? it[k])));

  @override
  void initState() {
    super.initState();
    bool b(String k, bool d) => it[k] == null ? d : truthy(it[k]);
    final settings = ctx.settings;
    _v.addAll({
      'scheme': str(it['scheme']).isEmpty ? 'http' : str(it['scheme']),
      'accessList': str(it['accessList']),
      'enabled': b('enabled', true),
      'websockets': b('websockets', true),
      'blockExploits': kind == 'redirect' ? b('blockExploits', false) : b('blockExploits', true),
      'hostHeader': b('hostHeader', false),
      'insecureSkipVerify': b('insecureSkipVerify', false),
      'redirectScheme': str(it['redirectScheme']).isEmpty ? 'auto' : str(it['redirectScheme']),
      'code': asInt(it['code']) ?? 301,
      'preservePath': b('preservePath', true),
      'certificate': str(it['certificate']),
      'forceSsl': b('forceSsl', true),
      'http2': b('http2', true),
      'hsts': b('hsts', false),
      'hstsSubdomains': b('hstsSubdomains', false),
      'tls': str(it['tls']).isNotEmpty ? str(it['tls']) : (str(it['certificate']).isNotEmpty ? 'custom' : 'auto'),
      'tcp': b('tcp', true),
      'udp': b('udp', false),
      'satisfyAny': b('satisfyAny', false),
      'passAuth': b('passAuth', false),
      'noTLSVerify': b('noTLSVerify', false),
    });
    c('domains', strs(it['domains']).join(', '));
    c('tlsEmail', str(it['tlsEmail']).isNotEmpty ? it['tlsEmail'] : settings['email']);
    c('index', str(it['index']).isEmpty && kind == 'static' ? 'index.html' : it['index']);
    c('forwardHost', kind == 'tunnel' && widget.item == null ? 'localhost' : it['forwardHost']);
    c('raw', it['raw']);
    for (final p in luaPhases) {
      c('lua-${p.$1}', asMap(it['lua'])[p.$1]);
    }
    _locations.addAll(asMaps(it['locations']).map(_Location.new));
    _users.addAll(asMaps(it['users']).map(_User.new));
    _clients.addAll(asMaps(it['clients']).map(_Client.new));
    _tunnelZone = ZoneValue(asMap(it['tunnel']));
    _mainZone = ZoneValue({...asMap(it['tunnel']), 'hostname': strs(it['domains']).isEmpty ? '' : strs(it['domains']).first});
    if (widget.overwrite) {
      _tunnelZone.overwrite = false;
      _mainZone.overwrite = false;
    }
  }

  @override
  void dispose() {
    for (final x in _c.values) {
      x.dispose();
    }
    for (final l in _locations) {
      l.dispose();
    }
    for (final u in _users) {
      u.dispose();
    }
    for (final x in _clients) {
      x.address.dispose();
    }
    _tunnelZone.dispose();
    _mainZone.dispose();
    super.dispose();
  }

  void set(String k, Object v) => setState(() => _v[k] = v);
  bool v(String k) => truthy(_v[k]);

  Widget check(String k, String label, {String? help, bool enabled = true}) => Check(label, v(k), (x) => set(k, x), help: help, enabled: enabled);

  String? _firstDomain() {
    final typed = splitWords(_c['domains']?.text ?? '');
    if (typed.isNotEmpty) return typed.first;
    final d = strs(it['domains']);
    if (d.isNotEmpty) return d.first;
    final m = RegExp(r'server_name\s+([^\s;]+)').firstMatch(str(it['raw']));
    return m?.group(1);
  }

  // ----- sections

  Widget _extNote() {
    if (!ext) return const SizedBox.shrink();
    return Wrap(
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Hint(
          'Existing block in ${str(it['file'])}${str(it['line']).isNotEmpty ? ', line ${str(it['line'])}' : ''}. ${slim ? 'The form changes only the names and the target; everything else in the block stays as it is.' : ''}',
        ),
        TextButton(onPressed: () => setState(() => raw = true), child: const Text('Edit as text instead')),
      ],
    );
  }

  Widget _domains() => Field('Domain names', c('domains'), lines: 2, mono: true, hint: 'example.com, www.example.com', help: 'comma or space separated; *.example.com needs a DNS certificate');

  Widget _schemeHostPort({String hostLabel = 'Forward host / IP', String hostHint = '127.0.0.1', String portLabel = 'Forward port'}) => Responsive(
    builder: (context, bp, box) {
      final scheme = Pick<String>('Scheme', str(_v['scheme']), const [('http', 'http'), ('https', 'https')], (x) => set('scheme', x));
      final host = Field(hostLabel, c('forwardHost'), hint: hostHint, mono: true);
      final port = Field(portLabel, c('forwardPort'), hint: '3000', number: true);
      if (box.maxWidth < 520) return Column(children: [scheme, host, port]);
      return Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(width: 120, child: scheme),
          const Gap.h(10),
          Expanded(flex: 3, child: host),
          const Gap.h(10),
          SizedBox(width: 120, child: port),
        ],
      );
    },
  );

  List<(String, String, WidgetBuilder)> _sections() {
    if (raw) {
      return [('details', 'Text', (_) => _rawSection()), if (!readonly && hostKinds.contains(kind)) ('tunnel', 'Cloudflare Tunnel', (_) => _tunnelSection())];
    }
    final extras = <(String, String, WidgetBuilder)>[
      if (!slim) ('ssl', ctx.caddy ? 'HTTPS' : 'SSL', (_) => ctx.caddy ? _caddySsl() : _ssl()),
      if (!slim && ctx.engine == 'openresty') ('lua', 'Lua', (_) => _lua()),
      ('tunnel', 'Cloudflare Tunnel', (_) => _tunnelSection()),
      if (!slim) ('advanced', 'Advanced', (_) => _advanced()),
    ];
    final enabled = ext ? null : check('enabled', 'On');
    switch (kind) {
      case 'proxy':
        final lists = ctx.accessLists;
        String listValue(Map<String, dynamic> a) => ctx.engine == 'npm' ? 'npm:${str(a['id'])}' : str(a['id']);
        return [
          (
            'details',
            'Details',
            (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _extNote(),
                _domains(),
                _schemeHostPort(),
                if (!slim)
                  Pick<String>('Access list', str(_v['accessList']), [
                    ('', 'Public (no access list)'),
                    for (final a in lists) (listValue(a), str(a['name']).isEmpty ? 'basic auth' : str(a['name'])),
                  ], (x) => set('accessList', x)),
                if (ctx.caddy) ...[
                  check(
                    'hostHeader',
                    'Send the upstream address as Host',
                    help: 'For upstreams that only answer to their own name (header_up Host {upstream_hostport}). Off: the original Host header is passed, as Caddy does by default',
                  ),
                  check('insecureSkipVerify', 'Skip TLS verification (https upstream)', help: 'For an upstream with a self-signed certificate'),
                ] else if (!slim) ...[
                  check('websockets', 'Websockets'),
                  check('blockExploits', 'Block common exploits'),
                ],
                ?enabled,
              ],
            ),
          ),
          if (!slim) ('locations', 'Custom locations', (_) => _locationsSection()),
          ...extras,
        ];
      case 'redirect':
        return [
          (
            'details',
            'Details',
            (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _extNote(),
                _domains(),
                Pick<String>('Scheme', str(_v['redirectScheme']), const [('auto', 'auto (same as the request)'), ('https', 'https'), ('http', 'http')], (x) => set('redirectScheme', x)),
                Field('Redirect to', c('redirectTo'), hint: 'new.example.com/path', mono: true),
                Pick<int>('Code', asInt(_v['code']) ?? 301, const [
                  (301, '301 permanent'),
                  (302, '302 temporary'),
                  (307, '307 temporary (keeps method)'),
                  (308, '308 permanent (keeps method)'),
                ], (x) => set('code', x)),
                check('preservePath', 'Keep the path', help: 'example.com/a?b goes to new.example.com/a?b'),
                if (!ctx.caddy && !slim) check('blockExploits', 'Block common exploits'),
                ?enabled,
              ],
            ),
          ),
          ...extras,
        ];
      case 'static':
        return [
          (
            'details',
            'Details',
            (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _extNote(),
                _domains(),
                Field('Folder (root)', c('root'), hint: '/var/www/site', mono: true, help: 'an absolute path on the server'),
                Field('Index files', c('index'), hint: 'index.html index.htm', help: 'separated by spaces'),
                Hint(
                  ctx.caddy
                      ? 'Caddy serves the folder with file_server.'
                      : 'Files are served from the folder; missing ones answer 404 (try_files \$uri \$uri/ =404).${ctx.inContainer ? ' The path is the one inside the container.' : ''}',
                ),
                ?enabled,
              ],
            ),
          ),
          ...extras,
        ];
      case 'dead':
        return [
          (
            'details',
            'Details',
            (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _extNote(),
                _domains(),
                Hint(
                  'These domains answer 404 Not Found (handy for domains that point here but should not show anything).${ctx.engine == 'openresty' && !slim ? ' With Lua content (Lua tab) they answer what the Lua says instead.' : ''}',
                ),
                ?enabled,
              ],
            ),
          ),
          ...extras,
        ];
      case 'tunnel':
        return [
          (
            'details',
            'Hostname',
            (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                ZonePicker(value: _mainZone, zones: ctx.zones, firstDomain: _firstDomain, showOverwrite: widget.overwrite),
                _schemeHostPort(hostLabel: 'Service host', hostHint: 'localhost', portLabel: 'Port'),
                Field('Path', c('path'), hint: '(all paths)', mono: true, help: 'optional; a regular expression such as ^/api'),
                check('enabled', 'On'),
                const Hint('The hostname goes straight to the app through the tunnel; no web server is needed. Neximus adds the DNS record (a proxied CNAME to the tunnel).'),
              ],
            ),
          ),
          (
            'origin',
            'Origin settings',
            (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                check('noTLSVerify', 'No TLS verify', help: 'For an https service with a self-signed certificate'),
                Field('HTTP Host header', c('httpHostHeader'), hint: '(the hostname)'),
                Field('Origin server name (SNI)', c('originServerName'), hint: '(the hostname)'),
              ],
            ),
          ),
        ];
      case 'stream':
        return [
          (
            'details',
            'Details',
            (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Field('Incoming port', c('port'), hint: '5432', number: true),
                Field('Forward host / IP', c('forwardHost'), hint: '10.0.0.5', mono: true),
                Field('Forward port', c('forwardPort'), number: true),
                check('tcp', 'TCP'),
                check('udp', 'UDP'),
                check('enabled', 'On'),
                const Hint('Raw TCP/UDP forwarding (databases, game servers, ...). The port must be open in the firewall.'),
              ],
            ),
          ),
        ];
      case 'access':
        return [
          (
            'details',
            'Details',
            (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (it['host'] != null) const Hint('The basic_auth of an existing site block: its users can be changed here.') else Field('Name', c('name'), hint: 'Team'),
                check('satisfyAny', 'Either a login or an allowed IP is enough', help: 'Off: an allowed IP AND a login are both needed (when both are set)'),
                check('passAuth', 'Pass the login on to the app', help: 'Off: the Authorization header is removed before the request reaches the app'),
              ],
            ),
          ),
          ('users', 'Users', (_) => _usersSection()),
          ('clients', 'IP rules', (_) => _clientsSection()),
        ];
    }
    return [];
  }

  Widget _rawSection() {
    final nx = Nx.of(context);
    final e = ctx.engine;
    final test = testCmd[e] ?? 'the engine test';
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Hint(
          '${readonly ? 'Read-only: ${str(it['why']).isEmpty ? 'this block can only be shown' : str(it['why'])}\n' : ''}Block ${(asInt(it['blockIndex']) ?? 0) + 1} of ${str(it['file'])}${str(it['line']).isNotEmpty ? ', line ${str(it['line'])}' : ''}. ${readonly ? '' : 'Saving replaces exactly this block: the file is backed up, $test runs, and ${engineLabel[e] ?? ''} reloads only when it passes; otherwise the backup comes back.'}',
        ),
        TextField(
          controller: c('raw'),
          readOnly: readonly,
          minLines: 12,
          maxLines: 40,
          autocorrect: false,
          enableSuggestions: false,
          keyboardType: TextInputType.multiline,
          style: const TextStyle(fontFamily: mono, fontSize: 12.5),
        ),
        const Gap(8),
        if (!readonly)
          Wrap(
            spacing: 10,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              OutlinedButton(onPressed: _checking ? null : _rawCheck, child: Text(_checking ? 'Checking…' : 'Check')),
              Text('a dry run of $test with this text; nothing is reloaded', style: TextStyle(color: nx.muted, fontSize: 12.5)),
            ],
          ),
        if (_checkOut != null) ...[
          const Gap(8),
          Text(_checkOk == null ? '' : (_checkOk! ? '✓ The test passes.' : '✗ The test fails.'), style: TextStyle(color: _checkOk == true ? nx.good : nx.bad)),
          if (_checkOut!.isNotEmpty) MonoBlock(_checkOut!, maxHeight: 260),
        ],
        if (!readonly && it['editable'] == 'form') TextButton(onPressed: () => setState(() => raw = false), child: const Text('Back to the form')),
      ],
    );
  }

  Future<void> _rawCheck() async {
    setState(() {
      _checking = true;
      _checkOut = 'Checking…';
      _checkOk = null;
    });
    try {
      final r = asMap(
        await ctx.host.request(context, 'POST', '${ctx.base}/proxy/raw/check', body: {'kind': kind, 'raw': c('raw').text, 'file': str(it['file']), 'blockIndex': asInt(it['blockIndex']) ?? 0}),
      );
      _checkOk = truthy(r['ok']);
      _checkOut = str(r['output']);
    } catch (e) {
      _checkOk = false;
      _checkOut = '$e';
    }
    if (mounted) setState(() => _checking = false);
  }

  /// The "Also through Cloudflare Tunnel" option of a host of another engine.
  Widget _tunnelSection() => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Check('Also through Cloudflare Tunnel', _tunnelOn, (x) => setState(() => _tunnelOn = x)),
      Hint(
        'The hostname reaches ${ctx.engineName} through this server\'s tunnel (port 80, or 443 when the host has SSL), so ports 80/443 need not be open. Neximus adds the DNS record (a proxied CNAME to the tunnel). Set the tunnel up with the Cloudflare Tunnel engine or the Remote Access menu.',
      ),
      if (_tunnelOn) ZonePicker(value: _tunnelZone, zones: ctx.zones, firstDomain: _firstDomain, showOverwrite: widget.overwrite),
    ],
  );

  Widget _ssl() => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Pick<String>('Certificate', str(_v['certificate']), ctx.certOptions(str(_v['certificate'])), (x) => set('certificate', x)),
      Align(
        alignment: Alignment.centerLeft,
        child: TextButton(
          onPressed: () => Navigator.pop(context, ProxyFormResult('cert-for', domains: splitWords(c('domains').text))),
          child: const Text('Request a new one for these domains'),
        ),
      ),
      check('forceSsl', 'Force HTTPS'),
      check('http2', 'HTTP/2'),
      check('hsts', 'HSTS', help: 'Browsers only use HTTPS for this domain for 2 years. Hard to undo!'),
      check('hstsSubdomains', 'HSTS for subdomains'),
      const Hint("Without a certificate the host answers on port 80 only. Certificates come from the Certificates tab: Let's Encrypt (HTTP or Cloudflare DNS) or your own."),
    ],
  );

  Widget _caddySsl() {
    final nx = Nx.of(context);
    final custom = ctx.certificates.where((x) => str(x['id']).startsWith('custom:')).toList();
    final tls = str(_v['tls']);
    final noDns = ctx.overview['engine'] != null && !truthy(asMap(ctx.overview['engine'])['cloudflare']);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Pick<String>('HTTPS', tls, caddyTls, (x) => set('tls', x)),
        if (tls == 'email') Field('E-mail', c('tlsEmail'), hint: 'you@example.com', help: 'the CA sends expiry notices here'),
        if (tls == 'dns')
          Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text('Uses the saved Cloudflare token (Tunnel tab or Remote Access). ', style: TextStyle(color: nx.muted, fontSize: 13)),
              if (noDns) ...[
                Text('This caddy has no Cloudflare DNS module.', style: TextStyle(color: nx.bad, fontSize: 13)),
                TextButton(onPressed: () => Navigator.pop(context, ProxyFormResult('install-caddy-cf')), child: const Text('Install Caddy with Cloudflare DNS')),
              ] else
                Text('Wildcards (*.example.com) work.', style: TextStyle(color: nx.muted, fontSize: 13)),
            ],
          ),
        if (tls == 'custom')
          Pick<String>(
            'Certificate',
            str(_v['certificate']),
            [('', custom.isEmpty ? 'No uploaded certificate yet' : 'Pick one'), for (final x in custom) (str(x['id']), '${str(x['name'])} (${strs(x['domains']).take(3).join(', ')})')],
            (x) => set('certificate', x),
            help: 'upload one in the Certificates tab',
          ),
        if (tls == 'files') ...[
          Field('Certificate file', c('tlsCert'), hint: '/etc/ssl/site/fullchain.pem', mono: true),
          Field('Key file', c('tlsKey'), hint: '/etc/ssl/site/privkey.pem', mono: true),
        ],
        if (tls != 'off') ...[check('hsts', 'HSTS', help: 'Browsers only use HTTPS for this domain for a long time. Hard to undo!'), check('hstsSubdomains', 'HSTS for subdomains')],
        const Hint('Caddy redirects HTTP to HTTPS and speaks HTTP/2 by itself.'),
      ],
    );
  }

  Widget _lua() => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Hint(
        'OpenResty runs these Lua blocks at each phase of a request (*_by_lua_block { ... }). Leave a phase empty to skip it.${kind == 'dead' ? '' : ' Content replaces what a host serves, so it is only offered on 404 hosts.'}',
      ),
      for (final p in luaPhases.where((p) => p.$1 != 'content' || kind == 'dead'))
        ExpansionTile(
          tilePadding: EdgeInsets.zero,
          initiallyExpanded: c('lua-${p.$1}').text.isNotEmpty,
          title: Text(p.$2),
          subtitle: Text(p.$3, style: const TextStyle(fontFamily: mono, fontSize: 12)),
          children: [Field(p.$2, c('lua-${p.$1}'), lines: 6, mono: true, hint: '-- Lua')],
        ),
    ],
  );

  Widget _advanced() => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Field(ctx.caddy ? 'Custom Caddy directives' : 'Custom nginx configuration', c('snippet'), lines: 8, mono: true, hint: ctx.caddy ? 'encode gzip' : 'client_max_body_size 100m;'),
      Hint(
        '${ctx.caddy ? 'These lines go into the site block as they are; caddy validate checks them' : 'These lines go into the server block as they are. Braces must be balanced; the engine test checks the rest'}, and a failing test changes nothing. Only add what you understand.',
        warn: true,
      ),
    ],
  );

  Widget _locationsSection() {
    final nx = Nx.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const Hint('Send a path to another place, e.g. /api/ to 127.0.0.1:8080.'),
        for (final l in _locations)
          Card(
            margin: const EdgeInsets.only(bottom: 8),
            color: nx.panel2,
            child: Padding(
              padding: const EdgeInsets.fromLTRB(12, 8, 4, 0),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Row(
                    children: [
                      Expanded(child: Field('Path', l.path, hint: '/api/', mono: true)),
                      IconButton(
                        icon: Icon(Icons.close, color: nx.bad),
                        tooltip: 'Remove',
                        onPressed: () => setState(() {
                          _locations.remove(l);
                          l.dispose();
                        }),
                      ),
                    ],
                  ),
                  Padding(
                    padding: const EdgeInsets.only(right: 8),
                    child: Column(
                      children: [
                        Pick<String>('Scheme', l.scheme, const [('http', 'http'), ('https', 'https')], (x) => setState(() => l.scheme = x)),
                        Field('Forward host', l.host, hint: '127.0.0.1', mono: true),
                        Field('Forward port', l.port, hint: '8080', number: true),
                        Field('Extra lines (optional)', l.snippet, lines: 2, mono: true, hint: 'extra ${ctx.caddy ? 'Caddy directives' : 'nginx lines'} for this location'),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
        Align(
          alignment: Alignment.centerLeft,
          child: OutlinedButton.icon(onPressed: () => setState(() => _locations.add(_Location(const {}))), icon: const Icon(Icons.add), label: const Text('Location')),
        ),
      ],
    );
  }

  Widget _usersSection() {
    final nx = Nx.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const Hint('HTTP basic auth. Leave a password empty to keep the saved one.'),
        for (final u in _users)
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(child: Field('User name', u.name)),
              const Gap.h(8),
              Expanded(child: Field('Password', u.password, password: true, hint: u.known ? 'unchanged' : 'password')),
              IconButton(
                icon: Icon(Icons.close, color: nx.bad),
                tooltip: 'Remove',
                onPressed: () => setState(() {
                  _users.remove(u);
                  u.dispose();
                }),
              ),
            ],
          ),
        Align(
          alignment: Alignment.centerLeft,
          child: OutlinedButton.icon(onPressed: () => setState(() => _users.add(_User(const {}))), icon: const Icon(Icons.add), label: const Text('User')),
        ),
      ],
    );
  }

  Widget _clientsSection() {
    final nx = Nx.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const Hint('Checked in order. When there is an "allow" rule, every other address is denied at the end.'),
        for (final x in _clients)
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              SizedBox(width: 110, child: Pick<String>('Rule', x.directive, const [('allow', 'allow'), ('deny', 'deny')], (d) => setState(() => x.directive = d))),
              const Gap.h(8),
              Expanded(child: Field('Address', x.address, hint: '10.0.0.0/8, 203.0.113.7 or all', mono: true)),
              IconButton(
                icon: Icon(Icons.close, color: nx.bad),
                tooltip: 'Remove',
                onPressed: () => setState(() {
                  _clients.remove(x);
                  x.address.dispose();
                }),
              ),
            ],
          ),
        Align(
          alignment: Alignment.centerLeft,
          child: OutlinedButton.icon(onPressed: () => setState(() => _clients.add(_Client(const {}))), icon: const Icon(Icons.add), label: const Text('Rule')),
        ),
      ],
    );
  }

  // ----- values

  /// The per-host tunnel option as the save sends it (nothing when it was never on).
  Map<String, dynamic>? _tunnelValue() {
    final hasSection = raw ? (!readonly && hostKinds.contains(kind)) : hostKinds.contains(kind);
    if (!hasSection) return null;
    final old = asMap(it['tunnel']);
    if (!_tunnelOn && !truthy(old['on'])) return null;
    if (!_tunnelOn) return {'on': false, 'zoneId': str(old['zoneId']), 'zone': str(old['zone']), 'subdomain': str(old['subdomain']), 'hostname': str(old['hostname'])};
    return {'on': true, ..._tunnelZone.value(), 'overwriteDns': _tunnelZone.overwrite};
  }

  Map<String, dynamic> _values() {
    final tunnel = _tunnelValue();
    Map<String, dynamic> extra(Map<String, dynamic> o) {
      if (tunnel != null) o['tunnel'] = tunnel;
      if (ext) o.addAll({'origin': 'external', 'original': str(it['raw']), 'kind': kind});
      return o;
    }

    String t(String k) => c(k).text;
    if (raw) return extra({'raw': t('raw'), 'rawEdit': true, 'editable': 'raw'});
    final ssl = <String, dynamic>{};
    if (!slim && ['proxy', 'redirect', 'static', 'dead'].contains(kind)) {
      if (ctx.caddy) {
        ssl.addAll({
          'tls': _v['tls'],
          'tlsEmail': t('tlsEmail'),
          'tlsCert': t('tlsCert'),
          'tlsKey': t('tlsKey'),
          'certificate': _v['tls'] == 'custom' ? _v['certificate'] : '',
          'hsts': v('hsts'),
          'hstsSubdomains': v('hstsSubdomains'),
          'snippet': t('snippet'),
        });
      } else {
        ssl.addAll({'certificate': _v['certificate'], 'forceSsl': v('forceSsl'), 'http2': v('http2'), 'hsts': v('hsts'), 'hstsSubdomains': v('hstsSubdomains'), 'snippet': t('snippet')});
      }
      if (ctx.engine == 'openresty') {
        ssl['lua'] = {for (final p in luaPhases.where((p) => p.$1 != 'content' || kind == 'dead')) p.$1: t('lua-${p.$1}')};
      }
    }
    final domainList = splitWords(t('domains'));
    final on = ext ? <String, dynamic>{} : {'enabled': v('enabled')};
    switch (kind) {
      case 'proxy':
        final base = <String, dynamic>{'domains': domainList, 'scheme': _v['scheme'], 'forwardHost': t('forwardHost'), 'forwardPort': t('forwardPort'), ...on, ...ssl};
        if (!slim) base['accessList'] = _v['accessList'];
        if (ctx.caddy) {
          base.addAll({'hostHeader': v('hostHeader'), 'insecureSkipVerify': v('insecureSkipVerify')});
        } else if (!slim) {
          base.addAll({'websockets': v('websockets'), 'blockExploits': v('blockExploits')});
        }
        if (!slim) {
          base['locations'] = [
            for (final l in _locations)
              if (l.path.text.isNotEmpty || l.host.text.isNotEmpty) {'path': l.path.text, 'scheme': l.scheme, 'forwardHost': l.host.text, 'forwardPort': l.port.text, 'snippet': l.snippet.text},
          ];
        }
        return extra(base);
      case 'redirect':
        return extra({
          'domains': domainList,
          'redirectScheme': _v['redirectScheme'],
          'redirectTo': t('redirectTo'),
          'code': _v['code'],
          'preservePath': v('preservePath'),
          if (!ctx.caddy && !slim) 'blockExploits': v('blockExploits'),
          ...on,
          ...ssl,
        });
      case 'static':
        return extra({'domains': domainList, 'root': t('root'), 'index': t('index'), ...on, ...ssl});
      case 'dead':
        return extra({'domains': domainList, ...on, ...ssl});
      case 'tunnel':
        final z = _mainZone.value();
        return {
          ...z,
          'domains': str(z['hostname']).isEmpty ? [] : [z['hostname']],
          'scheme': _v['scheme'],
          'forwardHost': t('forwardHost'),
          'forwardPort': t('forwardPort'),
          'path': t('path').trim(),
          'enabled': v('enabled'),
          'noTLSVerify': v('noTLSVerify'),
          'httpHostHeader': t('httpHostHeader').trim(),
          'originServerName': t('originServerName').trim(),
          'overwriteDns': _mainZone.overwrite,
        };
      case 'stream':
        return {'port': t('port'), 'forwardHost': t('forwardHost'), 'forwardPort': t('forwardPort'), 'tcp': v('tcp'), 'udp': v('udp'), 'enabled': v('enabled')};
      case 'access':
        return {
          'name': it['host'] != null ? str(it['name']) : t('name'),
          'satisfyAny': v('satisfyAny'),
          'passAuth': v('passAuth'),
          'users': [
            for (final u in _users)
              if (u.name.text.trim().isNotEmpty) {'username': u.name.text.trim(), 'password': u.password.text},
          ],
          'clients': [
            for (final x in _clients)
              if (x.address.text.trim().isNotEmpty) {'directive': x.directive, 'address': x.address.text.trim()},
          ],
        };
    }
    return {};
  }

  Future<void> _save(FormPageState form) async {
    final body = _values();
    final urlKind = kind == 'tunnel' ? 'proxy' : kind;
    final item = widget.item;
    try {
      final path = item != null ? '${ctx.base}/proxy/$urlKind/${Uri.encodeComponent(str(item['id']))}' : '${ctx.base}/proxy/$urlKind';
      final res = asMap(await ctx.host.request(context, item != null ? 'PUT' : 'POST', path, body: body));
      final message = str(res['message']).isEmpty ? 'Saved.' : str(res['message']);
      if (!mounted) return;
      if (needsDnsReplace(message)) {
        // the host itself was saved; its tunnel hostname is taken in DNS
        final domains = asList(body['domains']);
        final hostname = raw ? null : (domains.isNotEmpty ? str(domains.first) : str(asMap(body['tunnel'])['hostname']));
        final first = strs(item?['domains']).isEmpty ? hostname : strs(item?['domains']).first;
        Navigator.pop(context, ProxyFormResult('dns', message: message, hostname: first, tunnel: body['tunnel'] == null ? null : asMap(body['tunnel'])));
        return;
      }
      Navigator.pop(context, ProxyFormResult('saved', message: message));
    } catch (e) {
      final msg = '$e';
      if (!mounted) return;
      if (needsDnsReplace(msg) && kind == 'tunnel') {
        Navigator.pop(context, ProxyFormResult('dns', message: msg, hostname: str(body['hostname'])));
        return;
      }
      if (isChanged(msg)) {
        form.setError(
          msg,
          action: TextButton(onPressed: () => Navigator.pop(context, ProxyFormResult('reload')), child: const Text('Refresh')),
        );
      } else {
        form.setError(msg);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final isNew = widget.item == null;
    final title =
        '${readonly
            ? 'View'
            : isNew
            ? 'New'
            : 'Edit'} ${ext ? 'existing ' : ''}${kindLabel[kind] ?? kind}';
    final sections = _sections();
    return FormPage(
      key: _form,
      title: title,
      sections: sections,
      error: widget.error,
      initial: widget.overwrite && kind != 'tunnel' && sections.any((s) => s.$1 == 'tunnel') ? 'tunnel' : null,
      onSave: readonly ? null : _save,
    );
  }
}

// ---------------------------------------------------------------- certificates

/// A new certificate: Let's Encrypt over HTTP or the Cloudflare DNS challenge, or an uploaded one (Caddy: upload only).
class CertForm extends StatefulWidget {
  const CertForm({super.key, required this.ctx, this.domains = const []});
  final ProxyCtx ctx;
  final List<String> domains;
  @override
  State<CertForm> createState() => _CertFormState();
}

class _CertFormState extends State<CertForm> {
  late String type = widget.ctx.caddy ? 'custom' : (widget.domains.any((d) => d.startsWith('*.')) ? 'dns' : 'http');
  late final _domains = TextEditingController(text: widget.domains.join(', '));
  late final _email = TextEditingController(text: str(widget.ctx.settings['email']));
  final _name = TextEditingController();
  final _cert = TextEditingController();
  final _key = TextEditingController();

  @override
  void dispose() {
    for (final c in [_domains, _email, _name, _cert, _key]) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _save(FormPageState form) async {
    final body = {'type': type, 'domains': splitWords(_domains.text), 'email': _email.text, 'name': _name.text, 'cert': _cert.text, 'key': _key.text};
    try {
      final res = asMap(await widget.ctx.host.request(context, 'POST', '${widget.ctx.base}/proxy/certificates', body: body));
      if (mounted) Navigator.pop(context, res);
    } catch (e) {
      form.setError('$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final caddy = widget.ctx.caddy;
    final hasToken = truthy(widget.ctx.settings['hasCloudflareToken']);
    final upload = [
      Field('Name', _name, hint: 'my-cert'),
      Field('Certificate (PEM, with the chain)', _cert, lines: 5, mono: true, hint: '-----BEGIN CERTIFICATE-----'),
      Field('Private key (PEM)', _key, lines: 5, mono: true, hint: '-----BEGIN PRIVATE KEY-----', help: caddy ? 'sent over SSH, readable by caddy only' : 'sent over SSH, stored 0600 on the server'),
    ];
    return FormPage(
      title: 'New certificate',
      saveLabel: caddy ? 'Upload' : 'Create',
      onSave: _save,
      sections: [
        (
          'details',
          'Details',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (caddy) ...[
                const Hint('Caddy gets its own certificates. Upload one here to use it in a host\'s HTTPS tab ("Uploaded certificate").'),
                ...upload,
              ] else ...[
                Choice<String>(type, const [('http', "Let's Encrypt (HTTP)"), ('dns', "Let's Encrypt (Cloudflare DNS)"), ('custom', 'Upload my own')], (x) => setState(() => type = x)),
                if (type != 'custom') ...[
                  Field('Domain names', _domains, lines: 2, mono: true, hint: 'example.com, www.example.com'),
                  Field('E-mail', _email, help: "Let's Encrypt sends expiry notices here"),
                ],
                if (type == 'http') const Hint('The domains must already point to this server, and port 80 must be reachable from the internet.'),
                if (type == 'dns') Hint(hasToken ? 'Uses the saved Cloudflare token. Wildcards (*.example.com) work.' : 'Save a Cloudflare API token in the Setup tab first.', bad: !hasToken),
                if (type == 'custom') ...upload,
              ],
            ],
          ),
        ),
      ],
    );
  }
}

// ---------------------------------------------------------------- Nginx Proxy Manager login

/// npm-login: the login of Neximus's own NPM (a fresh one: the new e-mail and password); npm-connect: the admin
/// login of an NPM the user installed. Pops `login:EMAIL`, `connected:EMAIL` or `needNew:EMAIL\nMESSAGE`.
class NpmForm extends StatefulWidget {
  const NpmForm({super.key, required this.ctx, required this.kind, required this.foreign, this.error, this.email});
  final ProxyCtx ctx;
  final String kind;
  final bool foreign;
  final String? error, email;
  @override
  State<NpmForm> createState() => _NpmFormState();
}

class _NpmFormState extends State<NpmForm> {
  late final _email = TextEditingController(text: widget.email ?? str(widget.ctx.settings['npmEmail']));
  final _password = TextEditingController();
  final _newEmail = TextEditingController();
  final _newPassword = TextEditingController();

  @override
  void dispose() {
    for (final c in [_email, _password, _newEmail, _newPassword]) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _save(FormPageState form) async {
    final ctx = widget.ctx;
    try {
      if (widget.kind == 'npm-login') {
        final res = asMap(
          await ctx.host.request(
            context,
            'POST',
            '${ctx.base}/proxy/npm/login',
            body: {'email': _email.text, 'password': _password.text, 'newEmail': _newEmail.text, 'newPassword': _newPassword.text},
          ),
        );
        if (truthy(res['needNew']) || res['ok'] == false) {
          form.setError(str(res['message']));
          return;
        }
        if (mounted) Navigator.pop(context, 'login:${str(res['email'])}');
      } else {
        final res = asMap(await ctx.host.request(context, 'POST', '${ctx.base}/proxy/npm/connect', body: {'email': _email.text, 'password': _password.text, 'target': str(ctx.target?['id'])}));
        if (!mounted) return;
        if (!truthy(res['ok'])) {
          Navigator.pop(context, 'needNew:${_email.text}\n${str(res['message'])}');
          return;
        }
        Navigator.pop(context, 'connected:${str(res['email'])}');
      }
    } catch (e) {
      form.setError('$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final login = widget.kind == 'npm-login';
    final foreign = widget.foreign;
    return FormPage(
      title: login ? 'Log in to Nginx Proxy Manager' : 'Connect to Nginx Proxy Manager',
      saveLabel: login ? 'Log in' : 'Connect',
      error: widget.error,
      onSave: _save,
      sections: [
        (
          'details',
          'Login',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Hint(
                login
                    ? (foreign
                          ? 'This Nginx Proxy Manager still has its default login, which must be replaced first. Type the current login and the new e-mail and password: Neximus changes them and saves the new ones (encrypted).'
                          : 'A fresh Nginx Proxy Manager has a well-known default login (admin@example.com / changeme) or none at all: Neximus then sets the new e-mail and password below right away. The password is stored encrypted on the Neximus server.')
                    : 'The admin login of this Nginx Proxy Manager. The password is stored encrypted on the Neximus server.',
              ),
              Field('E-mail', _email, hint: login ? (foreign ? 'admin@example.com' : 'leave empty on first run') : null),
              Field('Password', _password, password: true, hint: login ? (foreign ? 'changeme' : 'leave empty on first run') : null),
              if (login) ...[Field('New e-mail', _newEmail, help: 'first run only'), Field('New password', _newPassword, password: true, help: 'first run only, 8+ characters')],
            ],
          ),
        ),
      ],
    );
  }
}
