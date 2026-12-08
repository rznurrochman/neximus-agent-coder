// Settings > This phone: whether the phone keeps the server's SSH hosts with their passwords and keys, for direct
// SSH while the server is offline (lib/offline/ssh/offline_ssh.dart), how fresh that copy is, and "Sync now".
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../features/settings/common.dart';
import 'offline_ssh.dart';

class OfflineSshSettings extends StatefulWidget {
  const OfflineSshSettings({super.key});
  @override
  State<OfflineSshSettings> createState() => _OfflineSshSettingsState();
}

class _OfflineSshSettingsState extends State<OfflineSshSettings> {
  bool _on = OfflineSsh.enabled;

  Future<void> _set(bool on) async {
    if (!on &&
        !await confirm(context, 'Delete the SSH hosts on this phone?',
            message: 'Their passwords and keys are deleted from the phone now. While the server is offline, the SSH menus then show only what was kept of them, without connecting.',
            ok: 'Delete', danger: true)) {
      return;
    }
    setState(() => _on = on);
    await OfflineSsh.setEnabled(on);
    if (mounted && on) _report(OfflineSsh.state.value.error, 'SSH hosts saved on this phone');
  }

  Future<void> _sync() async {
    final e = await OfflineSsh.sync();
    if (mounted) _report(e, 'SSH hosts synced');
  }

  void _report(String? error, String done) => toast(context, error ?? done, error: error != null);

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ValueListenableBuilder<SshSyncState>(
      valueListenable: OfflineSsh.state,
      builder: (context, s, _) => Section(title: 'Offline SSH', children: [
        SwitchListTile(
          contentPadding: EdgeInsets.zero,
          title: const Text('Keep SSH hosts and their passwords/keys on this phone for offline use'),
          subtitle: const Text('While the server is offline, the phone connects to them itself: SSH terminal, Files, Services, Cron Jobs, Firewall, Docker, Podman and Monitor.'),
          value: _on,
          onChanged: _set,
        ),
        if (_on) ...[
          Text(
            s.busy
                ? 'Syncing…'
                : s.at == null
                    ? 'Not synced yet.'
                    : '${s.hosts} host${s.hosts == 1 ? '' : 's'}, synced ${ago(s.at!.millisecondsSinceEpoch)}.',
            style: TextStyle(color: nx.text2, fontSize: 13),
          ),
          if (s.error != null) Padding(padding: const EdgeInsets.only(top: 4), child: Text(s.error!, style: TextStyle(color: nx.bad, fontSize: 13))),
          Buttons([OutlinedButton.icon(onPressed: s.busy ? null : _sync, icon: const Icon(Icons.sync), label: const Text('Sync now'))]),
          const Gap(6),
          const Hint('Encrypted on the phone (Android Keystore). Offline, the fingerprint, face or PIN is asked once before they are used. Synced at the start and every 30 minutes while the app is open.'),
        ],
      ]),
    );
  }
}
