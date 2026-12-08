// Remote Access: reach a PC that has no public IP, and open it (web/js/access.js, src/server/pages_access/access.rs).
// Tabs: PCs (a setup-script wizard per target PC, its package / one-time link with QR, the connection check),
// Cloudflare Tunnel (API token, tunnels with live status, ingress, rotate, install command, manual config, bulk
// delete), OpenVPN (servers deployed over SSH, clients and their .ovpn, users, status), VNC / RDP (saved
// connections: VNC opens in the app's own viewer, RDP as a .rdp file for this phone's client).
import 'package:flutter/material.dart';

import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'access_common.dart';
import 'cf_tab.dart';
import 'conns_tab.dart';
import 'pcs_tab.dart';
import 'tab_memory.dart';
import 'vpn_tab.dart';

class AccessPage extends StatefulWidget {
  const AccessPage({super.key});

  @override
  State<AccessPage> createState() => _AccessPageState();
}

class _AccessPageState extends State<AccessPage> {
  final model = AccessModel();

  @override
  void initState() {
    super.initState();
    model.load();
  }

  @override
  void dispose() {
    model.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: 'Remote Access',
      tabs: const [Tab(text: 'PCs'), Tab(text: 'Cloudflare Tunnel'), Tab(text: 'OpenVPN'), Tab(text: 'VNC / RDP')],
      actions: [
        PageAction(Icons.refresh, 'Read the tools, the tunnels and their status again', () => model.load(refresh: true), primary: true),
      ],
      body: TabMemory(
        prefKey: 'access.tab',
        child: ListenableBuilder(
          listenable: model,
          builder: (context, _) {
            if (model.data == null) {
              if (model.error != null) return ErrorView(error: model.error!, onRetry: model.load);
              return const LoadingView();
            }
            return Column(children: [
              _Summary(model: model),
              if (model.loading) const LinearProgressIndicator(minHeight: 2),
              Expanded(
                child: TabBarView(children: [
                  PcsTab(model: model),
                  CfTab(model: model),
                  VpnTab(model: model),
                  ConnsTab(model: model),
                ]),
              ),
            ]);
          },
        ),
      ),
    );
  }
}

/// The chips above the tabs: PCs checked, tunnels healthy, VPN clients online, connections, the tools.
class _Summary extends StatelessWidget {
  const _Summary({required this.model});
  final AccessModel model;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final pcs = model.pcs;
    final tunnels = asMaps(model.cf['tunnels']);
    final ok = pcs.where((p) => str(p, 'checked') == 'ok').length;
    final healthy = tunnels.where((t) => str(t, 'status') == 'healthy').length;
    final online = model.vpns.fold<int>(0, (n, p) => n + asMaps(asMap(p['status'])['online']).length);
    final chips = <(String, Color?)>[
      ('${pcs.length} PCs · $ok checked', null),
      ('$healthy/${tunnels.length} tunnels healthy', tunnels.isNotEmpty && healthy == tunnels.length ? nx.good : null),
      ('${model.vpns.length} VPN servers · $online clients online', null),
      ('${model.conns.length} connections', null),
    ];
    final t = model.tools;
    if (t == null) {
      chips.add(('checking the tools…', null));
    } else {
      for (final (label, on) in [('cloudflared', t['cloudflared'] != null && t['cloudflared'] != false), ('openvpn', t['openvpn'] != null && t['openvpn'] != false), ('openssl', t['openssl'] == true)]) {
        chips.add(('${on ? '✓' : '✗'} $label', on ? nx.good : nx.bad));
      }
    }
    return SizedBox(
      height: 44,
      child: ListView(
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        children: [
          for (final (text, color) in chips) Padding(padding: const EdgeInsets.only(right: 6), child: StatusChip(text, color: color ?? nx.muted)),
        ],
      ),
    );
  }
}
