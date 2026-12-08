// OpenVPN: servers deployed over SSH on a VPS with a PKI made on the Neximus server, their clients (.ovpn, re-issue,
// revoke), users (username/password second factor), status, deploy (dry run, then the steps live), push, export.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'access_common.dart';

String _enc(String s) => Uri.encodeComponent(s);

class VpnTab extends StatelessWidget {
  const VpnTab({super.key, required this.model});
  final AccessModel model;

  Future<void> _dialog(BuildContext context, Map<String, dynamic>? p) async {
    final servers = model.servers;
    if (servers.isEmpty) {
      toast(context, 'Save the VPS in the SSH menu first (a server with a public IP, and root or sudo).', error: true);
      return;
    }
    final v = <String, dynamic>{
      'name': str(p, 'name'),
      'serverId': p == null ? str(servers.first, 'id') : str(p, 'serverId'),
      'host': str(p, 'host'),
      'proto': p?['proto'] ?? 'udp',
      'port': p?['port'] ?? 1194,
      'subnet': p?['subnet'] ?? '10.8.0.0/24',
      'mode': p?['mode'] ?? 'split',
      'routes': asStrings(p?['routes']).join(', '),
      'dns': p == null ? '1.1.1.1, 9.9.9.9' : asStrings(p['dns']).join(', '),
      'keyKind': p?['keyKind'] ?? 'ec',
      'days': p?['days'] ?? 825,
      'clientToClient': p?['clientToClient'] == true,
      'userpass': p?['userpass'] == true,
    };
    final ctl = {for (final k in ['name', 'host', 'port', 'subnet', 'routes', 'dns', 'days']) k: TextEditingController(text: '${v[k]}')};
    final ok = await showForm<bool>(context, title: p == null ? 'New VPN server' : 'Edit VPN server', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, setS) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          FieldText(ctl['name']!, 'Name', hint: 'Home VPN'),
          FieldSelect<String>(
            label: 'SSH server (from the SSH menu)',
            value: '${v['serverId']}',
            items: [for (final s in servers) (str(s, 'id'), '${str(s, 'name')} (${str(s, 'target')})')],
            onChanged: (x) => setS(() => v['serverId'] = x),
          ),
          FieldText(ctl['host']!, "Public address (empty: the server's host)"),
          FieldSelect<String>(label: 'Protocol', value: '${v['proto']}', items: const [('udp', 'UDP (1194)'), ('tcp', 'TCP (443)')], onChanged: (x) => setS(() => v['proto'] = x)),
          FieldText(ctl['port']!, 'Port', number: true),
          FieldText(ctl['subnet']!, 'VPN network'),
          FieldSelect<String>(
            label: 'Traffic',
            value: '${v['mode']}' == 'full' ? 'full' : 'split',
            items: const [('split', 'Split tunnel: only the VPN and the chosen LANs'), ('full', 'Full tunnel: all traffic and DNS')],
            onChanged: (x) => setS(() => v['mode'] = x),
          ),
          FieldText(ctl['routes']!, 'Pushed LAN routes (split)', hint: '192.168.50.0/24'),
          FieldText(ctl['dns']!, 'DNS servers (full)'),
          FieldSelect<String>(label: 'Key type', value: '${v['keyKind']}' == 'rsa' ? 'rsa' : 'ec', items: const [('ec', 'EC P-256'), ('rsa', 'RSA-3072')], onChanged: (x) => setS(() => v['keyKind'] = x)),
          FieldText(ctl['days']!, 'Validity (days)', number: true),
          FieldCheck('Client-to-client', v['clientToClient'] == true, (x) => setS(() => v['clientToClient'] = x)),
          FieldCheck('Username/password as a second factor', v['userpass'] == true, (x) => setS(() => v['userpass'] = x)),
          const Hint(
              'Neximus makes the CA, the server certificate and the tls-crypt key here. The CA key stays encrypted on the server Neximus runs on and never goes to the VPS. The key type and the validity apply to new certificates.'),
          FormButtons(ok: 'Save', onOk: () => Navigator.pop(ctx, true)),
        ]);
      });
    });
    if (ok != true || !context.mounted) return;
    for (final e in ctl.entries) {
      v[e.key] = e.value.text;
    }
    toast(context, p != null ? 'Saving…' : 'Making the certificates…');
    final x = asMap(await run<dynamic>(context, () => apiOf(context).post('/api/access/vpns', {...v, 'id': str(p, 'id')})));
    if (x.isNotEmpty && context.mounted) toast(context, str(x, 'note').isEmpty ? 'Saved' : str(x, 'note'));
    model.load();
  }

  Future<void> _push(BuildContext context, String id) async {
    await run(context, () => apiOf(context).post('/api/access/vpns/${_enc(id)}/push'), done: 'The CRL, the fixed addresses and the users are on the server');
  }

  Future<void> _export(BuildContext context, String id) async {
    if (!await confirm(context, 'Export the install script', message: 'The script holds the server key: run it as root on the VPS, then delete it.', ok: 'Download') || !context.mounted) return;
    await downloadAndSave(context, '/api/access/vpns/${_enc(id)}/export', fallbackName: 'openvpn-server-install.sh');
  }

  Future<void> _status(BuildContext context, String id) async {
    final x = await run(context, () => apiOf(context).post('/api/access/vpns/${_enc(id)}/status'));
    if (x is Map && context.mounted) toast(context, '${x['online']} client(s) connected');
    model.load();
  }

  Future<void> _client(BuildContext context, Map<String, dynamic> p) async {
    final cn = TextEditingController(), ip = TextEditingController(text: str(p, 'nextIp')), lan = TextEditingController();
    var kind = 'device';
    final ok = await showForm<bool>(context, title: 'New VPN client', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, setS) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          FieldText(cn, 'Name (certificate CN)', hint: 'laptop'),
          FieldSelect<String>(label: 'For', value: kind, items: const [('device', 'My device'), ('pc', 'This PC')], onChanged: (x) => setS(() => kind = x)),
          FieldText(ip, 'Fixed IP'),
          FieldText(lan, 'LAN behind this client (iroute)', hint: '192.168.1.0/24'),
          const Hint('My device: a .ovpn for one of your own machines. For a target PC, use New PC in the PCs tab: it makes the PC\'s client by itself.'),
          FormButtons(ok: 'OK', onOk: () => Navigator.pop(ctx, true)),
        ]);
      });
    });
    if (ok != true || !context.mounted) return;
    final x = asMap(await run<dynamic>(context, () => apiOf(context).post('/api/access/vpns/${_enc(str(p, 'id'))}/clients', {'cn': cn.text.trim(), 'kind': kind, 'ip': ip.text.trim(), 'lan': lan.text.trim()})));
    if (x.isNotEmpty && context.mounted) toast(context, str(x, 'note').isEmpty ? 'Made' : str(x, 'note'));
    model.load();
  }

  Future<void> _ovpn(BuildContext context, String id, String cn) async {
    if (!await confirm(context, 'Download the .ovpn', message: 'It holds the private key of this client: keep it on the device it is for.', ok: 'Download') || !context.mounted) return;
    await downloadAndSave(context, '/api/access/vpns/${_enc(id)}/clients/${_enc(cn)}/ovpn', fallbackName: '$cn.ovpn');
  }

  Future<void> _revoke(BuildContext context, String id, String cn, bool reissue) async {
    final q = reissue ? 'Give $cn a new certificate? The old .ovpn stops working; send the new one (or generate the PC\'s package again).' : 'Revoke $cn? It cannot connect any more.';
    if (!await confirm(context, reissue ? 'Re-issue' : 'Revoke', message: q, ok: reissue ? 'Re-issue' : 'Revoke', danger: true) || !context.mounted) return;
    final x = asMap(await run<dynamic>(context, () => apiOf(context).post('/api/access/vpns/${_enc(id)}/clients/${_enc(cn)}/revoke', {'reissue': reissue})));
    if (x.isNotEmpty && context.mounted) {
      if (str(x, 'pushError').isNotEmpty) {
        toast(context, 'Saved, but not pushed to the server: ${str(x, 'pushError')}', error: true);
      } else {
        toast(context, x['pushed'] == true ? 'Done, and pushed to the server' : 'Done (deploy the server to apply it)');
      }
    }
    model.load();
  }

  Future<void> _users(BuildContext context, Map<String, dynamic> p) async {
    final name = TextEditingController(), pw = TextEditingController();
    final users = asStrings(p['users']);
    final ok = await showForm<bool>(context, title: 'VPN users', builder: (ctx) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('Users: ${users.isEmpty ? 'none yet' : users.join(', ')}'),
        const Gap(10),
        FieldText(name, 'Username'),
        FieldText(pw, 'Password', obscure: true),
        const Hint(
            'The server keeps a salted SHA-256 of each password (users.txt, readable by root only). Type an existing name to change its password; an empty password removes the user.'),
        FormButtons(ok: 'Save', onOk: () => Navigator.pop(ctx, true)),
      ]);
    });
    if (ok != true || !context.mounted) return;
    final x = asMap(await run<dynamic>(context, () => apiOf(context).post('/api/access/vpns/${_enc(str(p, 'id'))}/users', {'name': name.text.trim(), 'password': pw.text})));
    if (str(x, 'pushError').isNotEmpty && context.mounted) toast(context, 'Saved, but not pushed: ${str(x, 'pushError')}', error: true);
    model.load();
  }

  Future<void> _delete(BuildContext context, Map<String, dynamic> p) async {
    if (!await confirm(context, 'Forget the VPN server',
            message: 'Forget ${str(p, 'name')} and its certificates? The server keeps running on the VPS until you stop it there.', ok: 'Forget', danger: true) ||
        !context.mounted) {
      return;
    }
    await run(context, () => apiOf(context).delete('/api/access/vpns/${_enc(str(p, 'id'))}'));
    model.load();
  }

  void _more(BuildContext context, Map<String, dynamic> p) {
    final id = str(p, 'id');
    showActions(context, title: str(p, 'name'), actions: [
      PageAction(Icons.rocket_launch_outlined, 'Deploy…', () => _deploy(context, id)),
      PageAction(Icons.upload_outlined, 'Push clients', () => _push(context, id)),
      PageAction(Icons.download_outlined, 'Export install script', () => _export(context, id)),
      PageAction(Icons.monitor_heart_outlined, 'Status', () => _status(context, id)),
      PageAction(Icons.person_add_alt, '+ Client', () => _client(context, p)),
      PageAction(Icons.group_outlined, 'Users', p['userpass'] == true ? () => _users(context, p) : null),
      PageAction(Icons.edit_outlined, 'Edit', () => _dialog(context, p)),
      PageAction(Icons.drive_file_rename_outline, 'Rename', () async {
        if (await renameItem(context, 'vpns', id, str(p, 'name'))) model.load();
      }),
      PageAction(Icons.delete_outline, 'Delete', () => _delete(context, p), primary: true),
    ]);
  }

  Future<void> _deploy(BuildContext context, String id) async {
    await Navigator.of(context).push(MaterialPageRoute(builder: (_) => DeployPage(vpnId: id)));
    model.load();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final t = model.tools;
    final ov = t?['openvpn'];
    final ovText = ov is String && ov.isNotEmpty ? ov.split(RegExp(r'\s+')).take(2).join(' ') : 'openvpn missing';
    return AccessList(onRefresh: model.load, children: [
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
        child: Wrap(spacing: 10, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
          FilledButton.icon(onPressed: () => _dialog(context, null), icon: const Icon(Icons.add), label: const Text('New VPN server')),
          Text('This server: $ovText (not needed: the VPN runs on your VPS)', style: TextStyle(fontSize: 12.5, color: nx.muted)),
        ]),
      ),
      if (model.vpns.isEmpty)
        const Section(title: 'No VPN server yet', children: [
          Hint('A VPS with a public IP (saved in the SSH menu) becomes the meeting point: Neximus makes the certificates here, deploys OpenVPN over SSH, and gives each PC and each of your devices a .ovpn file.'),
        ]),
      for (final p in model.vpns) _card(context, nx, p),
      const Gap(60),
    ]);
  }

  Widget _card(BuildContext context, Nx nx, Map<String, dynamic> p) {
    final id = str(p, 'id');
    final status = asMap(p['status']);
    final online = asMaps(status['online']);
    final line = [
      'on ${p['serverName'] ?? '(server deleted)'}',
      '${str(p, 'host')}:${str(p, 'port')} ${str(p, 'proto').toUpperCase()}',
      '${str(p, 'subnet')} ${str(p, 'mode') == 'full' ? 'full tunnel' : 'split tunnel'}',
      str(p, 'keyKind') == 'rsa' ? 'RSA-3072' : 'EC P-256',
      if (p['clientToClient'] == true) 'client-to-client',
      if (p['userpass'] == true) 'username/password',
      'CA valid ${p['caDaysLeft'] ?? 0} days',
    ].join(' · ');
    final deployed = str(p, 'deployedAt');
    return AccessCard(
      title: str(p, 'name'),
      state: StatusChip(deployed.isNotEmpty ? 'deployed ${deployed.split('T').first}' : 'not deployed', color: deployed.isNotEmpty ? nx.good : nx.muted),
      onLongPress: () => _more(context, p),
      lines: [
        Hint(line),
        if (str(status, 'error').isNotEmpty) Hint('Status: ${str(status, 'error')}', color: nx.bad),
        for (final c in asMaps(p['clients'])) _client0(context, nx, id, c, online),
      ],
      actions: [
        smallBtn('Deploy…', () => _deploy(context, id), primary: true, icon: Icons.rocket_launch_outlined),
        smallBtn('+ Client', () => _client(context, p)),
        smallBtn('Status', () => _status(context, id)),
        IconButton(tooltip: 'More', icon: const Icon(Icons.more_horiz), onPressed: () => _more(context, p)),
      ],
    );
  }

  Widget _client0(BuildContext context, Nx nx, String vpnId, Map<String, dynamic> c, List<Map<String, dynamic>> online) {
    final cn = str(c, 'cn');
    final o = online.where((x) => str(x, 'cn') == cn).firstOrNull;
    final revoked = c['revoked'] == true;
    final (state, color) = revoked
        ? ('revoked', nx.muted)
        : o != null
            ? ('● online ${str(o, 'virt')} · from ${str(o, 'real')} · ↓${str(o, 'tx')} ↑${str(o, 'rx')} · since ${str(o, 'since')}', nx.good)
            : ('${str(c, 'fixedIp').isEmpty ? 'pool address' : str(c, 'fixedIp')}${c['daysLeft'] != null ? ' · ${c['daysLeft']} days left' : ''}', nx.muted);
    return Container(
      margin: const EdgeInsets.only(top: 8),
      padding: const EdgeInsets.fromLTRB(10, 6, 4, 6),
      decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(8)),
      child: Row(children: [
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Wrap(spacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
              Text(cn, style: const TextStyle(fontWeight: FontWeight.w600)),
              Text(str(c, 'kind') == 'pc' ? 'PC' : 'my device', style: TextStyle(fontSize: 12, color: nx.muted)),
            ]),
            Text(state, style: TextStyle(fontSize: 12, color: color)),
          ]),
        ),
        if (!revoked)
          PopupMenuButton<String>(
            tooltip: 'Client actions',
            onSelected: (a) {
              if (a == 'ovpn') _ovpn(context, vpnId, cn);
              if (a == 'reissue') _revoke(context, vpnId, cn, true);
              if (a == 'revoke') _revoke(context, vpnId, cn, false);
            },
            itemBuilder: (_) => [
              const PopupMenuItem(value: 'ovpn', child: Text('Download .ovpn')),
              const PopupMenuItem(value: 'reissue', child: Text('Re-issue')),
              PopupMenuItem(value: 'revoke', child: Text('Revoke', style: TextStyle(color: nx.bad))),
            ],
          ),
      ]),
    );
  }
}

/// The deploy of a VPN server: the dry run (steps + files), then Run with the steps' states and the log, live.
class DeployPage extends StatefulWidget {
  const DeployPage({super.key, required this.vpnId});
  final String vpnId;
  @override
  State<DeployPage> createState() => _DeployPageState();
}

class _DeployPageState extends State<DeployPage> {
  Map<String, dynamic>? preview;
  Map<String, dynamic>? state;
  Object? error;
  Timer? _timer;
  bool starting = false;

  String get base => '/api/access/vpns/${_enc(widget.vpnId)}/deploy';

  @override
  void initState() {
    super.initState();
    _load();
    _timer = pollWhile(this, const Duration(milliseconds: 1500), _poll, () => state?['running'] == true);
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    final api = AppState.instance.api!;
    try {
      final p = asMap(await api.get(base));
      final s = asMap(await api.get('$base/state'));
      if (!mounted) return;
      setState(() {
        preview = p;
        state = asStrings(s['titles']).isNotEmpty ? s : null;
        error = null;
      });
    } catch (e) {
      if (mounted) setState(() => error = e);
    }
  }

  Future<void> _poll() async {
    final s = asMap(await AppState.instance.api!.get('$base/state'));
    if (!mounted) return;
    setState(() => state = s);
    if (s['running'] != true) {
      if (s['ok'] == true) toast(context, '✓ The VPN server runs');
      if (str(s, 'error').isNotEmpty) toast(context, str(s, 'error'), error: true);
    }
  }

  Future<void> _run() async {
    setState(() => starting = true);
    final s = await run(context, () => apiOf(context).post(base));
    if (!mounted) return;
    setState(() {
      starting = false;
      if (s is Map) state = s.cast<String, dynamic>();
    });
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final p = preview;
    final s = state;
    final running = s?['running'] == true;
    return Scaffold(
      appBar: AppBar(title: Text(p == null ? 'Deploy' : str(p, 'title'), overflow: TextOverflow.ellipsis), actions: [
        Padding(
          padding: const EdgeInsets.only(right: 8),
          child: FilledButton.icon(
            onPressed: p == null || running || starting ? null : _run,
            icon: running || starting ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.play_arrow),
            label: Text(running ? 'Deploying…' : 'Run'),
          ),
        ),
      ]),
      body: SafeArea(
        top: false,
        child: error != null
            ? ErrorView(error: error!, onRetry: _load)
            : p == null
                ? const LoadingView()
                : ListView(padding: EdgeInsets.all(pagePadding(context) / 2), children: [
                    MaxWidth(
                      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                        Section(title: 'Steps', children: [
                          for (final (i, step) in asStrings(p['steps']).indexed)
                            Builder(builder: (context) {
                              final k = asStrings(s?['states']).elementAtOrNull(i) ?? 'pending';
                              final (mark, color) = switch (k) { 'ok' => ('✓', nx.good), 'bad' => ('✗', nx.bad), 'running' => ('◐', nx.warn), _ => ('○', nx.muted) };
                              return Padding(padding: const EdgeInsets.symmetric(vertical: 3), child: Text('$mark ${i + 1}. $step', style: TextStyle(color: color)));
                            }),
                          if (s?['ok'] == true) Padding(padding: const EdgeInsets.only(top: 8), child: Text('✓ Deployed: the VPN server runs', style: TextStyle(color: nx.good))),
                          if (str(s, 'error').isNotEmpty) Padding(padding: const EdgeInsets.only(top: 8), child: Text('✗ ${str(s, 'error')}', style: TextStyle(color: nx.bad))),
                        ]),
                        Section(title: str(s, 'log').isNotEmpty ? 'Log' : 'Dry run', children: [
                          MonoBlock(str(s, 'log').isNotEmpty ? str(s, 'log') : str(p, 'preview')),
                        ]),
                        const Gap(40),
                      ]),
                    ),
                  ]),
      ),
    );
  }
}
