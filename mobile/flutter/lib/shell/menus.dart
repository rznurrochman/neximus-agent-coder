// Every menu of the app (the desktop's 31), its group, icon and page. The shell (home.dart) builds the navigation from
// this list; each page lives in lib/features/<key>/.
import 'package:flutter/material.dart';

import '../features/access/access_page.dart';
import '../features/accounts/accounts_page.dart';
import '../features/api/api_page.dart';
import '../features/code/code_page.dart';
import '../features/cron/cron_page.dart';
import '../features/debug/debug_page.dart';
import '../features/devtoys/devtoys_page.dart';
import '../features/docker/docker_page.dart';
import '../features/files/files_page.dart';
import '../features/firewall/firewall_page.dart';
import '../features/git/git_page.dart';
import '../features/help/help_page.dart';
import '../features/keys/keys_page.dart';
import '../features/konsole/konsole_page.dart';
import '../features/monitor/monitor_page.dart';
import '../features/nosql/nosql_page.dart';
import '../features/notes/notes_page.dart';
import '../features/podman/podman_page.dart';
import '../features/proxy/proxy_page.dart';
import '../features/publish/publish_page.dart';
import '../features/quality/quality_page.dart';
import '../features/services/services_page.dart';
import '../features/settings/settings_page.dart';
import '../features/sites/sites_page.dart';
import '../features/sql/sql_page.dart';
import '../features/ssh/ssh_page.dart';
import '../features/tasks/tasks_page.dart';
import '../features/tools/tools_page.dart';
import '../features/vault/vault_page.dart';
import '../features/vms/vms_page.dart';
import '../features/workspace/workspace_page.dart';
import '../offline/vault_gate.dart';

class Menu {
  const Menu(this.key, this.title, this.icon, this.group, this.color, this.builder);
  final String key, title, group;
  final IconData icon;
  final Color color;
  final WidgetBuilder builder;
}

const groups = ['Agents', 'Remote', 'Containers', 'System', 'Web', 'Development', 'App'];

final List<Menu> menus = [
  Menu('agents', 'Workspace', Icons.smart_toy_outlined, 'Agents', const Color(0xFF6EA2FF), (_) => const WorkspacePage()),
  Menu('konsole', 'Konsole', Icons.terminal, 'Agents', const Color(0xFF34D399), (_) => const KonsolePage()),
  Menu('accounts', 'Accounts', Icons.group_outlined, 'Agents', const Color(0xFFFB923C), (_) => const AccountsPage()),
  Menu('notes', 'Notes', Icons.sticky_note_2_outlined, 'Agents', const Color(0xFFFBBF24), (_) => const NotesPage()),
  Menu('ssh', 'SSH', Icons.dns_outlined, 'Remote', const Color(0xFF2DD4BF), (_) => const SshPage()),
  Menu('keys', 'SSH Keys', Icons.key_outlined, 'Remote', const Color(0xFFF59E0B), (_) => const KeysPage()),
  // (offline, the Vault opens from the phone's copy after the fingerprint / PIN: lib/offline/vault_gate.dart)
  Menu('vault', 'Vault', Icons.lock_outline, 'Remote', const Color(0xFF22C55E), (_) => const VaultOfflineGate(child: VaultPage())),
  Menu('files', 'Files', Icons.folder_outlined, 'Remote', const Color(0xFFEAB308), (_) => const FilesPage()),
  Menu('access', 'Remote Access', Icons.cast_connected_outlined, 'Remote', const Color(0xFFF97316), (_) => const AccessPage()),
  Menu('docker', 'Docker', Icons.directions_boat_outlined, 'Containers', const Color(0xFF38BDF8), (_) => const DockerPage()),
  Menu('podman', 'Podman', Icons.view_in_ar_outlined, 'Containers', const Color(0xFFA78BFA), (_) => const PodmanPage()),
  Menu('vms', 'Virtual machines', Icons.computer_outlined, 'Containers', const Color(0xFFF472B6), (_) => const VmsPage()),
  Menu('services', 'Services', Icons.settings_suggest_outlined, 'System', const Color(0xFF60A5FA), (_) => const ServicesPage()),
  Menu('cron', 'Cron Jobs', Icons.schedule, 'System', const Color(0xFFFACC15), (_) => const CronPage()),
  Menu('firewall', 'Firewall', Icons.local_fire_department_outlined, 'System', const Color(0xFFEF4444), (_) => const FirewallPage()),
  Menu('monitor', 'Monitor', Icons.monitor_heart_outlined, 'System', const Color(0xFF34D399), (_) => const MonitorPage()),
  Menu('tasks', 'Background tasks', Icons.task_alt, 'System', const Color(0xFF818CF8), (_) => const TasksPage()),
  Menu('proxy', 'Proxy', Icons.alt_route, 'Web', const Color(0xFF06B6D4), (_) => const ProxyPage()),
  Menu('sites', 'Sites', Icons.public, 'Web', const Color(0xFF3B82F6), (_) => const SitesPage()),
  Menu('publish', 'Publish', Icons.rocket_launch_outlined, 'Web', const Color(0xFF10B981), (_) => const PublishPage()),
  Menu('code', 'Code', Icons.code, 'Development', const Color(0xFF6EA2FF), (_) => const CodePage()),
  Menu('debug', 'Debug', Icons.bug_report_outlined, 'Development', const Color(0xFFF87171), (_) => const DebugPage()),
  Menu('git', 'Git', Icons.merge_type, 'Development', const Color(0xFFF97316), (_) => const GitPage()),
  Menu('quality', 'Quality', Icons.verified_outlined, 'Development', const Color(0xFF4ADE80), (_) => const QualityPage()),
  Menu('sql', 'SQL', Icons.storage, 'Development', const Color(0xFF38BDF8), (_) => const SqlPage()),
  Menu('nosql', 'Redis & MongoDB', Icons.data_object, 'Development', const Color(0xFFEF4444), (_) => const NosqlPage()),
  Menu('api', 'API', Icons.http, 'Development', const Color(0xFFA78BFA), (_) => const ApiPage()),
  Menu('devtoys', 'DevToys', Icons.handyman_outlined, 'Development', const Color(0xFFFBBF24), (_) => const DevtoysPage()),
  Menu('tools', 'Tools', Icons.build_outlined, 'Development', const Color(0xFF94A3B8), (_) => const ToolsPage()),
  Menu('settings', 'Settings', Icons.settings_outlined, 'App', const Color(0xFF94A3B8), (_) => const SettingsPage()),
  Menu('help', 'Help', Icons.help_outline, 'App', const Color(0xFF6EA2FF), (_) => const HelpPage()),
];

Menu menuOf(String key) => menus.firstWhere((m) => m.key == key, orElse: () => menus.first);
