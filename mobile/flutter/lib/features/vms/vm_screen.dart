// The screen of a VM: its VNC proxied by the server over /ws/vms/screen (pages_infra/vms.rs screen_ws), drawn by the
// app's RFB viewer (lib/features/access/vnc/vnc_view.dart, shared with Remote Access). The only place of this menu
// that uses it.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../access/vnc/vnc_view.dart';
import 'vm_controller.dart';

class VmScreen extends StatelessWidget {
  const VmScreen({super.key, required this.c, required this.v});
  final VmController c;
  final J v;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final def = asMap(v['def']);
    if (def['display'] == 'none') {
      return const EmptyState(icon: Icons.desktop_access_disabled_outlined, title: 'No display', message: 'This VM has no display (Settings › Display): use its serial console.');
    }
    if (v['running'] != true) {
      return const EmptyState(icon: Icons.desktop_windows_outlined, title: 'The VM is not running', message: 'Start the VM to see its screen.');
    }
    final query = {'host': c.hostId, 'key': str(v['key'])};
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Material(
        color: nx.panel2,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 2, 4, 2),
          child: Row(children: [
            Expanded(child: Text('${v['name']} · VNC', style: TextStyle(color: nx.muted, fontSize: 12.5), overflow: TextOverflow.ellipsis)),
            IconButton(
              tooltip: 'Full screen',
              icon: const Icon(Icons.fullscreen),
              onPressed: () => Navigator.of(context).push(MaterialPageRoute(
                builder: (_) => NxPage(title: str(v['name']), subtitle: 'Screen', body: VncView(path: '/ws/vms/screen', query: query, title: str(v['name']))),
              )),
            ),
          ]),
        ),
      ),
      const Gap(2),
      Expanded(child: KeyedSubtree(key: ValueKey('${c.hostId}|${v['key']}'), child: VncView(path: '/ws/vms/screen', query: query, title: str(v['name'])))),
    ]);
  }
}
