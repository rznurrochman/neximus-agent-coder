// The Services menu: systemd services and timers of a Linux machine (web/js/linux.js) and Kubernetes
// (web/js/k8s.js), as two tabs.
import 'package:flutter/material.dart';

import '../../core/widgets.dart';
import '../access/tab_memory.dart';
import 'k8s_view.dart';
import 'linux_host.dart';
import 'systemd_view.dart';

class ServicesPage extends StatelessWidget {
  const ServicesPage({super.key});

  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: 'Services',
      tabs: const [Tab(text: 'Services', icon: Icon(Icons.settings_suggest_outlined, size: 20)), Tab(text: 'Kubernetes', icon: Icon(Icons.hub_outlined, size: 20))],
      body: TabMemory(
        prefKey: 'services.tab',
        child: TabBarView(
          physics: const NeverScrollableScrollPhysics(),
          children: [
            LinuxScope(builder: (context, c) => SystemdView(c: c)),
            const K8sView(),
          ],
        ),
      ),
    );
  }
}
