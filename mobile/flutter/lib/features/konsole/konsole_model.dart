// Konsole's data as the server sends it (GET /api/konsole and the 'konsole' list of /ws/events, both
// crate::views::konsole::web::view): {checking, clis: [{key, label, group, kind, command, args, path}], kinds: {kind:
// label}, hostShell, home, folders: [path], tabs: [{id, name, cli, command, args, cwd, keepShell, theme, order,
// display, status: {state, activity, exitCode...}}], profiles: [{id, name, cli, command, args, cwd, keepShell, theme,
// display}]}.
import 'package:flutter/material.dart';

import '../../core/theme.dart';

typedef Json = Map<String, dynamic>;

/// The groups of the CLIs, in the order of the list (web/js/konsole.js GROUPS).
const koGroups = {'shell': 'Shells', 'agent': 'Agent CLIs', 'tool': 'Tools'};

/// The colours of the groups (data colours, the same in both looks, like the menu icons).
const koGroupColors = {
  'shell': Color(0xFF4ADE80),
  'agent': Color(0xFFA78BFA),
  'tool': Color(0xFF22D3EE),
  'custom': Color(0xFFFBBF24),
};

/// The terminal themes a tab can keep (web/js/themes.js; '' follows Settings).
const koThemes = {
  '': 'Default (Settings)',
  'auto': 'Auto (follow app)',
  'neximus': 'Neximus',
  'neximus-light': 'Neximus Light',
  'one-half-light': 'One Half Light',
  'one-half-dark': 'One Half Dark',
  'dracula': 'Dracula',
  'catppuccin': 'Catppuccin Mocha',
  'tokyo-night': 'Tokyo Night',
  'campbell': 'Campbell (Windows)',
};

/// A read-only view of the server's Konsole state.
class KoData {
  KoData(this.raw);
  final Json raw;

  bool get checking => raw['checking'] == true;
  List<Json> _list(String k) => [for (final v in (raw[k] as List? ?? const [])) if (v is Map) v.cast<String, dynamic>()];
  List<Json> get clis => _list('clis');
  List<Json> get tabs => _list('tabs');
  List<Json> get profiles => _list('profiles');
  Map<String, String> get kinds => {for (final e in ((raw['kinds'] as Map?) ?? const {}).entries) '${e.key}': '${e.value}'};
  String get hostShell => '${raw['hostShell'] ?? ''}';
  String get home => '${raw['home'] ?? ''}';
  List<String> get folders => [for (final f in (raw['folders'] as List? ?? const [])) '$f'];

  Json? cli(String? key) {
    for (final c in clis) {
      if (c['key'] == key) return c;
    }
    return null;
  }

  Json? tab(String? id) {
    for (final t in tabs) {
      if (t['id'] == id) return t;
    }
    return null;
  }

  Json? profile(String? id) {
    for (final p in profiles) {
      if (p['id'] == id) return p;
    }
    return null;
  }

  /// A tab's / profile's colour: its CLI's group.
  Color colorOf(Json item) {
    if (item['cli'] == 'custom') return koGroupColors['custom']!;
    return koGroupColors[cli('${item['cli']}')?['group']] ?? const Color(0xFF94A3B8);
  }

  /// A tab's / profile's name: its own, else the program's.
  String labelOf(Json item) {
    final name = '${item['name'] ?? ''}'.trim();
    if (name.isNotEmpty) return name;
    if (item['cli'] == 'custom') {
      final cmd = '${item['command'] ?? ''}'.trim();
      return cmd.isEmpty ? 'Custom' : cmd.split(RegExp(r'\s+')).first;
    }
    return '${cli('${item['cli']}')?['label'] ?? item['cli'] ?? ''}';
  }
}

/// The fields a tab / profile is launched with (POST /api/konsole/tabs, /profiles).
Json launchOf(Json item) => {
      'cli': item['cli'],
      'command': item['command'] ?? '',
      'args': item['args'] ?? '',
      'cwd': item['cwd'] ?? '~',
      'keepShell': item['keepShell'] == true,
      'theme': item['theme'] ?? '',
      'name': item['name'] ?? '',
    };

Json statusOf(Json tab) => (tab['status'] as Map?)?.cast<String, dynamic>() ?? const {};

/// running or stopping (web/js/ui.js isLive)
bool isLive(Json tab) {
  final s = statusOf(tab)['state'];
  return s == 'running' || s == 'stopping';
}

/// The state words and colour of a tab (konsole.js statusInfo).
({String label, Color color}) statusInfo(BuildContext context, Json tab) {
  final nx = Nx.of(context);
  final s = statusOf(tab);
  switch (s['state']) {
    case 'running':
      return s['activity'] == 'working' ? (label: 'busy', color: nx.good) : (label: 'running', color: nx.accent2);
    case 'stopping':
      return (label: 'stopping…', color: nx.warn);
    case 'exited':
      final code = s['exitCode'];
      return (code == 0 || code == null) ? (label: 'exited', color: nx.muted) : (label: 'exited ($code)', color: nx.bad);
    default:
      return (label: 'not running', color: nx.muted);
  }
}

/// A small round dot of a colour (the type dot of the web UI); pulses nothing (no animation: battery).
class TypeDot extends StatelessWidget {
  const TypeDot(this.color, {super.key, this.size = 10, this.ring});
  final Color color;
  final double size;
  /// a state ring around it (live tabs)
  final Color? ring;
  @override
  Widget build(BuildContext context) => Container(
        width: size,
        height: size,
        decoration: BoxDecoration(
          color: color,
          shape: BoxShape.circle,
          border: ring == null ? null : Border.all(color: ring!, width: 2),
        ),
      );
}
