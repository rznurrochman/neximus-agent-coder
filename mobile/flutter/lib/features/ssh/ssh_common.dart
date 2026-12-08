// Shared bits of the SSH menu (servers, SSH Help, VPS Setup): JSON helpers, the server's state words, the open
// terminal tabs, the "Login from the Vault" picker, saving/sharing a text file and picking one.
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:share_plus/share_plus.dart';

import '../../core/app_state.dart';
import '../../core/phone_files.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';

typedef J = Map<String, dynamic>;

J asMap(dynamic v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
List<J> asList(dynamic v) => v is List ? v.whereType<Map>().map((e) => e.cast<String, dynamic>()).toList() : <J>[];
List<String> asStrings(dynamic v) => v is List ? v.map((e) => '$e').toList() : <String>[];
String str(dynamic v) => v == null ? '' : '$v';
bool truthy(dynamic v) => v == true || ['true', 'yes', '1', 'on'].contains('$v'.toLowerCase());

// ---------------------------------------------------------------- servers

bool isSsh(J s) => (s['protocol'] ?? 'ssh') == 'ssh';
J statusOf(J s) => asMap(s['status']);
bool isLive(J s) {
  final st = statusOf(s)['state'];
  return st == 'running' || st == 'stopping';
}

/// user@host:port
String targetOf(J s) {
  final u = str(s['username']);
  final p = str(s['port']);
  return '${u.isEmpty ? '' : '$u@'}${str(s['host'])}${p.isEmpty || p == 'null' ? '' : ':$p'}';
}

const ftpLabels = {'ftp': 'FTP', 'ftps': 'FTPS', 'ftps-implicit': 'FTPS'};

/// The label and colour of an SSH session's state (as the web's sshStatusInfo).
({String label, Color color}) statusInfo(BuildContext context, J server) {
  final nx = Nx.of(context);
  if (!isSsh(server)) {
    final on = asMap(server['files'])['connected'] == true;
    return (label: on ? 'connected' : 'not connected', color: on ? nx.good : nx.muted);
  }
  final st = statusOf(server);
  switch (st['state']) {
    case 'running':
      return (label: st['activity'] == 'working' ? 'connected · busy' : 'connected', color: nx.good);
    case 'stopping':
      return (label: 'disconnecting…', color: nx.warn);
    case 'exited':
      final code = st['exitCode'];
      return code == 0 || code == null ? (label: 'disconnected', color: nx.muted) : (label: 'failed ($code)', color: nx.bad);
    default:
      return (label: 'not connected', color: nx.muted);
  }
}

/// "#22d3ee" → Color.
Color parseHex(String hex, Color fallback) {
  var h = hex.trim().replaceFirst('#', '');
  if (h.length == 3) h = h.split('').map((c) => '$c$c').join();
  if (h.length != 6) return fallback;
  final v = int.tryParse(h, radix: 16);
  return v == null ? fallback : Color(0xFF000000 | v);
}

String toHex(Color c) {
  int ch(double x) => (x * 255).round().clamp(0, 255);
  return '#${[ch(c.r), ch(c.g), ch(c.b)].map((x) => x.toRadixString(16).padLeft(2, '0')).join()}';
}

/// The open SSH terminal tabs (server ids) and the shown one, remembered (Prefs 'ssh.tabs': ids only) per server.
class SshTabs extends ChangeNotifier {
  SshTabs._() {
    final v = Prefs.json('ssh.tabs');
    if (v is Map) {
      tabs.addAll([for (final t in (v['tabs'] as List? ?? const [])) if (t is String) t]);
      final a = v['active'];
      active = a is String && tabs.contains(a) ? a : (tabs.isEmpty ? null : tabs.last);
    }
  }
  static SshTabs? _instance;
  static String? _host;
  /// (one per paired server: another server starts with its own tabs)
  static SshTabs get instance {
    final host = AppState.instance.server?.host;
    if (_instance == null || _host != host) {
      _host = host;
      _instance = SshTabs._();
    }
    return _instance!;
  }

  final List<String> tabs = [];
  String? active;

  @override
  void notifyListeners() {
    Prefs.setJson('ssh.tabs', {'tabs': tabs, 'active': active});
    super.notifyListeners();
  }
  /// bumped by a (re)connect, so the terminal view attaches to the new session
  final Map<String, int> generation = {};

  void open(String id) {
    if (!tabs.contains(id)) tabs.add(id);
    active = id;
    notifyListeners();
  }

  void reattach(String id) {
    generation[id] = (generation[id] ?? 0) + 1;
    open(id);
  }

  void close(String id) {
    final i = tabs.indexOf(id);
    if (i < 0) return;
    tabs.removeAt(i);
    if (active == id) active = tabs.isEmpty ? null : tabs[i.clamp(0, tabs.length - 1)];
    notifyListeners();
  }

  /// Drops tabs of servers that are gone (or are FTP).
  void prune(List<J> servers) {
    final ok = {for (final s in servers) if (isSsh(s)) str(s['id'])};
    final before = tabs.length;
    tabs.removeWhere((id) => !ok.contains(id));
    if (active != null && !tabs.contains(active)) active = tabs.isEmpty ? null : tabs.last;
    if (before != tabs.length) notifyListeners();
  }
}

/// The server terminal sockets: `replay` / `reset` clear the screen first (the web resets xterm.js).
class SshTermProtocol extends TermProtocol {
  const SshTermProtocol();
  static const _clear = '\x1b[0m\x1b[2J\x1b[3J\x1b[H';
  @override
  String? decode(dynamic msg) {
    if (msg is String) {
      try {
        final v = jsonDecode(msg);
        if (v is Map && v['t'] == 'replay') return '$_clear${v['d'] ?? ''}';
        if (v is Map && v['t'] == 'reset') return _clear;
      } catch (_) {}
    }
    return super.decode(msg);
  }
}

// ---------------------------------------------------------------- files

/// Saves a text as a file on the phone (the system's "save as"), or shares it.
Future<void> saveTextFile(BuildContext context, String name, String text, {String mime = 'text/plain'}) =>
    saveBytesFile(context, name, Uint8List.fromList(utf8.encode(text)), mime: mime);

Future<void> saveBytesFile(BuildContext context, String name, Uint8List bytes, {String mime = 'application/octet-stream'}) async {
  await showActions(context, title: name, actions: [
    PageAction(Icons.save_alt, 'Save to the phone', () async {
      try {
        if (await savePhoneFile(name, bytes) && context.mounted) toast(context, 'Saved $name');
      } catch (e) {
        if (context.mounted) toast(context, 'Could not save: $e', error: true);
      }
    }),
    PageAction(Icons.share, 'Share…', () async {
      try {
        await SharePlus.instance.share(ShareParams(files: [XFile.fromData(bytes, name: name, mimeType: mime)], fileNameOverrides: [name]));
      } catch (e) {
        if (context.mounted) toast(context, 'Could not share: $e', error: true);
      }
    }),
  ]);
}

/// Picks a text file of the phone (JSON exports...); null when cancelled.
Future<String?> pickTextFile() async {
  final b = (await pickPhoneFile(withData: true))?.bytes;
  if (b == null) return null;
  return utf8.decode(b, allowMalformed: true);
}

// ---------------------------------------------------------------- vault login picker

/// "Login from the Vault": picks an item that gives a username/password ({id, name, username, kind}); null when
/// cancelled.
Future<J?> pickVaultLogin(BuildContext context, {String current = ''}) {
  return showForm<J>(context, title: 'Login from the Vault', builder: (ctx) => _VaultPicker(current: current));
}

class _VaultPicker extends StatefulWidget {
  const _VaultPicker({required this.current});
  final String current;
  @override
  State<_VaultPicker> createState() => _VaultPickerState();
}

class _VaultPickerState extends State<_VaultPicker> {
  List<J>? _list;
  String _error = '', _q = '';

  @override
  void initState() {
    super.initState();
    apiOf(context).get('/api/vault/login-choices').then((v) {
      if (mounted) setState(() => _list = asList(v));
    }, onError: (e) {
      if (mounted) setState(() => (_list = [], _error = '$e'));
    });
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final list = _list;
    final rows = (list ?? []).where((i) => _q.isEmpty || '${i['name']} ${i['username']}'.toLowerCase().contains(_q)).toList();
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      SearchField(hint: 'Search the Vault…', onChanged: (v) => setState(() => _q = v.trim().toLowerCase())),
      const Gap(8),
      if (list == null) const Padding(padding: EdgeInsets.all(20), child: LoadingView()),
      if (list != null && rows.isEmpty)
        Padding(
          padding: const EdgeInsets.all(12),
          child: Text(_error.isNotEmpty ? _error : (list.isEmpty ? 'The Vault has no item with a username or a password yet.' : 'Nothing matches.'),
              style: TextStyle(color: _error.isNotEmpty ? nx.bad : nx.muted)),
        ),
      for (final i in rows)
        ListTile(
          leading: const Icon(Icons.lock_outline),
          selected: i['id'] == widget.current,
          title: Text(str(i['name']), overflow: TextOverflow.ellipsis),
          subtitle: Text(str(i['username']).isEmpty ? '(no username)' : str(i['username']), overflow: TextOverflow.ellipsis),
          onTap: () => Navigator.pop(context, i),
        ),
      const Gap(8),
      Text('The username and password of the item are copied into this connection when you save, and again whenever the item changes. Manage the items in the Vault menu.',
          style: TextStyle(color: nx.muted, fontSize: 12.5)),
    ]);
  }
}

// ---------------------------------------------------------------- small widgets

/// A command in a mono box with its actions under it.
class CmdBox extends StatelessWidget {
  const CmdBox(this.cmd, {super.key, this.label, this.actions = const []});
  final String cmd;
  final String? label;
  final List<Widget> actions;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Padding(
      padding: const EdgeInsets.only(top: 6),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        if (label != null && label!.isNotEmpty) Text(label!, style: TextStyle(color: nx.muted, fontSize: 12)),
        MonoBlock(cmd, maxHeight: 240),
        if (actions.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 4), child: Wrap(spacing: 6, runSpacing: 4, children: actions)),
      ]),
    );
  }
}

/// A coloured dot.
class Dot extends StatelessWidget {
  const Dot(this.color, {super.key, this.size = 10});
  final Color color;
  final double size;
  @override
  Widget build(BuildContext context) => Container(width: size, height: size, decoration: BoxDecoration(color: color, shape: BoxShape.circle));
}

/// A small coloured chip with a text.
class Chip2 extends StatelessWidget {
  const Chip2(this.text, {super.key, this.color});
  final String text;
  final Color? color;
  @override
  Widget build(BuildContext context) => StatusChip(text, color: color ?? Nx.of(context).text2);
}
