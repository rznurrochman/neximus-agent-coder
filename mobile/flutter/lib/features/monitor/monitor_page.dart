// The Monitor menu: the machines (web/js/monitor.js: live metrics, history, processes, alerts) and the Guard
// (web/js/guard.js: the resource guard of the Neximus server), as two tabs.
import 'package:flutter/material.dart';

import '../../core/widgets.dart';
import '../access/tab_memory.dart';
import 'guard_view.dart';
import 'monitor_overview.dart';

class MonitorPage extends StatelessWidget {
  const MonitorPage({super.key});

  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: 'Monitor',
      tabs: const [Tab(text: 'Machines', icon: Icon(Icons.monitor_heart_outlined, size: 20)), Tab(text: 'Guard', icon: Icon(Icons.shield_outlined, size: 20))],
      actions: [PageAction(Icons.rule, 'Alert rules', () => AlertRulesPage.open(context))],
      body: const TabMemory(prefKey: 'monitor.tab', child: TabBarView(children: [MonitorOverview(), GuardView()])),
    );
  }
}
