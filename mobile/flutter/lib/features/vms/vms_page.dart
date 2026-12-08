// Virtual machines (web/js/vms.js + vms-avd.js): a switch between the VMs (QEMU and libvirt, on the Neximus server
// or a saved SSH server) and the Android (AVD) Manager of the Neximus server.
import 'package:flutter/material.dart';

import '../../core/prefs.dart';

import 'avd_view.dart';
import 'vms_view.dart';

class VmsPage extends StatefulWidget {
  const VmsPage({super.key});

  @override
  State<VmsPage> createState() => _VmsPageState();
}

class _VmsPageState extends State<VmsPage> {
  /// virtual machines or Android (AVD): remembered (Prefs 'vms.mode')
  String _mode = Prefs.str('vms.mode') == 'avd' ? 'avd' : 'vms';

  @override
  Widget build(BuildContext context) {
    final modeSwitch = PreferredSize(
      preferredSize: const Size.fromHeight(52),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 0, 12, 8),
        child: SizedBox(
          width: double.infinity,
          child: SegmentedButton<String>(
            showSelectedIcon: false,
            segments: const [
              ButtonSegment(value: 'vms', icon: Icon(Icons.computer_outlined), label: Text('Virtual machines', overflow: TextOverflow.ellipsis)),
              ButtonSegment(value: 'avd', icon: Icon(Icons.phone_android), label: Text('Android (AVD)', overflow: TextOverflow.ellipsis)),
            ],
            selected: {_mode},
            onSelectionChanged: (s) {
              setState(() => _mode = s.first);
              Prefs.setStr('vms.mode', s.first);
            },
          ),
        ),
      ),
    );
    return _mode == 'avd' ? AvdView(modeSwitch: modeSwitch) : VmsView(modeSwitch: modeSwitch);
  }
}
