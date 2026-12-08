// The systemd part of the Services menu (web/js/linux.js `services`): the services or timers of the machine (system
// or --user), filters (running, failed, at boot, yours), search, start / stop / restart / enable / disable / unmask,
// status & logs, edit / new unit, delete your own, and the same actions on many selected units.
import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'bulk.dart';
import 'linux_api.dart';
import 'linux_host.dart';
import 'service_edit.dart';
import 'ui_bits.dart';

const _scopes = [('system', 'System services'), ('user', 'User services (--user)'), ('system-timers', 'System timers'), ('user-timers', 'User timers (--user)')];
// stopping or disabling these can lock you out of the server or break it
final _critical = RegExp(r'^(ssh|sshd|dbus|dbus-broker|systemd-[a-z-]+|networking|NetworkManager|network|systemd-networkd|getty@.*|serial-getty@.*)\.service$');
String _short(String n) => n.replaceAll(RegExp(r'\.service$'), '');
bool _running(dynamic a) => a == 'active' || a == 'activating' || a == 'reloading';

final _filters = <String, (String, bool Function(Map<String, dynamic>))>{
  'all': ('All', (_) => true),
  'running': ('Running', (s) => s['active'] == 'active'),
  'failed': ('Failed', (s) => s['active'] == 'failed'),
  'enabled': ('At boot', (s) => s['state'] == 'enabled'),
  'custom': ('Yours', (s) => s['custom'] == true),
};

Color activeColor(BuildContext context, dynamic active) {
  final nx = Nx.of(context);
  return switch (active) {
    'active' => nx.good,
    'failed' => nx.bad,
    'activating' || 'deactivating' || 'reloading' => nx.warn,
    _ => nx.muted,
  };
}

class SystemdView extends StatefulWidget {
  const SystemdView({super.key, required this.c});
  final LinuxCtx c;
  @override
  State<SystemdView> createState() => _SystemdViewState();
}

class _SystemdViewState extends State<SystemdView> {
  // remembered (Prefs 'services.scope', 'services.filter')
  static String get scope => Prefs.str('services.scope') ?? 'system';
  static set scope(String v) => Prefs.setStr('services.scope', v);
  static String get filter => Prefs.str('services.filter') ?? 'all';
  static set filter(String v) => Prefs.setStr('services.filter', v);
  String query = '';
  List<Map<String, dynamic>> list = [];
  String note = '';
  String? error;
  String? loadedKey;
  bool loading = false;
  final pending = <String>{};
  bool selecting = false;
  final selected = <String>{};

  LinuxCtx get c => widget.c;
  String get apiScope => scope.startsWith('user') ? 'user' : 'system';
  bool get timers => scope.endsWith('-timers');
  String get key => '${c.key}|$scope';

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  @override
  void didUpdateWidget(SystemdView old) {
    super.didUpdateWidget(old);
    if (key != loadedKey && !loading) _refresh();
  }

  Future<void> _refresh() async {
    if (!c.connected || c.status['systemd'] != true) return;
    final k = key;
    setState(() => loading = true);
    try {
      final data = asMap(await c.request(context, 'GET', '${c.base}/${timers ? 'timers' : 'services'}', query: {'scope': apiScope}));
      if (k != key || !mounted) return;
      list = mapList(data[timers ? 'timers' : 'services']);
      note = '${data['note'] ?? ''}';
      error = null;
      loadedKey = k;
      selected.removeWhere((id) => !list.any((u) => u['name'] == id));
    } catch (e) {
      if (k == key) error = '$e';
      loadedKey = k;
    } finally {
      if (mounted) setState(() => loading = false);
    }
  }

  Map<String, dynamic>? rowOf(String name) => list.where((u) => u['name'] == name).firstOrNull;

  List<Map<String, dynamic>> get shown {
    final terms = query.toLowerCase().split(RegExp(r'\s+')).where((t) => t.isNotEmpty);
    final test = (_filters[filter] ?? _filters['all']!).$2;
    return list.where((s) {
      final hay = timers ? '${s['name']} ${s['description']} ${s['unit']}' : '${s['name']} ${s['description']} ${s['active']} ${s['sub']} ${s['state']}';
      return test(s) && terms.every((t) => hay.toLowerCase().contains(t));
    }).toList();
  }

  // ---------- actions ----------

  Future<void> action(Map<String, dynamic> s, String act) async {
    final name = '${s['name']}';
    if (['stop', 'disable', 'mask'].contains(act) && _critical.hasMatch(name)) {
      final ok = await confirm(context, '$act ${_short(name)}?',
          message: '$name is part of how the server runs or how you log in to it. ${act == 'stop' ? 'Stopping' : 'Disabling'} it can lock you out or break the server.',
          ok: '${act[0].toUpperCase()}${act.substring(1)} anyway',
          danger: true);
      if (!ok) return;
    }
    if (!mounted) return;
    setState(() => pending.add(name));
    try {
      final info = asMap(await c.request(context, 'POST', '${c.base}/services/${Uri.encodeComponent(name)}/action/$act', body: {'scope': apiScope}));
      s['active'] = info['active'];
      s['sub'] = info['sub'];
      if ('${info['state'] ?? ''}'.isNotEmpty) s['state'] = info['state'];
      if ('${info['description'] ?? ''}'.isNotEmpty) s['description'] = info['description'];
      const past = {'start': 'started', 'stop': 'stopped', 'restart': 'restarted', 'reload': 'reloaded', 'enable': 'enabled', 'disable': 'disabled', 'mask': 'masked', 'unmask': 'unmasked'};
      if (mounted) {
        if (info['active'] == 'failed') {
          toast(context, '${_short(name)} failed. Open "Status & logs" to see why.', error: true);
        } else {
          toast(context, '${_short(name)} ${past[act] ?? act}');
        }
      }
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => pending.remove(name));
    }
  }

  Future<void> remove(Map<String, dynamic> s) async {
    final name = '${s['name']}';
    final ok = await confirm(context, 'Delete ${_short(name)}?', message: 'The unit file of $name is removed (a copy of a package\'s unit goes back to the package\'s).', ok: 'Delete', danger: true);
    if (!ok || !mounted) return;
    setState(() => pending.add(name));
    try {
      final r = asMap(await c.request(context, 'DELETE', '${c.base}/services/${Uri.encodeComponent(name)}', query: {'scope': apiScope}));
      if (mounted) toast(context, r['reverted'] == true ? 'Removed your copy of ${_short(name)}; the package\'s own unit is used again.' : '${_short(name)} deleted');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => pending.remove(name));
    }
    _refresh();
  }

  Future<void> showStatus(Map<String, dynamic> s) => TextPage.open(context, _short('${s['name']}'), () async {
        final d = asMap(await c.request(context, 'POST', '${c.base}/services/${Uri.encodeComponent('${s['name']}')}/status', body: {'scope': apiScope, 'lines': 300}));
        return [('Status', '${d['status'] ?? ''}'.isEmpty ? '(no status)' : '${d['status']}'), ('Last log lines', '${d['logs'] ?? ''}'.isEmpty ? '(nothing logged)' : '${d['logs']}')];
      });

  Future<void> openEdit([Map<String, dynamic>? s]) async {
    final saved = await ServiceEditPage.open(context, c, apiScope, s);
    if (saved == true) _refresh();
  }

  List<PageAction> rowActions(Map<String, dynamic> s) {
    final on = _running(s['active']);
    final timer = '${s['name']}'.endsWith('.timer');
    final template = s['template'] == true;
    final st = s['state'];
    return [
      if (!template && on) PageAction(Icons.stop, 'Stop', () => action(s, 'stop')),
      if (!template && !on) PageAction(Icons.play_arrow, 'Start', () => action(s, 'start')),
      if (!template && on) PageAction(Icons.restart_alt, 'Restart', () => action(s, 'restart')),
      if (st == 'enabled') PageAction(Icons.toggle_off_outlined, 'Disable at boot', () => action(s, 'disable')),
      if (st == 'disabled') PageAction(Icons.toggle_on_outlined, 'Enable at boot', () => action(s, 'enable')),
      if (st == 'masked') PageAction(Icons.lock_open, 'Unmask', () => action(s, 'unmask')),
      if (!template) PageAction(Icons.article_outlined, 'Status & logs', () => showStatus(s)),
      if (!timer) PageAction(Icons.edit_outlined, 'Edit…', () => openEdit(s)),
      PageAction(Icons.copy, 'Copy the name', () => copyText(context, '${s['name']}')),
      if (s['custom'] == true && !timer) PageAction(Icons.delete_outline, 'Delete…', () => remove(s), primary: true),
    ];
  }

  // ---------- bulk ----------

  String? applies(String act, String name) {
    final u = rowOf(name);
    if (u == null) return 'gone';
    final on = _running(u['active']);
    final st = '${u['state'] ?? ''}';
    if ((act == 'start' || act == 'restart') && u['template'] == true) return 'a template: start an instance of it (name@x)';
    if (st == 'masked' && act != 'stop') return 'masked: unmask it first';
    if (act == 'start' && on) return 'already running';
    if (act == 'stop' && !on) return 'not running';
    if (act == 'enable' && st == 'enabled') return 'already enabled';
    if (act == 'disable' && st == 'disabled') return 'already disabled';
    if ((act == 'enable' || act == 'disable') && st == 'static') return 'static: it has no [Install] section, others start it';
    if ((act == 'enable' || act == 'disable') && st != 'enabled' && st != 'disabled') return '${st.isEmpty ? 'no unit file' : st}: cannot be ${act}d here';
    return null;
  }

  List<BulkAction> get bulkActions {
    var noSudo = false;
    BulkAction a(String act, String label, IconData icon, String verb, {String? subtitle, String? Function(String)? warn, String? Function(String)? detail}) => BulkAction(
          name: act,
          label: label,
          icon: icon,
          verb: verb,
          subtitle: subtitle,
          applies: (n) => applies(act, n),
          warn: warn,
          detail: detail,
          runOne: (name) async {
            if (noSudo) throw ApiError('Cancelled: this needs root.');
            try {
              final r = asMap(await c.request(context, 'POST', '${c.base}/services/bulk', body: {'action': act, 'ids': [name], 'scope': apiScope}));
              final x = BulkResult.fromJson(r['results']).firstOrNull;
              if (x == null || !x.ok) throw ApiError(x?.error ?? 'failed');
              return x.detail;
            } catch (e) {
              if ('$e'.startsWith('Cancelled: this needs root')) noSudo = true;
              rethrow;
            }
          },
        );
    String? crit(String verb, String n) => _critical.hasMatch(n) ? 'part of how the server runs or how you log in: $verb it can lock you out' : null;
    return [
      a('start', 'Start', Icons.play_arrow, 'Starting'),
      a('stop', 'Stop', Icons.stop, 'Stopping', warn: (n) => crit('stopping', n)),
      a('restart', 'Restart', Icons.restart_alt, 'Restarting', detail: (n) => _running(rowOf(n)?['active']) ? null : 'not running: it is started'),
      a('enable', 'Enable', Icons.toggle_on_outlined, 'Enabling', subtitle: 'Started at boot from now on (systemctl enable).'),
      a('disable', 'Disable', Icons.toggle_off_outlined, 'Disabling', subtitle: 'Not started at boot any more (systemctl disable).', warn: (n) => crit('disabling', n), detail: (n) => _running(rowOf(n)?['active']) ? 'keeps running until stopped' : null),
    ];
  }

  Future<void> runBulkAction(BulkAction a) async {
    final ran = await runBulk(context, a, selected.toList(), label: (n) => n, one: 'unit', many: 'units');
    if (ran) _refresh();
  }

  // ---------- view ----------

  @override
  Widget build(BuildContext context) {
    final offline = linuxOffline(context, c, ready: (st) => st['systemd'] == true, problem: (_) => 'This server does not run systemd, so there are no services to manage here. (Cron Jobs still works.)');
    final nx = Nx.of(context);
    final rows = shown;
    return Scaffold(
      backgroundColor: Colors.transparent,
      floatingActionButton: offline == null && !timers && !selecting
          ? FloatingActionButton.extended(onPressed: () => openEdit(), icon: const Icon(Icons.add), label: Text(apiScope == 'user' ? 'New user service' : 'New service'))
          : null,
      bottomNavigationBar: selecting
          ? BulkBar(
              count: selected.length,
              total: rows.length,
              onAll: () => setState(() => selected.addAll(rows.map((r) => '${r['name']}'))),
              onNone: () => setState(selected.clear),
              onClose: () => setState(() {
                selecting = false;
                selected.clear();
              }),
              actions: bulkActions,
              onAction: runBulkAction,
            )
          : null,
      body: Column(children: [
        LinuxHostBar(c: c),
        if (offline != null)
          Expanded(child: offline)
        else ...[
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 12, 4),
            child: Row(children: [
              Expanded(flex: 5, child: Pick<String>(value: scope, items: _scopes, onChanged: (v) => setState(() {
                    scope = v;
                    list = [];
                    selected.clear();
                    _refresh();
                  }))),
              const SizedBox(width: 6),
              IconButton(tooltip: selecting ? 'Stop selecting' : 'Select', icon: Icon(selecting ? Icons.checklist_rtl : Icons.checklist), onPressed: () => setState(() {
                    selecting = !selecting;
                    selected.clear();
                  })),
              IconButton(tooltip: 'Refresh', icon: const Icon(Icons.refresh), onPressed: loading ? null : _refresh),
            ]),
          ),
          Padding(padding: const EdgeInsets.fromLTRB(12, 4, 12, 6), child: SearchField(hint: timers ? 'Search timers' : 'Search services', onChanged: (v) => setState(() => query = v))),
          ChipsRow(children: [
            for (final e in _filters.entries)
              if (!(timers && e.key == 'failed'))
                FilterChip(
                  label: Text('${e.value.$1} ${list.where(e.value.$2).length}'),
                  selected: filter == e.key,
                  onSelected: (_) => setState(() => filter = filter == e.key && e.key != 'all' ? 'all' : e.key),
                ),
          ]),
          if (note.isNotEmpty && !timers) NoteBox(note),
          if (loading) const LinearProgressIndicator(minHeight: 2),
          Expanded(
            child: RefreshIndicator(
              onRefresh: _refresh,
              child: error != null && list.isEmpty
                  ? ListView(children: [const Gap(40), ErrorView(error: error!, onRetry: _refresh)])
                  : rows.isEmpty
                      ? ListView(children: [
                          const Gap(40),
                          EmptyState(
                            icon: timers ? Icons.timer_outlined : Icons.settings_suggest_outlined,
                            title: loading || loadedKey != key ? 'Loading…' : (list.isEmpty ? (timers ? 'No timers' : 'No services') : 'Nothing matches'),
                            message: !loading && list.isEmpty && !timers ? 'Tap + New service to add one.' : (filter == 'custom' && !timers ? 'Services you add with + New service show up here.' : null),
                          ),
                        ])
                      : ListDetail<String>(
                          selected: null,
                          detailTitle: _short,
                          empty: EmptyState(icon: Icons.touch_app_outlined, title: 'Pick a ${timers ? 'timer' : 'service'}', message: 'Its state, actions and last log lines show here.'),
                          list: (context, open) => ListView.builder(
                            padding: const EdgeInsets.only(bottom: 96),
                            itemCount: rows.length,
                            itemBuilder: (context, i) => _row(context, rows[i], open, nx),
                          ),
                          detail: (context, name) => _UnitDetail(view: this, name: name),
                        ),
            ),
          ),
        ],
      ]),
    );
  }

  Widget _row(BuildContext context, Map<String, dynamic> s, void Function(String) open, Nx nx) {
    final name = '${s['name']}';
    final busy = pending.contains(name);
    final color = activeColor(context, s['active']);
    final sel = selected.contains(name);
    String subtitle;
    if (timers) {
      final st = c.status;
      String when(dynamic iso, dynamic raw) {
        if (iso is String && iso.isNotEmpty) {
          final t = serverTime(iso, st['tzOffset'] as num?);
          return DateTime.tryParse(iso)?.isAfter(DateTime.now()) == true ? '${t.$1} (${t.$2})' : t.$1;
        }
        return raw != null && raw != 'n/a' && '$raw'.isNotEmpty ? '$raw' : '–';
      }

      subtitle = '${s['unit'] != null && '${s['unit']}'.isNotEmpty ? 'runs ${s['unit']}' : (s['description'] ?? '')}\nnext ${when(s['next'], s['nextRaw'])} · last ${when(s['last'], s['lastRaw'])}';
    } else {
      subtitle = '${'${s['description'] ?? ''}'.isNotEmpty ? s['description'] : name}';
    }
    return Card(
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: selecting ? () => setState(() => sel ? selected.remove(name) : selected.add(name)) : () => open(name),
        onLongPress: selecting ? null : () => showActions(context, title: name, actions: rowActions(s)),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(4, 6, 4, 6),
          child: Row(children: [
            if (selecting) SelectBox(value: sel, onChanged: (v) => setState(() => v ? selected.add(name) : selected.remove(name))) else Padding(padding: const EdgeInsets.symmetric(horizontal: 10), child: Icon(Icons.circle, size: 10, color: color)),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Wrap(spacing: 6, runSpacing: 2, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  Text(timers ? name.replaceAll(RegExp(r'\.timer$'), '') : _short(name), style: const TextStyle(fontWeight: FontWeight.w600)),
                  if (s['custom'] == true) StatusChip('yours', color: nx.accent2),
                  if (s['template'] == true) StatusChip('template', color: nx.muted),
                ]),
                const Gap(2),
                Text(subtitle, maxLines: timers ? 3 : 2, overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.text2, fontSize: 12.5)),
                const Gap(4),
                Wrap(spacing: 6, runSpacing: 4, children: [
                  StatusChip('${s['active'] ?? ''}${'${s['sub'] ?? ''}'.isNotEmpty && !timers ? ' · ${s['sub']}' : ''}', color: color),
                  if ('${s['state'] ?? ''}'.isNotEmpty) StatusChip('boot: ${s['state']}', color: s['state'] == 'enabled' ? nx.good : (s['state'] == 'masked' ? nx.bad : nx.muted)),
                ]),
              ]),
            ),
            if (busy)
              const Padding(padding: EdgeInsets.all(12), child: SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)))
            else if (!selecting)
              IconButton(icon: const Icon(Icons.more_vert), tooltip: 'Actions', onPressed: () => showActions(context, title: name, actions: rowActions(s))),
          ]),
        ),
      ),
    );
  }
}


/// A unit's detail: its state, the actions as buttons, `systemctl status` and its last log lines.
class _UnitDetail extends StatefulWidget {
  const _UnitDetail({required this.view, required this.name});
  final _SystemdViewState view;
  final String name;
  @override
  State<_UnitDetail> createState() => _UnitDetailState();
}

class _UnitDetailState extends State<_UnitDetail> {
  final _key = GlobalKey<AsyncViewState<Map<String, dynamic>>>();

  @override
  Widget build(BuildContext context) {
    final v = widget.view;
    final s = v.rowOf(widget.name) ?? {'name': widget.name};
    final nx = Nx.of(context);
    final template = s['template'] == true;
    Future<void> act(Future<void> Function() f) async {
      await f();
      if (mounted) setState(() {});
      _key.currentState?.reload(quiet: true);
    }

    final buttons = v.rowActions(s).where((a) => a.label != 'Status & logs').toList();
    return ListView(
      padding: EdgeInsets.all(pagePadding(context)),
      children: [
        Text(widget.name, style: const TextStyle(fontSize: 17, fontWeight: FontWeight.w600)),
        if ('${s['description'] ?? ''}'.isNotEmpty) Text('${s['description']}', style: TextStyle(color: nx.text2)),
        const Gap(8),
        Wrap(spacing: 6, runSpacing: 6, children: [
          StatusChip('${s['active'] ?? '?'}${'${s['sub'] ?? ''}'.isNotEmpty ? ' · ${s['sub']}' : ''}', color: activeColor(context, s['active'])),
          if ('${s['state'] ?? ''}'.isNotEmpty) StatusChip('boot: ${s['state']}'),
          if (s['custom'] == true) StatusChip('yours', color: nx.accent2),
        ]),
        const Gap(12),
        Wrap(spacing: 8, runSpacing: 8, children: [
          for (final a in buttons)
            a.primary
                ? OutlinedButton.icon(style: OutlinedButton.styleFrom(foregroundColor: nx.bad), onPressed: () => act(() async => a.onPressed?.call()), icon: Icon(a.icon, size: 18), label: Text(a.label))
                : OutlinedButton.icon(onPressed: v.pending.contains(widget.name) ? null : () => act(() async => a.onPressed?.call()), icon: Icon(a.icon, size: 18), label: Text(a.label)),
        ]),
        const Gap(14),
        if (template)
          Text('A template: it runs as name@instance. Start an instance of it (for example with a unit that wants it).', style: TextStyle(color: nx.muted))
        else
          AsyncView<Map<String, dynamic>>(
            key: _key,
            load: () async => asMap(await v.c.request(context, 'POST', '${v.c.base}/services/${Uri.encodeComponent(widget.name)}/status', body: {'scope': v.apiScope, 'lines': 300})),
            builder: (context, d, reload) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Row(children: [
                const Expanded(child: Text('Status', style: TextStyle(fontWeight: FontWeight.w600))),
                IconButton(icon: const Icon(Icons.refresh), tooltip: 'Refresh', onPressed: reload),
                IconButton(icon: const Icon(Icons.open_in_full), tooltip: 'Full screen', onPressed: () => v.showStatus(s)),
              ]),
              MonoBlock('${d['status'] ?? ''}'.isEmpty ? '(no status)' : '${d['status']}'),
              const Gap(12),
              Text('Last log lines${d['logUnit'] != null && '${d['logUnit']}' != widget.name ? ' (${d['logUnit']})' : ''}', style: const TextStyle(fontWeight: FontWeight.w600)),
              const Gap(6),
              MonoBlock('${d['logs'] ?? ''}'.isEmpty ? '(nothing logged)' : '${d['logs']}', maxHeight: 480),
            ]),
          ),
      ],
    );
  }
}
