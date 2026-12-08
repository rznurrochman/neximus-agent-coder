// Settings: what the web UI's Settings dialog has for the server (web/index.html #settings-dialog, web/js/app.js,
// clis.js, projects.js, backup.js, sudo.js, mobile.js) plus this phone's own settings, in tabs:
// - This phone: theme, notifications per kind, app lock, the paired server (rescan, disconnect), the app's version;
// - Terminal: the default shell, the prompt style, the terminal's colours, font and size (PUT /api/settings);
// - Agent CLIs: install / update the AI CLIs in a terminal of the server (/api/clis, /ws/install);
// - Projects: the projects folders of the server (/api/projects-folders);
// - Phones: pair a phone (QR of /api/devices/pair-code), the paired devices (/api/devices), the APK of the server;
// - Server: sudo, backup & restore, shut down, version, about.
import 'package:flutter/material.dart';

import '../../core/widgets.dart';
import '../code/remember_tab.dart';
import 'clis_tab.dart';
import 'devices_tab.dart';
import 'general_tab.dart';
import 'phone_tab.dart';
import 'projects_tab.dart';
import 'server_tab.dart';

class SettingsPage extends StatelessWidget {
  const SettingsPage({super.key});

  @override
  Widget build(BuildContext context) => const NxPage(
        title: 'Settings',
        tabs: [
          Tab(text: 'This phone'),
          Tab(text: 'Terminal'),
          Tab(text: 'Agent CLIs'),
          Tab(text: 'Projects'),
          Tab(text: 'Phones'),
          Tab(text: 'Server'),
        ],
        body: RememberTab(
          prefKey: 'settings.tab',
          child: TabBarView(children: [
          PhoneTab(),
          GeneralTab(),
          ClisTab(),
          ProjectsTab(),
          DevicesTab(),
          ServerTab(),
        ]),
        ),
      );
}
