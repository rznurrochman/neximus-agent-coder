// VNC / RDP: saved connections. VNC opens in the app's own viewer (RFB over /ws/access/vnc, the route opened by the
// server: direct, the VPN address, an SSH tunnel or cloudflared access); RDP as a .rdp file for this phone's Remote
// Desktop client (the server has no RDP-to-web bridge, as on the web).
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'access_common.dart';
import 'vnc/vnc_view.dart';

String _enc(String s) => Uri.encodeComponent(s);

/// Opens a saved connection: VNC in the viewer, RDP as a .rdp file (with the hint its route needs).
Future<void> openConn(BuildContext context, Map<String, dynamic> c) async {
  final route = asMap(c['route']);
  if (str(c, 'kind') == 'rdp') {
    final d = await downloadAndSave(context, '/api/access/conns/${_enc(str(c, 'id'))}/rdp', fallbackName: '${str(c, 'name')}.rdp');
    if (d == null || !context.mounted) return;
    if (str(route, 'type') == 'cloudflared') {
      final cmd = 'cloudflared access rdp --hostname ${str(route, 'hostname')} --url localhost:3389';
      await showTextDialog(context, 'RDP through Cloudflare', [
        const Text('The .rdp file opens localhost:3389. On this device, run first:'),
        const SizedBox(height: 8),
        MonoBlock(cmd),
        Align(alignment: Alignment.centerRight, child: TextButton.icon(onPressed: () => copyText(context, cmd), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy'))),
      ]);
    } else if (str(route, 'type') == 'ssh') {
      await showTextDialog(context, 'RDP through SSH', [
        Text(
            'This connection goes through an SSH tunnel of the server Neximus runs on, which this device does not have: open an SSH tunnel to ${str(c, 'host').isEmpty ? '127.0.0.1' : str(c, 'host')}:${str(c, 'port')} yourself and point the client at it.'),
      ]);
    }
    return;
  }
  await Navigator.of(context).push(MaterialPageRoute(builder: (_) => VncScreenPage(conn: c)));
}

/// A saved VNC connection full page: the viewer, the route in the subtitle, full screen.
class VncScreenPage extends StatefulWidget {
  const VncScreenPage({super.key, required this.conn});
  final Map<String, dynamic> conn;
  @override
  State<VncScreenPage> createState() => _VncScreenPageState();
}

class _VncScreenPageState extends State<VncScreenPage> {
  bool full = false;

  void _full() {
    setState(() => full = !full);
    SystemChrome.setEnabledSystemUIMode(full ? SystemUiMode.immersiveSticky : SystemUiMode.edgeToEdge);
  }

  @override
  void dispose() {
    if (full) SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = widget.conn;
    final view = VncView(
      path: '/ws/access/vnc',
      query: {'id': str(c, 'id')},
      title: str(c, 'name'),
      quality: str(c, 'quality').isEmpty ? 'broadband' : str(c, 'quality'),
      viewOnly: c['viewOnly'] == true,
    );
    return Scaffold(
      appBar: full
          ? null
          : AppBar(
              title: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(str(c, 'name'), overflow: TextOverflow.ellipsis),
                Text(str(c, 'routeLabel'), style: TextStyle(fontSize: 12, color: Nx.of(context).muted, fontFamily: 'Inter'), overflow: TextOverflow.ellipsis),
              ]),
              actions: [IconButton(tooltip: 'Full screen', icon: const Icon(Icons.fullscreen), onPressed: _full)],
            ),
      body: SafeArea(
        top: full,
        child: Stack(children: [
          Positioned.fill(child: view),
          if (full)
            Positioned(
              right: 4,
              top: 52,
              child: IconButton.filledTonal(tooltip: 'Leave full screen', icon: const Icon(Icons.fullscreen_exit), onPressed: _full),
            ),
        ]),
      ),
    );
  }
}

class ConnsTab extends StatelessWidget {
  const ConnsTab({super.key, required this.model});
  final AccessModel model;

  Future<void> _dialog(BuildContext context, Map<String, dynamic>? c) async {
    final route = asMap(c?['route']);
    final v = <String, dynamic>{
      'kind': c?['kind'] ?? 'vnc',
      'route': str(route, 'type').isEmpty ? 'direct' : str(route, 'type'),
      'sshServerId': str(route, 'serverId').isNotEmpty ? str(route, 'serverId') : str(c, 'sshServerId'),
      'quality': str(c, 'quality').isEmpty ? 'broadband' : str(c, 'quality'),
      'viewOnly': c?['viewOnly'] == true,
      'dynamic': c == null ? true : c['dynamic'] == true,
      'clipboard': c == null ? true : c['clipboard'] != false,
    };
    final ctl = {
      'name': TextEditingController(text: str(c, 'name')),
      'host': TextEditingController(text: str(c, 'host')),
      'port': TextEditingController(text: c == null ? '5900' : str(c, 'port')),
      'user': TextEditingController(text: str(c, 'user')),
      'domain': TextEditingController(text: str(c, 'domain')),
      'password': TextEditingController(),
      'hostname': TextEditingController(text: str(route, 'hostname')),
    };
    final qualities = [for (final q in asMaps(model.data?['vncQualities'])) (str(q, 'key'), str(q, 'label'))];
    final ok = await showForm<bool>(context, title: c == null ? 'New connection' : 'Edit connection', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, setS) {
        final rdp = v['kind'] == 'rdp';
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          FieldText(ctl['name']!, 'Name'),
          FieldSelect<String>(
            label: 'Kind',
            value: '${v['kind']}',
            items: const [('vnc', 'VNC (in the app)'), ('rdp', 'RDP (.rdp file)')],
            onChanged: (x) => setS(() {
              v['kind'] = x;
              if (c == null && x == 'rdp' && ctl['port']!.text == '5900') ctl['port']!.text = '3389';
              if (c == null && x == 'vnc' && ctl['port']!.text == '3389') ctl['port']!.text = '5900';
            }),
          ),
          FieldSelect<String>(
            label: 'Route',
            value: '${v['route']}',
            items: const [('direct', 'Direct / LAN'), ('vpn', 'OpenVPN address'), ('ssh', 'SSH tunnel'), ('cloudflared', 'Cloudflare (cloudflared access)')],
            onChanged: (x) => setS(() => v['route'] = x),
          ),
          if (v['route'] != 'cloudflared') ...[
            FieldText(ctl['host']!, 'Host', hint: '192.168.1.20'),
            FieldText(ctl['port']!, 'Port', number: true),
          ],
          if (v['route'] == 'ssh')
            FieldSelect<String>(
              label: 'SSH server (tunnel)',
              value: '${v['sshServerId']}',
              items: [('', '(no SSH server)'), for (final s in model.servers) (str(s, 'id'), '${str(s, 'name')} (${str(s, 'target')})')],
              onChanged: (x) => setS(() => v['sshServerId'] = x),
            ),
          if (v['route'] == 'cloudflared') FieldText(ctl['hostname']!, 'Cloudflare hostname', hint: 'vnc.office.example.com'),
          FieldText(ctl['user']!, 'User (RDP, macOS VNC)'),
          if (rdp) FieldText(ctl['domain']!, 'Domain (RDP)'),
          FieldText(ctl['password']!, c == null ? 'Password' : 'Password (empty: keep)', obscure: true),
          if (!rdp && qualities.isNotEmpty) FieldSelect<String>(label: 'VNC quality', value: '${v['quality']}', items: qualities, onChanged: (x) => setS(() => v['quality'] = x)),
          if (!rdp) FieldCheck('View only', v['viewOnly'] == true, (x) => setS(() => v['viewOnly'] = x)),
          if (rdp) FieldCheck('Dynamic resolution (RDP)', v['dynamic'] == true, (x) => setS(() => v['dynamic'] = x)),
          if (rdp) FieldCheck('Clipboard (RDP)', v['clipboard'] == true, (x) => setS(() => v['clipboard'] = x)),
          const Hint(
              'Direct / LAN and OpenVPN connect to the host as typed (from the server Neximus runs on). SSH tunnel: the host and port as the SSH server sees them (127.0.0.1 for the server itself). Cloudflare: Neximus starts cloudflared access for the hostname on a free local port, and stops it at the end.'),
          FormButtons(ok: 'Save', onOk: () => Navigator.pop(ctx, true)),
        ]);
      });
    });
    if (ok != true || !context.mounted) return;
    final body = {
      for (final e in ctl.entries) e.key: e.value.text,
      ...v,
      'id': str(c, 'id'),
      'gfx': c?['gfx'] ?? 'auto',
      'drive': c?['drive'] ?? '',
    };
    await run(context, () => apiOf(context).post('/api/access/conns', body));
    model.load();
  }

  Future<void> _delete(BuildContext context, Map<String, dynamic> c) async {
    if (!await confirm(context, 'Delete the connection', message: 'Delete ${str(c, 'name')}?', ok: 'Delete', danger: true) || !context.mounted) return;
    await run(context, () => apiOf(context).delete('/api/access/conns/${_enc(str(c, 'id'))}'));
    model.load();
  }

  void _more(BuildContext context, Map<String, dynamic> c) {
    final rdp = str(c, 'kind') == 'rdp';
    showActions(context, title: str(c, 'name'), actions: [
      PageAction(rdp ? Icons.download_outlined : Icons.open_in_new, rdp ? 'Download .rdp' : 'Open', () => openConn(context, c)),
      PageAction(Icons.edit_outlined, 'Edit', () => _dialog(context, c)),
      PageAction(Icons.drive_file_rename_outline, 'Rename', () async {
        if (await renameItem(context, 'conns', str(c, 'id'), str(c, 'name'))) model.load();
      }),
      PageAction(Icons.delete_outline, 'Delete', () => _delete(context, c), primary: true),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return AccessList(onRefresh: model.load, children: [
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
        child: Wrap(spacing: 10, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
          FilledButton.icon(onPressed: () => _dialog(context, null), icon: const Icon(Icons.add), label: const Text('New connection')),
          Text('VNC opens here, in the app (the connection goes through the server Neximus runs on). RDP downloads a .rdp file for the Remote Desktop client of this phone.',
              style: TextStyle(fontSize: 12.5, color: nx.muted)),
        ]),
      ),
      if (model.conns.isEmpty)
        Padding(padding: const EdgeInsets.all(16), child: Text('No saved connection yet: New connection, or a PC of the PCs tab with a remote desktop.', style: TextStyle(color: nx.muted))),
      for (final c in model.conns)
        Builder(builder: (context) {
          final rdp = str(c, 'kind') == 'rdp';
          return AccessCard(
            title: str(c, 'name'),
            leading: StatusChip(rdp ? 'RDP' : 'VNC', color: rdp ? nx.accent2 : nx.good),
            onLongPress: () => _more(context, c),
            lines: [
              Cmd(str(c, 'targetLine')),
              Hint(str(c, 'routeLabel')),
            ],
            actions: [
              smallBtn(rdp ? 'Download .rdp' : 'Open', () => openConn(context, c), primary: true, icon: rdp ? Icons.download_outlined : Icons.desktop_windows_outlined),
              smallBtn('Edit', () => _dialog(context, c)),
              IconButton(tooltip: 'More', icon: const Icon(Icons.more_horiz), onPressed: () => _more(context, c)),
            ],
          );
        }),
      const Gap(60),
    ]);
  }
}
