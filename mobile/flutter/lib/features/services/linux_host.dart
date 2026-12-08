// The machine of the Linux menus (Services, Cron Jobs, Firewall; web/js/linux.js): "This machine" when the server
// runs on Linux, or a saved SSH server, picked once for the three menus, with its connection (Connect, the host
// key, Disconnect) and the sudo password (asked when a call answers 403 needsSudo; kept in the server's memory).
// The machines come from the `servers` list of /ws/events, their state from its `linux` list.
import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import 'linux_api.dart';
import 'ui_bits.dart';

const localId = 'local';

class LinuxHosts extends ChangeNotifier {
  LinuxHosts._();
  static final LinuxHosts instance = LinuxHosts._();

  /// the picked machine (the same for Services, Cron Jobs and Firewall): remembered (Prefs 'services.host')
  String? get hostId => Prefs.str('services.host');
  set hostId(String? id) {
    if (id != hostId) Prefs.setStr('services.host', id);
  }
  bool connecting = false;
  Map<String, dynamic>? meta;
  bool _metaLoading = false;
  // the state a call answered (connect, sudo), used until the live list catches up
  final Map<String, (DateTime, Map<String, dynamic>)> _answered = {};

  Future<void> loadMeta(Api api) async {
    if (meta != null || _metaLoading) return;
    _metaLoading = true;
    try {
      meta = asMap(await api.get('/api/meta'));
    } catch (_) {
      // without it: no "This machine" (the saved servers are still listed)
    } finally {
      _metaLoading = false;
      // (after metaLoading is false: the pages wait for it, on success or failure)
      notifyListeners();
    }
  }

  bool get hasLocal => meta?['linuxLocal'] == true;
  bool get metaLoading => _metaLoading;

  /// The machines: this one first (on Linux), then the saved SSH servers.
  List<Map<String, dynamic>> machines(dynamic servers) => [
        if (hasLocal) {'id': localId, 'name': 'This machine', 'color': '#fb923c', 'local': true},
        ...mapList(servers).where((s) => (s['protocol'] ?? 'ssh') == 'ssh'),
      ];

  Map<String, dynamic> status(String? id, dynamic linux) {
    if (id == null) return {'connected': false};
    final ev = asMap(asMap(linux)['hosts'])[id];
    final a = _answered[id];
    if (a != null && DateTime.now().difference(a.$1).inSeconds < 4) return a.$2;
    if (ev is Map) return ev.cast<String, dynamic>();
    return {'connected': false};
  }

  void answered(String id, Map<String, dynamic> st) {
    _answered[id] = (DateTime.now(), st);
    notifyListeners();
  }

  void select(String id) {
    if (id == hostId) return;
    hostId = id;
    notifyListeners();
  }

  void changed() => notifyListeners();
}

/// What a page of a Linux menu knows about its machine.
class LinuxCtx {
  LinuxCtx({required this.api, required this.machines, required this.hostId, required this.status, required this.serversKnown});
  final Api api;
  final List<Map<String, dynamic>> machines;
  final String? hostId;
  final Map<String, dynamic> status;
  final bool serversKnown;

  Map<String, dynamic>? get machine => machines.where((m) => m['id'] == hostId).firstOrNull;
  bool get connected => hostId != null && status['connected'] == true;
  bool get busy => LinuxHosts.instance.connecting || status['connecting'] == true;
  String get base => '/api/linux/${Uri.encodeComponent(hostId ?? '')}';
  String get user => '${status['user'] ?? ''}';
  /// changes when the machine or its connection changes (pages load again then)
  String get key => '$hostId|$connected';

  static String target(Map<String, dynamic> s, Map<String, dynamic>? meta) {
    if (s['local'] == true) return '${meta?['user'] ?? 'you'}, no SSH';
    final u = '${s['username'] ?? ''}';
    final p = s['port'];
    return '${u.isNotEmpty ? '$u@' : ''}${s['host'] ?? ''}${p != null && '$p'.isNotEmpty ? ':$p' : ''}';
  }

  /// A call of the machine: when the server answers that it needs root, the sudo password is asked and the call is
  /// sent again. Throws ApiError on failure.
  Future<dynamic> request(BuildContext context, String method, String path, {Object? body, Map<String, dynamic>? query}) async {
    for (var attempt = 0;; attempt++) {
      final r = await rawCall(api, method, path, body: body, query: query);
      if (r.status == 403 && r.map['needsSudo'] == true && attempt < 3) {
        if (!context.mounted) throw ApiError('Cancelled: this needs root.');
        if (await askSudo(context, r.error)) continue;
        throw ApiError('Cancelled: this needs root.');
      }
      if (!r.ok) throw ApiError(r.error, status: r.status);
      return r.data;
    }
  }

  Future<bool> askSudo(BuildContext context, String message) async {
    final id = hostId;
    if (id == null) return false;
    final v = await askSecret(
      context,
      title: 'sudo password',
      message: '$message\n\nThe Neximus server keeps it in memory until you disconnect. It is never saved.',
      label: 'Password of ${status['user'] ?? 'the SSH user'}',
      check: (pw) async {
        final r = await rawCall(api, 'POST', '/api/linux/${Uri.encodeComponent(id)}/sudo', body: {'password': pw});
        if (!r.ok) return r.error;
        LinuxHosts.instance.answered(id, r.map);
        return null;
      },
    );
    return v != null;
  }

  Future<void> connect(BuildContext context, {String? trust}) async {
    final id = hostId;
    final hosts = LinuxHosts.instance;
    if (id == null || hosts.connecting) return;
    hosts.connecting = true;
    hosts.changed();
    try {
      final r = await rawCall(api, 'POST', '/api/linux/${Uri.encodeComponent(id)}/connect', body: {'trustHostKey': ?trust});
      if (r.status == 409 && r.map['hostKey'] is Map) {
        hosts.connecting = false;
        hosts.changed();
        if (!context.mounted) return;
        final fp = await confirmHostKey(context, machine, asMap(r.map['hostKey']));
        if (fp != null && context.mounted) await connect(context, trust: fp);
        return;
      }
      if (!r.ok) throw ApiError(r.error, status: r.status);
      hosts.answered(id, r.map);
      if (context.mounted) toast(context, 'Connected to ${machine?['name'] ?? 'the server'}');
    } catch (e) {
      hosts.answered(id, {'connected': false, 'error': '$e'});
      if (context.mounted) toast(context, '$e', error: true);
    } finally {
      hosts.connecting = false;
      hosts.changed();
    }
  }

  Future<void> disconnect(BuildContext context) async {
    final id = hostId;
    if (id == null) return;
    try {
      await api.post('/api/linux/${Uri.encodeComponent(id)}/disconnect');
      LinuxHosts.instance.answered(id, {'connected': false});
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
  }
}

/// Asks to trust an SSH host key; answers its fingerprint when trusted.
Future<String?> confirmHostKey(BuildContext context, Map<String, dynamic>? server, Map<String, dynamic> key) async {
  final changed = key['changed'] == true;
  final nx = Nx.of(context);
  final r = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(changed ? 'The host key has CHANGED' : 'Trust this host key?'),
      content: SingleChildScrollView(
        child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          if (changed)
            Text('The key of ${server?['name'] ?? key['host']} is not the one saved before. Someone may be in the middle, or the server was reinstalled. Trust it only if you know why it changed.', style: TextStyle(color: nx.bad))
          else
            Text('First connection to ${server?['name'] ?? key['host']}. Check that the fingerprint is the server\'s before you trust it.'),
          const Gap(10),
          KV('Host', '${key['host']}:${key['port']}'),
          KV('Type', '${key['type'] ?? ''}'),
          KV('Fingerprint', '${key['fingerprint'] ?? ''}', mono: true, copy: true),
        ]),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
        FilledButton(style: changed ? FilledButton.styleFrom(backgroundColor: nx.bad) : null, onPressed: () => Navigator.pop(ctx, true), child: Text(changed ? 'Trust the new key' : 'Trust and connect')),
      ],
    ),
  );
  return r == true ? '${key['fingerprint']}' : null;
}

/// Builds a Linux menu's page with its machine: listens to the machines, their live state and the picked one.
class LinuxScope extends StatefulWidget {
  const LinuxScope({super.key, required this.builder});
  final Widget Function(BuildContext context, LinuxCtx c) builder;
  @override
  State<LinuxScope> createState() => _LinuxScopeState();
}

class _LinuxScopeState extends State<LinuxScope> {
  @override
  void initState() {
    super.initState();
    final api = AppState.instance.api;
    if (api != null) LinuxHosts.instance.loadMeta(api);
  }

  @override
  Widget build(BuildContext context) {
    final events = AppState.of(context).events;
    final hosts = LinuxHosts.instance;
    return ListenableBuilder(
      listenable: Listenable.merge([events.watch('servers'), events.watch('linux'), hosts]),
      builder: (context, _) {
        final serversEv = events.watch('servers').value;
        final machines = hosts.machines(serversEv);
        final known = serversEv != null;
        // the remembered one, or the first (once the list and "This machine" are known: a picked server that is gone
        // is dropped)
        if (machines.isNotEmpty && !hosts.metaLoading && (hosts.hostId == null || (known && !machines.any((m) => m['id'] == hosts.hostId)))) {
          hosts.hostId = machines.first['id'] as String?;
        }
        final c = LinuxCtx(api: apiOf(context), machines: machines, hostId: hosts.hostId, status: hosts.status(hosts.hostId, events.watch('linux').value), serversKnown: known);
        return widget.builder(context, c);
      },
    );
  }
}

Color hexColor(dynamic v, Color fallback) {
  final s = '${v ?? ''}'.replaceAll('#', '');
  final n = int.tryParse(s.length == 6 ? 'FF$s' : s, radix: 16);
  return n == null ? fallback : Color(n);
}

/// The machine picker, its state, sudo and Connect / Disconnect.
class LinuxHostBar extends StatelessWidget {
  const LinuxHostBar({super.key, required this.c});
  final LinuxCtx c;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final st = c.status;
    final meta = LinuxHosts.instance.meta;
    final stateText = c.busy ? 'connecting…' : (c.connected ? 'connected' : 'not connected');
    final stateColor = c.busy ? nx.warn : (c.connected ? nx.good : nx.muted);
    final info = c.connected ? '${st['distro'] ?? ''} · ${st['user'] ?? ''}@${st['hostname'] ?? ''}${st['root'] == true ? ' (root)' : ''} · ${st['tzName'] ?? ''}' : '';
    final showSudo = c.connected && st['root'] != true && st['hasSudo'] == true;
    return Material(
      color: nx.surface,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 6),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            Icon(Icons.circle, size: 12, color: hexColor(c.machine?['color'], nx.muted)),
            const SizedBox(width: 8),
            Expanded(
              child: Pick<String>(
                value: c.hostId,
                items: [for (final m in c.machines) ('${m['id']}', '${m['name']}  (${LinuxCtx.target(m, meta)})')],
                onChanged: c.machines.isEmpty ? null : (v) => LinuxHosts.instance.select(v),
              ),
            ),
            const SizedBox(width: 8),
            c.connected
                ? OutlinedButton(onPressed: c.busy ? null : () => c.disconnect(context), child: const Text('Disconnect'))
                : FilledButton(onPressed: c.busy || c.machine == null ? null : () => c.connect(context), child: const Text('Connect')),
          ]),
          const Gap(4),
          Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
            Text(stateText, style: TextStyle(color: stateColor, fontSize: 12.5, fontWeight: FontWeight.w500)),
            if (info.isNotEmpty) Text(info, style: TextStyle(color: nx.muted, fontSize: 12.5)),
            if (showSudo)
              ActionChip(
                visualDensity: VisualDensity.compact,
                avatar: Icon(st['sudoTyped'] == true ? Icons.verified_user : Icons.admin_panel_settings_outlined, size: 16, color: st['sudoTyped'] == true ? nx.good : null),
                label: Text(st['sudoTyped'] == true ? 'sudo ✓' : 'sudo'),
                onPressed: () => c.askSudo(context, 'Changes that need root run with sudo as ${st['user']}. Type its password.'),
              ),
          ]),
        ]),
      ),
    );
  }
}

/// The panel shown instead of a menu's content: no machine, not connected, or the machine lacks what the menu needs.
/// Null when the content can show.
Widget? linuxOffline(BuildContext context, LinuxCtx c, {bool Function(Map<String, dynamic> st)? ready, String Function(Map<String, dynamic> st)? problem}) {
  final s = c.machine;
  final meta = LinuxHosts.instance.meta;
  if (s == null && (!c.serversKnown || LinuxHosts.instance.metaLoading)) return const LoadingView();
  if (s == null) {
    return EmptyState(
      icon: Icons.dns_outlined,
      title: 'No SSH servers yet',
      message: 'Add your Linux server in the SSH menu (+ Add server), then pick it here.',
      action: FilledButton(onPressed: () => Shell.open(context, 'ssh'), child: const Text('Open the SSH menu')),
    );
  }
  if (c.busy) return EmptyState(icon: Icons.sync, title: 'Connecting to ${s['name']}…');
  if (!c.connected) {
    final err = c.status['error'];
    return Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(24),
        child: MaxWidth(
          max: 520,
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            Icon(Icons.link_off, size: 44, color: Nx.of(context).muted),
            const Gap(10),
            Text('${s['name']}', style: const TextStyle(fontSize: 17, fontWeight: FontWeight.w600), textAlign: TextAlign.center),
            const Gap(4),
            Text(s['local'] == true ? 'The machine Neximus runs on · not connected' : '${LinuxCtx.target(s, meta)}, over SSH · not connected', textAlign: TextAlign.center, style: TextStyle(color: Nx.of(context).text2)),
            const Gap(14),
            FilledButton.icon(onPressed: () => c.connect(context), icon: const Icon(Icons.power), label: const Text('Connect')),
            if (err != null) ...[const Gap(10), Text('$err', textAlign: TextAlign.center, style: TextStyle(color: Nx.of(context).bad))],
            const Gap(12),
            Text(
              s['local'] == true
                  ? 'Changes that need root use sudo: the app asks for the password of ${meta?['user'] ?? 'your user'}.'
                  : 'Linux servers only. Changes that need root use sudo when the SSH user is not root.',
              textAlign: TextAlign.center,
              style: TextStyle(color: Nx.of(context).muted, fontSize: 12.5),
            ),
          ]),
        ),
      ),
    );
  }
  if (ready != null && !ready(c.status)) {
    return EmptyState(icon: Icons.block, title: '${s['name']}', message: problem?.call(c.status) ?? '');
  }
  return null;
}

/// A time from the server, shown on the server's clock (its UTC offset in minutes), plus how far away it is.
(String when, String rel) serverTime(String iso, num? tzOffset) {
  const days = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
  const months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
  final t = DateTime.tryParse(iso);
  if (t == null) return (iso, '');
  final d = t.toUtc().add(Duration(minutes: (tzOffset ?? 0).toInt()));
  String two(int n) => n.toString().padLeft(2, '0');
  final when = '${days[d.weekday % 7]} ${d.day} ${months[d.month - 1]} ${two(d.hour)}:${two(d.minute)}';
  final mins = (t.difference(DateTime.now()).inSeconds / 60).round();
  final rel = mins < 1 ? 'in < 1 min' : mins < 60 ? 'in $mins min' : mins < 48 * 60 ? 'in ${(mins / 60).round()} h' : 'in ${(mins / 1440).round()} days';
  return (when, rel);
}

String tzLabel(Map<String, dynamic> st) {
  final off = (st['tzOffset'] as num?)?.toInt() ?? 0;
  String two(int n) => n.toString().padLeft(2, '0');
  final name = '${st['tzName'] ?? ''}';
  return '${name.isNotEmpty ? '$name, ' : ''}UTC${off < 0 ? '-' : '+'}${two(off.abs() ~/ 60)}:${two(off.abs() % 60)}';
}
