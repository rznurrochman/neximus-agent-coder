// PCs: the target PCs, each with one setup script and a tutorial (wizard), its package / one-time link (QR), the
// connection check that adds it to SSH and to VNC / RDP.
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import '../ssh/remote_call.dart';
import 'access_common.dart';
import 'conns_tab.dart';

const _osHint = {
  'linux': 'Linux: the script finds the desktop itself (GNOME, KDE Plasma 6, Hyprland / Sway, X11, or none) and uses apt, dnf, pacman or zypper.',
  'windows': 'Windows: run as Administrator. Remote Desktop (RDP) needs Windows Pro / Enterprise; on Windows Home pick VNC (TightVNC as a service).',
  'macos': 'macOS: Remote Login (SSH) and Screen Sharing (VNC). A few switches in System Settings must be clicked by hand: the tutorial lists them.',
  'docker': 'Docker: a docker-compose.yml with cloudflared and / or an OpenVPN client container (network_mode: host), for services that already run on that host.',
};

String _deskHint(String os, String desk) {
  if (desk == 'none') return '';
  if (os == 'docker') return 'Docker forwards to the desktop server that already runs on the host.';
  return const {
        'linux/vnc': 'VNC: x11vnc / TigerVNC on X11, wayvnc on Hyprland / Sway (no VNC password there: it listens on localhost and is reached through SSH or the tunnel), a virtual XFCE desktop when nobody is logged in. VNC uses only the first 8 characters of the password.',
        'linux/rdp': 'RDP: GNOME Remote Desktop (with the password above), KRDP on KDE Plasma 6 (finish in System Settings), xrdp on other X11 desktops.',
        'windows/rdp': 'RDP with Network Level Authentication: you log in with the Windows account (no password needed here).',
        'windows/vnc': 'TightVNC as a service, with the password above (8 characters at most).',
        'macos/rdp': 'macOS has no RDP server: pick VNC (Screen Sharing).',
        'macos/vnc': 'Screen Sharing with a VNC password (the password above).',
      }['$os/$desk'] ??
      '';
}

String _enc(String s) => Uri.encodeComponent(s);

class PcsTab extends StatelessWidget {
  const PcsTab({super.key, required this.model});
  final AccessModel model;

  Future<void> _wizard(BuildContext context, Map<String, dynamic>? pc) async {
    final r = await Navigator.of(context).push<Map<String, dynamic>>(MaterialPageRoute(builder: (_) => PcWizardPage(model: model, pc: pc)));
    if (r != null && context.mounted) {
      await model.load();
      if (context.mounted) await _openResult(context, r);
    }
  }

  Future<void> _openResult(BuildContext context, Map<String, dynamic> result, {bool check = false}) async {
    await Navigator.of(context).push(MaterialPageRoute(builder: (_) => PcResultPage(model: model, result: result, startCheck: check)));
    model.load();
  }

  Future<void> _edit(BuildContext context, String id) async {
    final pc = await run(context, () => apiOf(context).get('/api/access/pcs/${_enc(id)}'));
    if (pc is Map && context.mounted) await _wizard(context, pc.cast<String, dynamic>());
  }

  Future<void> _package(BuildContext context, String id) async {
    final r = await run(context, () => apiOf(context).post('/api/access/pcs/${_enc(id)}/package'));
    if (r is Map && context.mounted) await _openResult(context, r.cast<String, dynamic>());
  }

  Future<void> _check(BuildContext context, Map<String, dynamic> pc) => _openResult(
        context,
        {'pcId': pc['id'], 'title': pc['name'], 'secrets': '', 'tutorial': '_Generate the package (Package) to see the tutorial and the script again._', 'script': '', 'scriptName': ''},
        check: true,
      );

  Future<void> _ssh(BuildContext context, String id) async {
    final r = await run(context, () => apiOf(context).post('/api/access/pcs/${_enc(id)}/ssh'));
    if (r is Map && context.mounted) {
      toast(context, '${r['name'] ?? 'The PC'} is in the SSH menu: connect it there.');
      Shell.open(context, 'ssh');
    }
  }

  Future<void> _delete(BuildContext context, Map<String, dynamic> pc) async {
    if (!await confirm(context, 'Forget the PC',
        message: 'Forget ${pc['name']} and its saved VNC / RDP connection? Its tunnel, VPN client and SSH server stay (they are deleted in their own tab / menu).', ok: 'Forget', danger: true)) {
      return;
    }
    if (!context.mounted) return;
    await run(context, () => apiOf(context).delete('/api/access/pcs/${_enc(str(pc, 'id'))}'));
    model.load();
  }

  void _actions(BuildContext context, Map<String, dynamic> p) {
    final id = str(p, 'id');
    final conn = model.conns.where((c) => str(c, 'id') == str(p, 'connId')).firstOrNull;
    showActions(context, title: str(p, 'name'), actions: [
      PageAction(Icons.terminal, 'Open SSH', p['ssh'] == true ? () => _ssh(context, id) : null),
      PageAction(Icons.desktop_windows_outlined, 'Open ${str(p, 'desktop') == 'rdp' ? 'RDP' : 'VNC'}', conn == null ? null : () => openConn(context, conn)),
      PageAction(Icons.public, 'Open web', str(p, 'webUrl').isEmpty ? null : () => launchUrl(Uri.parse(str(p, 'webUrl')), mode: LaunchMode.externalApplication)),
      PageAction(Icons.fact_check_outlined, 'Check connection', () => _check(context, p)),
      PageAction(Icons.inventory_2_outlined, 'Package (generate the script again)', () => _package(context, id)),
      PageAction(Icons.edit_outlined, 'Edit', () => _edit(context, id)),
      PageAction(Icons.drive_file_rename_outline, 'Rename', () async {
        if (await renameItem(context, 'pcs', id, str(p, 'name'))) model.load();
      }),
      PageAction(Icons.delete_outline, 'Delete', () => _delete(context, p), primary: true),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final pcs = model.pcs;
    return AccessList(onRefresh: model.load, children: [
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
        child: Wrap(spacing: 10, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
          FilledButton.icon(onPressed: () => _wizard(context, null), icon: const Icon(Icons.add), label: const Text('New PC')),
          Text('A target PC gets one setup script and a tutorial; once it answers, it is added to SSH and to VNC / RDP.', style: TextStyle(fontSize: 12.5, color: nx.muted)),
        ]),
      ),
      if (pcs.isEmpty)
        const Section(title: 'No target PC yet', children: [
          Hint('New PC asks for its system, how it is reached (Cloudflare Tunnel, OpenVPN, the LAN) and its services, then writes one setup script with a tutorial. Send it to the PC, run it there, then press Check connection.'),
        ]),
      for (final p in pcs)
        Builder(builder: (context) {
          final checked = str(p, 'checked');
          final (state, color) = checked == 'ok'
              ? ('✓ checked ${str(p, 'checkedAt')}', nx.good)
              : checked == 'bad'
                  ? ('✗ last check failed ${str(p, 'checkedAt')}', nx.bad)
                  : ('not checked yet', nx.muted);
          final id = str(p, 'id');
          final conn = model.conns.where((c) => str(c, 'id') == str(p, 'connId')).firstOrNull;
          final line = [str(p, 'osLabel'), str(p, 'pathLabel'), asStrings(p['services']).join(' · ')].where((x) => x.isNotEmpty).join('  ·  ');
          return AccessCard(
            title: str(p, 'name'),
            state: StatusChip(state, color: color),
            onLongPress: () => _actions(context, p),
            lines: [
              if (line.isNotEmpty) Hint(line),
              if (str(p, 'hostLine').isNotEmpty) Cmd(str(p, 'hostLine')),
            ],
            actions: [
              smallBtn('SSH', p['ssh'] == true ? () => _ssh(context, id) : null, icon: Icons.terminal),
              smallBtn(str(p, 'desktop') == 'rdp' ? 'RDP' : 'VNC', conn == null ? null : () => openConn(context, conn), icon: Icons.desktop_windows_outlined),
              smallBtn('Check', () => _check(context, p), primary: true, icon: Icons.fact_check_outlined),
              IconButton(tooltip: 'More', icon: const Icon(Icons.more_horiz), onPressed: () => _actions(context, p)),
            ],
          );
        }),
      const Gap(80),
    ]);
  }
}

// ---------------------------------------------------------------- wizard

class PcWizardPage extends StatefulWidget {
  const PcWizardPage({super.key, required this.model, this.pc});
  final AccessModel model;
  final Map<String, dynamic>? pc;
  @override
  State<PcWizardPage> createState() => _PcWizardPageState();
}

class _PcWizardPageState extends State<PcWizardPage> {
  late final Map<String, dynamic> w;
  final Map<String, TextEditingController> _t = {};
  bool busy = false;
  String status = '';

  TextEditingController t(String k) => _t.putIfAbsent(k, () => TextEditingController(text: '${w[k] ?? ''}'));

  @override
  void initState() {
    super.initState();
    final pc = widget.pc;
    final cf = widget.model.cf;
    final hasToken = cf['hasToken'] == true;
    final zone = str(pc, 'zoneId').isNotEmpty ? str(pc, 'zoneId') : (hasToken ? str(cf, 'zone') : '');
    final access = asMap(pc?['access']);
    final vpns = widget.model.vpns;
    w = {
      'id': str(pc, 'id'),
      'name': str(pc, 'name'),
      'os': pc?['os'] ?? 'linux',
      'user': str(pc, 'user'),
      'host': str(pc, 'host'),
      'cloudflare': pc == null ? true : pc['cloudflare'] == true,
      'openvpn': pc?['openvpn'] == true,
      'lan': pc?['lan'] == true,
      'ssh': pc == null ? true : pc['ssh'] == true,
      'desktop': pc?['desktop'] ?? 'vnc',
      'deskPassword': '',
      'web': asStrings(pc?['web']).join(', '),
      'subnet': str(pc, 'lanSubnet'),
      'zone': str(pc, 'cfMode') == 'manual' || !hasToken ? '' : zone,
      'domain': str(pc, 'domain'),
      'naming': pc?['naming'] ?? 'nested',
      'emails': asStrings(access['emails']).join(', '),
      'emailDomain': str(access, 'emailDomain'),
      'otp': access['oneTimePin'] == true,
      'vpnId': str(pc, 'vpnId').isNotEmpty ? str(pc, 'vpnId') : (vpns.isEmpty ? '' : str(vpns.first, 'id')),
      'vpnUser': str(pc, 'vpnUser'),
      'vpnPassword': '',
    };
    status = pc != null ? 'Leave the passwords empty to keep the saved ones.' : '';
  }

  @override
  void dispose() {
    for (final c in _t.values) {
      c.dispose();
    }
    super.dispose();
  }

  void set(String k, Object v) => setState(() => w[k] = v);

  Future<void> _generate() async {
    for (final e in _t.entries) {
      w[e.key] = e.value.text;
    }
    setState(() {
      busy = true;
      status = w['cloudflare'] == true && '${w['zone']}'.isNotEmpty ? 'Talking to Cloudflare: tunnel, ingress, DNS, Access, routes…' : '';
    });
    try {
      final r = await apiOf(context).post('/api/access/pcs', w);
      if (!mounted) return;
      for (final n in asStrings(asMap(r)['notes'])) {
        toast(context, n);
      }
      Navigator.pop(context, asMap(r));
    } catch (e) {
      if (!mounted) return;
      setState(() {
        busy = false;
        status = '$e';
      });
    }
  }

  Widget _field(String k, String label, {String? hint, bool obscure = false}) => FieldText(t(k), label, hint: hint, obscure: obscure);

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final cf = widget.model.cf;
    final hasToken = cf['hasToken'] == true;
    final api = '${w['zone']}'.isNotEmpty && hasToken;
    final vpns = widget.model.vpns;
    final vpn = vpns.where((p) => str(p, 'id') == w['vpnId']).firstOrNull;
    final os = '${w['os']}', desk = '${w['desktop']}';
    return Scaffold(
      appBar: AppBar(title: Text(w['id'] == '' ? 'New PC' : 'Edit PC')),
      body: SafeArea(
        top: false,
        child: ListView(padding: EdgeInsets.all(pagePadding(context)), children: [
          MaxWidth(
            max: 760,
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Section(title: '1. The PC', children: [
                _field('name', 'Name', hint: 'Office PC'),
                FieldSelect<String>(
                  label: 'Target OS',
                  value: os,
                  items: const [('linux', 'Linux'), ('windows', 'Windows'), ('macos', 'macOS'), ('docker', 'Docker (any host)')],
                  onChanged: (v) => set('os', v),
                ),
                _field('user', 'Desktop user (SSH login)', hint: 'rina'),
                _field('host', 'LAN address (IP or name)', hint: '192.168.1.20'),
                Hint(_osHint[os] ?? ''),
              ]),
              Section(title: '2. How it is reached', children: [
                FieldCheck('Cloudflare Tunnel', w['cloudflare'] == true, (v) => set('cloudflare', v)),
                FieldCheck('OpenVPN client', w['openvpn'] == true, (v) => set('openvpn', v)),
                FieldCheck('LAN', w['lan'] == true, (v) => set('lan', v)),
                if (w['cloudflare'] == true) ...[
                  const Gap(6),
                  FieldSelect<String>(
                    label: 'Domain (zone)',
                    value: '${w['zone']}',
                    items: [for (final (id, name) in pairs(cf['zones'])) (id, name), ('', 'Manual (no API token): type the domain')],
                    onChanged: (v) => set('zone', v),
                  ),
                  if (!api) _field('domain', 'Domain (manual mode)', hint: 'example.com'),
                  FieldSelect<String>(
                    label: 'Hostname style',
                    value: '${w['naming']}',
                    items: const [('nested', 'Nested: ssh.office.example.com'), ('flat', 'Flat: office-ssh.example.com')],
                    onChanged: (v) => set('naming', v),
                  ),
                  _field('emails', 'Access login: allowed e-mails (optional)', hint: 'me@example.com, you@example.com'),
                  _field('emailDomain', 'or an e-mail domain', hint: 'example.com'),
                  FieldCheck('One-time PIN by e-mail', w['otp'] == true, (v) => set('otp', v)),
                  Hint(
                    '${api ? 'API mode: Neximus creates the tunnel, its hostnames (DNS) and the optional Access login now, and puts the tunnel token in the script.' : 'Manual mode: the package gets cloudflare-tunnel.sh (cloudflared tunnel login / create / route / run) and config.yml; Access logins are then set in the Zero Trust dashboard.'} Nested names (ssh.office.example.com) are not covered by the free Universal SSL certificate (one level only): use Flat names, or an Advanced Certificate / Total TLS.',
                  ),
                ],
                if (w['openvpn'] == true) ...[
                  const Gap(6),
                  FieldSelect<String>(
                    label: 'VPN server (OpenVPN tab)',
                    value: '${w['vpnId']}',
                    items: vpns.isEmpty
                        ? const [('', 'No VPN server yet: make one in the OpenVPN tab')]
                        : [for (final p in vpns) (str(p, 'id'), '${str(p, 'name')} (${str(p, 'host')}:${str(p, 'port')} ${str(p, 'proto')})')],
                    onChanged: (v) => set('vpnId', v),
                  ),
                  _field('vpnUser', 'VPN username (second factor)'),
                  _field('vpnPassword', 'VPN password', obscure: true),
                  Hint(vpn != null
                      ? 'The PC gets a client certificate of ${str(vpn, 'name')} with the fixed address ${str(vpn, 'nextIp')}${vpn['userpass'] == true ? '; this VPN also asks for a username and password' : ''}.'
                      : 'Make a VPN server in the OpenVPN tab first.'),
                ],
              ]),
              Section(title: '3. Services', children: [
                FieldCheck('SSH', w['ssh'] == true, (v) => set('ssh', v)),
                FieldSelect<String>(
                  label: 'Remote desktop',
                  value: desk,
                  items: const [('none', 'None'), ('vnc', 'VNC (port 5900)'), ('rdp', 'RDP (port 3389)')],
                  onChanged: (v) => set('desktop', v),
                ),
                _field('deskPassword', 'Remote desktop password', obscure: true),
                _field('web', 'Web ports', hint: '3000, 8080'),
                _field('subnet', 'Whole LAN (optional)', hint: '192.168.1.0/24'),
                if (_deskHint(os, desk).isNotEmpty) Hint(_deskHint(os, desk)),
              ]),
              const Gap(8),
              if (status.isNotEmpty) Hint(status, color: RegExp(r'^(Leave|Talking)').hasMatch(status) ? nx.muted : nx.bad),
              const Gap(8),
              Align(
                alignment: Alignment.centerRight,
                child: FilledButton.icon(
                  onPressed: busy ? null : _generate,
                  icon: busy ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.auto_fix_high),
                  label: Text(busy ? 'Generating…' : 'Generate'),
                ),
              ),
              const Gap(40),
            ]),
          ),
        ]),
      ),
    );
  }
}

// ---------------------------------------------------------------- result: package, link, check, tutorial

class PcResultPage extends StatefulWidget {
  const PcResultPage({super.key, required this.model, required this.result, this.startCheck = false});
  final AccessModel model;
  final Map<String, dynamic> result;
  final bool startCheck;
  @override
  State<PcResultPage> createState() => _PcResultPageState();
}

class _PcResultPageState extends State<PcResultPage> {
  late Map<String, dynamic> r = widget.result;
  Map<String, dynamic>? link;
  Map<String, dynamic>? check;
  bool protect = false;
  final pass = TextEditingController();
  int ttl = 3600;
  bool linkBusy = false;
  Timer? _checkTimer, _linkTimer;

  String get pcId => str(r, 'pcId');
  String get base => '/api/access/pcs/${_enc(pcId)}';

  @override
  void initState() {
    super.initState();
    _init();
    _checkTimer = pollWhile(this, const Duration(milliseconds: 1500), _pollCheck, () => check?['running'] == true);
    _linkTimer = pollWhile(this, const Duration(seconds: 3), _pollLink, () => link?['active'] == true);
  }

  Future<void> _init() async {
    final api = AppState.instance.api!;
    try {
      final l = asMap(await api.get('$base/link'));
      final c = asMap(await api.get('$base/check'));
      if (!mounted) return;
      setState(() {
        link = l;
        check = (asMaps(c['steps']).isNotEmpty || c['running'] == true) ? c : null;
      });
    } catch (_) {}
    if (widget.startCheck && mounted) _startCheck();
  }

  @override
  void dispose() {
    _checkTimer?.cancel();
    _linkTimer?.cancel();
    pass.dispose();
    if (link?['active'] == true) AppState.instance.api?.delete('$base/link').catchError((_) => null);
    super.dispose();
  }

  Future<void> _startCheck() async {
    final c = await run(context, () => apiOf(context).post('$base/check'));
    if (c is Map && mounted) setState(() => check = c.cast<String, dynamic>());
  }

  Future<void> _pollCheck() async {
    final c = asMap(await AppState.instance.api!.get('$base/check'));
    if (!mounted) return;
    setState(() => check = c);
    if (c['running'] != true) {
      toast(context, c['ok'] == true ? '✓ The PC answers: it is in the SSH menu and in VNC / RDP.' : 'Some checks failed: see the hints.', error: c['ok'] != true);
      widget.model.load();
    }
  }

  Future<void> _pollLink() async {
    final l = asMap(await AppState.instance.api!.get('$base/link'));
    if (mounted) setState(() => link = l);
  }

  String get _passphrase => protect ? pass.text : '';

  Future<void> _link(bool public) async {
    setState(() => linkBusy = true);
    final l = await runRemote(context, () => rawCall('POST', '$base/link', body: {'public': public, 'ttl': ttl, 'passphrase': _passphrase}));
    if (!mounted) return;
    setState(() {
      linkBusy = false;
      if (l is Map) link = l.cast<String, dynamic>();
    });
  }

  Future<void> _stopLink() async {
    final l = await run(context, () => apiOf(context).delete('$base/link'));
    if (l is Map && mounted) setState(() => link = l.cast<String, dynamic>());
  }

  Future<void> _zip() async {
    if (protect && pass.text.runes.length < 8) {
      toast(context, 'Type a passphrase of 8 characters or more.', error: true);
      return;
    }
    final d = await runRemote(context, () => download('$base/download', body: {'kind': 'zip', 'passphrase': _passphrase}, fallbackName: 'neximus.zip'));
    if (d == null || !mounted) return;
    final cmd = d.headers.value('x-decrypt-command');
    await saveOrShare(context, d.data, d.name);
    if (cmd != null && mounted) {
      await showTextDialog(context, 'Protected package', [
        const Text('Open it on the PC with (the passphrase is asked):'),
        const Gap(8),
        MonoBlock(cmd),
        Align(alignment: Alignment.centerRight, child: TextButton.icon(onPressed: () => copyText(context, cmd), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy'))),
      ]);
    }
  }

  Future<void> _saveQr() async {
    final url = str(link, 'url');
    final d = await runRemote(context, () => download('/api/access/qr.png', query: {'scale': 10, 'text': url}, fallbackName: 'neximus-link-qr.png'));
    if (d != null && mounted) await saveOrShare(context, d.data, 'neximus-link-qr.png', mime: 'image/png');
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final api = AppState.instance.api!;
    final l = link;
    final url = str(l, 'url');
    final ck = check;
    final running = ck?['running'] == true;
    return Scaffold(
      appBar: AppBar(title: Text('${str(r, 'title')}: ready', overflow: TextOverflow.ellipsis), actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Done')),
      ]),
      body: SafeArea(
        top: false,
        child: ListView(padding: EdgeInsets.all(pagePadding(context) / 2), children: [
          MaxWidth(
            max: 860,
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              if (str(r, 'secrets').isNotEmpty)
                Card(color: nx.bad.withValues(alpha: 0.12), child: Padding(padding: const EdgeInsets.all(12), child: Text(str(r, 'secrets'), style: TextStyle(color: nx.bad)))),
              Section(title: 'Get it to the PC', children: [
                ActionsWrap(children: [
                  smallBtn('Script', () => downloadAndSave(context, '$base/download', body: {'kind': 'script'}, fallbackName: str(r, 'scriptName')), icon: Icons.description_outlined),
                  smallBtn('Package (.zip)', _zip, primary: true, icon: Icons.archive_outlined),
                ]),
                FieldCheck('Protect with a passphrase', protect, (v) => setState(() => protect = v)),
                if (protect) FieldText(pass, 'Passphrase (8+ characters)', obscure: true),
                const Gap(4),
                Text('One-time link', style: TextStyle(color: nx.text2, fontWeight: FontWeight.w500)),
                Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  DropdownButton<int>(
                    value: ttl,
                    items: const [DropdownMenuItem(value: 600, child: Text('10 min')), DropdownMenuItem(value: 3600, child: Text('1 hour')), DropdownMenuItem(value: 86400, child: Text('24 hours'))],
                    onChanged: (v) => setState(() => ttl = v ?? 3600),
                  ),
                  smallBtn('On the LAN', linkBusy ? null : () => _link(false), icon: Icons.lan_outlined),
                  smallBtn('Public (quick tunnel)', linkBusy ? null : () => _link(true), icon: Icons.cloud_outlined),
                  if (l?['active'] == true) smallBtn('Stop the link', _stopLink, danger: true, context: context),
                ]),
                const Gap(10),
                Wrap(spacing: 14, runSpacing: 10, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  Container(
                    width: 180,
                    height: 180,
                    decoration: BoxDecoration(color: Colors.white, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
                    alignment: Alignment.center,
                    child: url.isEmpty
                        ? Padding(padding: const EdgeInsets.all(12), child: Text('Start a link: its QR code shows here', textAlign: TextAlign.center, style: TextStyle(color: nx.muted, fontSize: 12)))
                        : Image.network(api.uri('/api/access/qr.png', {'text': url}).toString(), headers: api.headers, width: 170, height: 170, filterQuality: FilterQuality.none),
                  ),
                  ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: 420),
                    child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      if (url.isNotEmpty) SelectableText(url, style: const TextStyle(fontFamily: mono, fontSize: 12.5)),
                      Hint(str(l, 'state').isEmpty ? 'Scan the code with the phone or PC that receives the package. The link works once.' : str(l, 'state')),
                      if (url.isNotEmpty)
                        ActionsWrap(children: [
                          smallBtn('Copy the link', () => copyText(context, url), icon: Icons.copy),
                          smallBtn('Save QR', _saveQr, icon: Icons.qr_code_2),
                        ]),
                    ]),
                  ),
                ]),
              ]),
              Section(title: 'Connection check', children: [
                const Hint('Run it after the script ran on the PC. Each step gets ✓ or ✗ with what to do.'),
                ActionsWrap(children: [
                  FilledButton.icon(
                    onPressed: running ? null : _startCheck,
                    icon: running ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.fact_check_outlined),
                    label: Text(running ? 'Checking…' : 'Check connection'),
                  ),
                ]),
                if (ck != null)
                  for (final s in asMaps(ck['steps']))
                    Padding(
                      padding: const EdgeInsets.only(top: 8),
                      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Text('${s['ok'] == true ? '✓' : '✗'} ${str(s, 'label')} — ${str(s, 'detail')}', style: TextStyle(color: s['ok'] == true ? nx.good : nx.bad)),
                        if (str(s, 'hint').isNotEmpty) Hint(str(s, 'hint')),
                      ]),
                    ),
              ]),
              Section(title: 'Tutorial', children: [
                MarkdownBody(data: str(r, 'tutorial'), selectable: true, onTapLink: (_, href, _) {
                  if (href != null) launchUrl(Uri.parse(href), mode: LaunchMode.externalApplication);
                }),
              ]),
              if (str(r, 'script').isNotEmpty)
                Section(
                  title: 'Script: ${str(r, 'scriptName')}',
                  trailing: IconButton(tooltip: 'Copy', icon: const Icon(Icons.copy, size: 18), onPressed: () => copyText(context, str(r, 'script'))),
                  children: [MonoBlock(str(r, 'script'), maxHeight: 420)],
                ),
              const Gap(40),
            ]),
          ),
        ]),
      ),
    );
  }
}
