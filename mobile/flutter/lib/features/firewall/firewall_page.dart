// The Firewall menu (web/js/firewall.js): ufw, firewalld and plain iptables / ip6tables on the machine picked for
// the Linux menus (same connection). Every change goes through the server's safety net unless it is switched off:
// when a new SSH login fails after a change, the old rules come back.
import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../services/bulk.dart';
import '../services/linux_api.dart';
import '../services/linux_host.dart';
import '../services/ui_bits.dart';
import 'fw_edit.dart';
import 'fw_rules.dart';

const _tools = ['ufw', 'firewalld', 'iptables'];

class FirewallPage extends StatelessWidget {
  const FirewallPage({super.key});
  @override
  Widget build(BuildContext context) => LinuxScope(builder: (context, c) => _FirewallView(c: c));
}

class _FirewallView extends StatefulWidget {
  const _FirewallView({required this.c});
  final LinuxCtx c;
  @override
  State<_FirewallView> createState() => _FirewallViewState();
}

/// One row of the list: a rule, or (iptables) the head of a chain.
class _Row {
  _Row({required this.id, required this.label, this.ssh = false, this.head, this.rule, this.chain, this.kind, this.value});
  final String id, label;
  final bool ssh;
  final Map<String, dynamic>? head; // a chain (its head row)
  final Map<String, dynamic>? rule;
  final String? chain, kind, value;
}

class _FirewallViewState extends State<_FirewallView> {
  // remembered (Prefs 'firewall.tab', 'firewall.family', 'firewall.table'); the safety net is not: it is on again
  // at each start, so a forgotten "off" never locks anyone out later
  static String? get lastTab => Prefs.str('firewall.tab');
  static set lastTab(String? v) => Prefs.setStr('firewall.tab', v);
  static String get family => Prefs.str('firewall.family') ?? '4';
  static set family(String v) => Prefs.setStr('firewall.family', v);
  static String get table => Prefs.str('firewall.table') ?? 'filter';
  static set table(String v) => Prefs.setStr('firewall.table', v);
  static bool safety = true;
  Map<String, dynamic>? overview;
  final data = <String, Map<String, dynamic>?>{};
  String? tab, zone, error, applying, loadedKey;
  bool loading = false;
  String query = '';
  bool selecting = false;
  final selected = <String>{};

  LinuxCtx get c => widget.c;
  String get base => '${c.base}/firewall';
  Map<String, dynamic>? get d => tab == null ? null : data[tab];
  List<String> get tools => overview == null ? [] : _tools.where((t) => asMap(overview![t])['installed'] == true).toList();
  String get sshPort => '${c.machine?['port'] ?? ''}'.isEmpty ? '22' : '${c.machine!['port']}';

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  @override
  void didUpdateWidget(_FirewallView old) {
    super.didUpdateWidget(old);
    if (c.key != loadedKey && !loading) {
      overview = null;
      data.clear();
      tab = null;
      zone = null;
      _refresh();
    }
  }

  Future<void> _refresh() async {
    if (!c.connected) return;
    final k = c.key;
    setState(() => loading = true);
    try {
      final o = asMap(await c.request(context, 'GET', base));
      if (k != c.key || !mounted) return;
      overview = o;
      if (!tools.contains(tab)) {
        tab = asMap(o['ufw'])['active'] == true
            ? 'ufw'
            : asMap(o['firewalld'])['running'] == true
                ? 'firewalld'
                : (tools.contains(lastTab) ? lastTab : tools.firstOrNull);
      }
      await _loadTab();
      error = null;
    } catch (e) {
      if (k == c.key) error = '$e';
    } finally {
      loadedKey = k;
      if (mounted) setState(() => loading = false);
    }
  }

  Future<void> _loadTab() async {
    final t = tab;
    if (t == null) return;
    final r = asMap(await c.request(context, 'GET', '$base/$t', query: t == 'iptables' ? {'family': family, 'table': table} : null));
    if (t != tab) return;
    data[t] = r;
    if (t == 'ufw') asMap(overview?['ufw'])['active'] = r['active'];
    if (t == 'firewalld') {
      asMap(overview?['firewalld'])['running'] = r['running'];
      final zones = mapList(r['zones']);
      if (!zones.any((z) => z['name'] == zone)) zone = '${r['defaultZone'] ?? ''}'.isNotEmpty ? '${r['defaultZone']}' : zones.firstOrNull?['name']?.toString();
    }
  }

  Future<void> _reloadTab() async {
    try {
      await _loadTab();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() {});
  }

  void setTab(String t) {
    if (t == tab) return;
    setState(() {
      tab = t;
      lastTab = t;
      selected.clear();
    });
    _reloadTab();
  }

  // ---------- changes ----------

  /// Runs one change; answers an error message (null: it ran), shows what the safety net did.
  Future<String?> apply(FwCall call) async {
    final (tool, op, body, label) = call;
    setState(() => applying = safety ? '$label: applying, then checking that a new SSH login still works…' : '$label: applying…');
    try {
      final res = asMap(await c.request(context, 'POST', '$base/$tool/$op', body: {...body, 'safety': safety}));
      if (!mounted) return null;
      final check = res['check'];
      if (check == 'kept') {
        toast(context, '$label. ${res['message'] ?? ''}');
      } else if (check == 'off') {
        toast(context, '$label: done');
      } else {
        await showDialog<void>(
          context: context,
          builder: (ctx) => AlertDialog(
            title: Text(check == 'reverted' ? 'Change undone' : 'Locked out'),
            content: Text('$label\n\n${res['message'] ?? ''}'),
            actions: [FilledButton(onPressed: () => Navigator.pop(ctx), child: const Text('OK'))],
          ),
        );
      }
      return null;
    } catch (e) {
      return '$e';
    } finally {
      applying = null;
      try {
        await _loadTab();
        if (tool != 'iptables' && mounted) overview = asMap(await c.request(context, 'GET', base));
      } catch (e) {
        if (mounted) toast(context, '$e', error: true);
      }
      if (mounted) setState(() {});
    }
  }

  Future<void> runChange(FwCall call) async {
    final e = await apply(call);
    if (e != null && mounted) toast(context, e, error: true);
  }

  Future<void> op(String o, [Map<String, dynamic> extra = const {}]) async {
    final d = this.d;
    if (d == null) return;
    if (tab == 'ufw') {
      if (o == 'enable') {
        final port = sshPort;
        final allowsSsh = mapList(d['rules']).any((r) {
          final f = parseUfw('${r['text']}');
          if (f == null || !['allow', 'limit'].contains(f.action) || f.direction != 'in') return false;
          if (RegExp(r'^(OpenSSH|SSH)$', caseSensitive: false).hasMatch(f.app)) return true;
          final ports = f.port.split(',');
          if (ports.contains(port)) return true;
          final p = int.tryParse(port) ?? 22;
          return ports.any((x) => x.contains(':') && (int.tryParse(x.split(':')[0]) ?? 99999) <= p && p <= (int.tryParse(x.split(':')[1]) ?? 0));
        });
        if (asMap(d['defaults'])['incoming'] != 'allow' && !allowsSsh) {
          final r = await choose(context,
              title: 'Allow SSH first?',
              message: 'No rule allows SSH (port $port) and incoming connections are ${asMap(d['defaults'])['incoming']} by default, so turning ufw on would lock you out.',
              buttons: [('add', 'Allow $port/tcp, then enable', false), ('anyway', 'Enable anyway', true)]);
          if (r == null) return;
          if (r == 'add') {
            final e = await apply(('ufw', 'add', {'text': "allow $port/tcp comment 'SSH (added by Neximus)'"}, 'Allow $port/tcp'));
            if (e != null) {
              if (mounted) toast(context, e, error: true);
              return;
            }
          }
        }
        return runChange(('ufw', 'enable', {}, 'Enable ufw'));
      }
      if (o == 'disable') {
        if (!await confirm(context, 'Turn ufw off?', message: 'Every port is open again until you enable it.', ok: 'Disable', danger: true)) return;
        return runChange(('ufw', 'disable', {}, 'Disable ufw'));
      }
      if (o == 'reload') return runChange(('ufw', 'reload', {}, 'Reload ufw'));
      if (o == 'default') return runChange(('ufw', 'default', extra, 'Default ${extra['direction']}: ${extra['policy']}'));
    }
    if (tab == 'firewalld') {
      if (o == 'start') return runChange(('firewalld', 'start', {}, 'Start firewalld'));
      if (o == 'stop') {
        if (!await confirm(context, 'Stop firewalld?', message: 'It stops and won\'t start at boot; the server has no firewall until you start it again.', ok: 'Stop', danger: true)) return;
        return runChange(('firewalld', 'stop', {}, 'Stop firewalld'));
      }
      if (o == 'reload') return runChange(('firewalld', 'reload', {}, 'Reload firewalld'));
      if (o == 'default-zone') return runChange(('firewalld', 'default-zone', {'zone': zone}, 'Default zone: $zone'));
      if (o == 'masquerade') return runChange(('firewalld', 'masquerade', {'zone': zone, 'on': extra['on']}, 'Masquerade ${extra['on'] == true ? 'on' : 'off'} in $zone'));
    }
    if (tab == 'iptables') {
      final at = {'family': family, 'table': table};
      final saved = asMap(d['saved']);
      if (o == 'save') return runChange(('iptables', 'save', at, 'Saved to ${saved['file']}'));
      if (o == 'reload') {
        if (!await confirm(context, 'Reload the saved rules?',
            message: 'The live ${family == '6' ? 'IPv6' : 'IPv4'} rules are replaced by ${saved['file']}. Rules added since it was saved (also by Docker or other tools) are gone until they add them again.', ok: 'Reload', danger: true)) {
          return;
        }
        return runChange(('iptables', 'reload', at, 'Reload saved rules'));
      }
      if (o == 'new-chain') {
        if (!mounted) return;
        final name = await prompt(context, 'New chain in $table', hint: 'Name (jump to it from a rule with target set to its name)', ok: 'Create');
        if (name == null || name.trim().isEmpty) return;
        return runChange(('iptables', 'new-chain', {...at, 'chain': name.trim()}, 'Chain ${name.trim()}'));
      }
      if (o == 'policy') {
        if (extra['policy'] == 'DROP') {
          final ok = await confirm(context, '${extra['chain']} policy DROP?',
              message: 'Packets that no rule in ${extra['chain']} accepts are dropped. Make sure a rule accepts SSH${extra['chain'] == 'INPUT' ? ' and established connections (-m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT)' : ''} first.',
              ok: 'Set DROP',
              danger: true);
          if (!ok) return setState(() {});
        }
        return runChange(('iptables', 'policy', {...at, 'chain': extra['chain'], 'policy': extra['policy']}, '${extra['chain']} policy ${extra['policy']}'));
      }
    }
  }

  Future<void> openEdit({Map<String, dynamic>? rule, String? kind, String? value, String? chain}) async {
    final d = this.d;
    if (d == null || tab == null) return;
    await Navigator.of(context).push(MaterialPageRoute(
      builder: (_) => FwEditPage(tab: tab!, data: d, run: apply, zone: zone, family: family, table: table, rule: rule, kind: kind, value: value, chain: chain),
    ));
  }

  Future<void> deleteRow(_Row r) async {
    final text = rowText(r);
    if (!await confirm(context, r.head != null ? 'Delete chain ${r.chain}?' : 'Delete this rule?', message: text, ok: 'Delete', danger: true)) return;
    if (tab == 'ufw') return runChange(('ufw', 'delete', {'old': r.rule!['text']}, 'Delete rule ${r.rule!['index']}'));
    if (tab == 'firewalld') return runChange(('firewalld', 'delete', {'zone': zone, 'kind': r.kind, 'old': r.value}, 'Remove ${kindLabel(r.kind!).toLowerCase()} ${r.value}'));
    final at = {'family': family, 'table': table, 'chain': r.chain};
    if (r.head != null) return runChange(('iptables', 'delete-chain', at, 'Delete chain ${r.chain}'));
    return runChange(('iptables', 'delete', {...at, 'num': r.rule!['num'], 'old': r.rule!['line']}, 'Delete ${r.chain} rule ${r.rule!['num']}'));
  }

  String rowText(_Row r) {
    if (r.head != null) return 'Chain ${r.chain} ($table)';
    if (tab == 'ufw') return 'ufw ${r.rule?['text'] ?? ''}';
    if (tab == 'firewalld') return r.value ?? '';
    return '${r.rule?['line'] ?? ''}';
  }

  List<PageAction> rowActions(_Row r) => [
        if (r.head == null) PageAction(Icons.edit_outlined, 'Edit…', () => openEdit(rule: r.rule, kind: r.kind, value: r.value, chain: r.chain)),
        if (tab == 'iptables') PageAction(Icons.add, '+ Rule in this chain…', () => openEdit(chain: r.chain)),
        if (r.head == null) PageAction(Icons.copy, 'Copy the rule', () => copyText(context, rowText(r).trim())),
        if (r.head == null || r.head!['builtin'] != true) PageAction(Icons.delete_outline, r.head != null ? 'Delete chain…' : 'Delete…', () => deleteRow(r), primary: true),
      ];

  // ---------- the rows of the tab ----------

  List<_Row> rows() {
    final d = this.d;
    if (d == null) return [];
    final port = sshPort;
    if (tab == 'ufw') {
      return [
        for (final r in mapList(d['rules']))
          () {
            final f = parseUfw('${r['text']}');
            final ssh = f != null && (f.action == 'allow' || f.action == 'limit') && f.direction == 'in' && (RegExp(r'^(open)?ssh$', caseSensitive: false).hasMatch(f.app) || f.port.split(',').contains(port));
            return _Row(id: 'u:${r['text']}', label: '${r['text']}', ssh: ssh, rule: r);
          }(),
      ];
    }
    if (tab == 'firewalld') {
      if (d['running'] != true) return [];
      final z = mapList(d['zones']).where((x) => x['name'] == zone).firstOrNull;
      if (z == null) return [];
      return [
        for (final e in fwdKinds.entries)
          for (final v in strList(z[e.key]))
            _Row(id: 'f:${e.value.$1}=$v', label: '${e.value.$2} $v', kind: e.value.$1, value: v, ssh: (e.value.$1 == 'service' && v == 'ssh') || (e.value.$1 == 'port' && v == '$port/tcp')),
      ];
    }
    final out = <_Row>[];
    for (final ch in mapList(d['chains'])) {
      final name = '${ch['name']}';
      out.add(_Row(id: 'c:$name', label: name, head: ch, chain: name));
      final seen = <String, int>{};
      for (final r in mapList(ch['rules'])) {
        final line = '${r['line']}';
        final n = seen[line] ?? 0;
        seen[line] = n + 1;
        out.add(_Row(id: 'i:$name\t$n\t$line', label: '$name ${r['spec']}', chain: name, rule: r, ssh: r['target'] == 'ACCEPT' && RegExp('--dport $port( |\$)').hasMatch('${r['spec']}')));
      }
    }
    return out;
  }

  bool matches(String text) => query.toLowerCase().split(RegExp(r'\s+')).where((t) => t.isNotEmpty).every((t) => text.toLowerCase().contains(t));

  BulkAction bulkDelete(Map<String, _Row> byId) => BulkAction(
        name: 'delete',
        label: 'Delete',
        icon: Icons.delete_outline,
        verb: 'Deleting',
        danger: true,
        subtitle: 'The rules are removed in one change, and checked once at the end.',
        applies: (id) => byId[id] == null ? 'gone' : null,
        warn: (id) => byId[id]?.ssh == true ? 'lets SSH in: without it you may be locked out' : null,
        notes: (ids) => ids.isEmpty ? [] : [safety ? 'Safety net on: if a new SSH login fails afterwards, all ${ids.length} come back.' : 'Safety net off: a delete that locks you out stays.'],
        chunk: 500,
        runMany: (ids) async {
          if (!mounted) return [];
          setState(() => applying = safety ? 'Deleting rules: applying, then checking that a new SSH login still works…' : 'Deleting rules: applying…');
          try {
            final r = asMap(await c.request(context, 'POST', '$base/$tab/bulk', body: {'action': 'delete', 'ids': ids, 'zone': zone, 'family': family, 'table': table, 'safety': safety}));
            if ((r['check'] == 'reverted' || r['check'] == 'pending') && mounted) {
              await showDialog<void>(
                context: context,
                builder: (ctx) => AlertDialog(title: Text(r['check'] == 'reverted' ? 'Change undone' : 'Locked out'), content: Text('${r['message'] ?? ''}'), actions: [FilledButton(onPressed: () => Navigator.pop(ctx), child: const Text('OK'))]),
              );
            }
            return BulkResult.fromJson(r['results']);
          } finally {
            applying = null;
          }
        },
      );

  // ---------- view ----------

  @override
  Widget build(BuildContext context) {
    final offline = linuxOffline(context, c);
    final nx = Nx.of(context);
    final all = rows();
    final shown = tab == 'iptables'
        ? () {
            // a chain's head stays while one of its rules (or its name) matches
            final out = <_Row>[];
            for (final r in all) {
              if (r.head != null) {
                final has = all.any((x) => x.head == null && x.chain == r.chain && matches(x.label));
                if (query.isEmpty || has || matches(r.chain!)) out.add(r);
              } else if (matches(r.label)) {
                out.add(r);
              }
            }
            return out;
          }()
        : all.where((r) => matches(r.label)).toList();
    final selectable = shown.where((r) => r.head == null).toList();
    final byId = {for (final r in all.where((r) => r.head == null)) r.id: r};
    final d = this.d;
    final canAdd = d != null && !(tab == 'firewalld' && d['running'] != true);
    return NxPage(
      title: 'Firewall',
      actions: [
        if (offline == null) PageAction(selecting ? Icons.checklist_rtl : Icons.checklist, selecting ? 'Stop selecting' : 'Select', () => setState(() {
              selecting = !selecting;
              selected.clear();
            })),
        if (offline == null) PageAction(Icons.refresh, 'Refresh', loading ? null : _refresh),
      ],
      fab: offline == null && canAdd && !selecting && applying == null
          ? FloatingActionButton.extended(onPressed: () => openEdit(), icon: const Icon(Icons.add), label: Text(tab == 'firewalld' ? 'Add' : 'Add rule'))
          : null,
      body: Scaffold(
        backgroundColor: Colors.transparent,
        bottomNavigationBar: selecting
            ? BulkBar(
                count: selected.length,
                total: selectable.length,
                onAll: () => setState(() => selected.addAll(selectable.map((r) => r.id))),
                onNone: () => setState(selected.clear),
                onClose: () => setState(() {
                  selecting = false;
                  selected.clear();
                }),
                actions: [bulkDelete(byId)],
                onAction: (a) async {
                  final ran = await runBulk(context, a, selected.toList(), label: (id) => byId[id]?.label ?? id, one: 'rule', many: 'rules');
                  if (ran) {
                    selected.clear();
                    await _reloadTab();
                  }
                },
              )
            : null,
        body: Column(children: [
          LinuxHostBar(c: c),
          if (offline != null)
            Expanded(child: offline)
          else
            Expanded(
              child: RefreshIndicator(
                onRefresh: _refresh,
                child: CustomScrollView(slivers: [
                  SliverToBoxAdapter(child: _head(context, nx)),
                  if (error != null && overview == null)
                    SliverToBoxAdapter(child: Padding(padding: const EdgeInsets.only(top: 30), child: ErrorView(error: error!, onRetry: _refresh)))
                  else if (d == null)
                    SliverToBoxAdapter(
                      child: Padding(
                        padding: const EdgeInsets.only(top: 30),
                        child: EmptyState(icon: Icons.local_fire_department_outlined, title: loading ? 'Loading…' : (overview != null && tools.isEmpty ? 'No firewall tool on this server' : 'Loading…')),
                      ),
                    )
                  else if (shown.isEmpty)
                    SliverToBoxAdapter(
                      child: Padding(
                        padding: const EdgeInsets.only(top: 30),
                        child: EmptyState(
                          icon: Icons.rule,
                          title: query.isNotEmpty
                              ? 'Nothing matches'
                              : tab == 'ufw'
                                  ? 'No rules yet'
                                  : tab == 'firewalld'
                                      ? (d['running'] == true ? 'Nothing allowed in this zone yet' : 'firewalld is not running')
                                      : 'No chains',
                          message: tab == 'ufw' && query.isEmpty
                              ? 'Tap + Add rule${d['active'] == true ? '' : ', allow SSH first, then Enable'}.'
                              : (tab == 'firewalld' && d['running'] != true ? 'Start it to see and change its zones.' : null),
                        ),
                      ),
                    )
                  else
                    SliverPadding(
                      padding: const EdgeInsets.only(bottom: 96),
                      sliver: SliverList.builder(itemCount: shown.length, itemBuilder: (context, i) => _row(context, shown[i], nx)),
                    ),
                ]),
              ),
            ),
        ]),
      ),
    );
  }

  Widget _head(BuildContext context, Nx nx) {
    final o = overview;
    final d = this.d;
    final busy = applying != null;
    final notes = <String>[];
    if (applying != null) {
      notes.add(applying!);
    } else if (error != null) {
      notes.add(error!);
    } else if (o != null && tools.isEmpty) {
      notes.add('No firewall tool found (ufw, firewalld or iptables).${o['nft'] == true ? ' This server only has nftables (nft), which this menu does not manage.' : ''}');
    } else if (tab == 'iptables' && d != null) {
      if (asMap(o?['ufw'])['active'] == true) notes.add('ufw is on: it rewrites these rules on reload, so change them in the ufw tab.');
      if (asMap(o?['firewalld'])['running'] == true) notes.add('firewalld is running: manage the firewall in its tab; rules added here are lost when it reloads.');
      final s = asMap(d['saved']);
      notes.add(s['exists'] == true ? 'Saved file: ${s['file']}${s['differs'] == true ? ' — the live rules have unsaved changes.' : ' (matches the live rules).'}' : 'Not saved yet. Save writes ${s['file']}.');
      if (s['persist'] == 'none') notes.add('Nothing on this server loads that file at boot; install iptables-persistent (Debian/Ubuntu) or iptables-services (RHEL) for that.');
    } else if (tab == 'firewalld' && d?['running'] == true) {
      final z = mapList(d!['zones']).where((x) => x['name'] == zone).firstOrNull;
      if (z != null) {
        notes.add('Zone ${z['name']}: target ${'${z['target'] ?? ''}'.isEmpty ? 'default' : z['target']} · interfaces ${strList(z['interfaces']).isEmpty ? '-' : strList(z['interfaces']).join(', ')}${z['isDefault'] == true ? ' · default zone' : ''}. Changes apply now and are saved (permanent).');
      }
    }
    if (!safety && applying == null) notes.add('Safety net off: a change that locks you out stays.');
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      if (o != null && tools.isNotEmpty)
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
          child: ChipsRow(padding: EdgeInsets.zero, children: [
            for (final t in tools)
              ChoiceChip(
                selected: tab == t,
                onSelected: (_) => setTab(t),
                label: Text(t == 'ufw'
                    ? 'ufw · ${asMap(o['ufw'])['active'] == true ? 'on' : 'off'}'
                    : t == 'firewalld'
                        ? 'firewalld · ${asMap(o['firewalld'])['running'] == true ? 'on' : 'off'}'
                        : 'iptables'),
              ),
          ]),
        ),
      if (d != null) Padding(padding: const EdgeInsets.fromLTRB(12, 8, 12, 0), child: _controls(context, nx, d, busy)),
      SwitchListTile(
        dense: true,
        contentPadding: const EdgeInsets.symmetric(horizontal: 12),
        title: const Text('Safety net'),
        subtitle: const Text('Undo a change when a new SSH login fails after it'),
        value: safety,
        onChanged: (v) => setState(() => safety = v),
      ),
      for (final n in notes) NoteBox(n, icon: applying != null ? Icons.hourglass_top : Icons.info_outline, color: applying != null ? nx.warn : null),
      if (busy || loading) const LinearProgressIndicator(minHeight: 2),
      Padding(padding: const EdgeInsets.fromLTRB(12, 6, 12, 6), child: SearchField(hint: 'Search rules', onChanged: (v) => setState(() => query = v))),
    ]);
  }

  Widget _controls(BuildContext context, Nx nx, Map<String, dynamic> d, bool busy) {
    if (tab == 'ufw') {
      final defs = asMap(d['defaults']);
      final active = d['active'] == true;
      Widget policy(String dir, String label) => SizedBox(
            width: 150,
            child: Pick<String>(
              label: label,
              value: '${defs[dir] ?? ''}',
              items: const [('allow', 'allow'), ('deny', 'deny'), ('reject', 'reject')],
              onChanged: busy ? null : (v) => op('default', {'direction': dir, 'policy': v}),
            ),
          );
      return Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
        StatusChip(active ? 'active' : 'inactive', color: active ? nx.good : nx.muted),
        active ? OutlinedButton(onPressed: busy ? null : () => op('disable'), child: const Text('Disable')) : FilledButton(onPressed: busy ? null : () => op('enable'), child: const Text('Enable')),
        if (active) OutlinedButton(onPressed: busy ? null : () => op('reload'), child: const Text('Reload')),
        policy('incoming', 'Incoming'),
        policy('outgoing', 'Outgoing'),
        policy('routed', 'Routed'),
      ]);
    }
    if (tab == 'firewalld') {
      if (d['running'] != true) {
        return Wrap(spacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
          StatusChip('${d['state'] ?? 'not running'}'),
          FilledButton(onPressed: busy ? null : () => op('start'), child: const Text('Start firewalld')),
        ]);
      }
      final zones = mapList(d['zones']);
      final z = zones.where((x) => x['name'] == zone).firstOrNull;
      return Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
        StatusChip('running', color: nx.good),
        SizedBox(
          width: 220,
          child: Pick<String>(
            label: 'Zone',
            value: zone,
            items: [for (final x in zones) ('${x['name']}', '${x['name']}${x['isDefault'] == true ? ' (default)' : ''}${x['active'] == true ? ' ●' : ''}')],
            onChanged: busy ? null : (v) => setState(() {
                  zone = v;
                  selected.clear();
                }),
          ),
        ),
        if (z != null && z['isDefault'] != true) OutlinedButton(onPressed: busy ? null : () => op('default-zone'), child: const Text('Make default')),
        if (z != null)
          FilterChip(label: const Text('Masquerade (NAT)'), selected: z['masquerade'] == true, onSelected: busy ? null : (v) => op('masquerade', {'on': v})),
        OutlinedButton(onPressed: busy ? null : () => op('reload'), child: const Text('Reload')),
        OutlinedButton(style: OutlinedButton.styleFrom(foregroundColor: nx.bad), onPressed: busy ? null : () => op('stop'), child: const Text('Stop firewalld')),
      ]);
    }
    final saved = asMap(d['saved']);
    return Wrap(spacing: 8, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
      SizedBox(
        width: 170,
        child: Pick<String>(
          label: 'Family',
          value: family,
          items: [('4', 'IPv4 (iptables)'), if (asMap(overview?['iptables'])['ipv6'] == true) ('6', 'IPv6 (ip6tables)')],
          onChanged: busy
              ? null
              : (v) {
                  family = v;
                  data['iptables'] = null;
                  setState(selected.clear);
                  _reloadTab();
                },
        ),
      ),
      SizedBox(
        width: 130,
        child: Pick<String>(
          label: 'Table',
          value: table,
          items: [for (final t in iptTargets.keys) (t, t)],
          onChanged: busy
              ? null
              : (v) {
                  table = v;
                  data['iptables'] = null;
                  setState(selected.clear);
                  _reloadTab();
                },
        ),
      ),
      OutlinedButton.icon(onPressed: busy ? null : () => op('new-chain'), icon: const Icon(Icons.add, size: 18), label: const Text('Chain')),
      saved['differs'] == true
          ? FilledButton(onPressed: busy ? null : () => op('save'), child: const Text('Save *'))
          : OutlinedButton(onPressed: busy ? null : () => op('save'), child: const Text('Save')),
      OutlinedButton(onPressed: busy || saved['exists'] != true ? null : () => op('reload'), child: const Text('Reload')),
    ]);
  }

  Color _actionColor(Nx nx, String a) => switch (a) {
        'allow' || 'ACCEPT' => nx.good,
        'limit' => nx.warn,
        'deny' || 'DROP' => nx.bad,
        'reject' || 'REJECT' => nx.warn,
        'RETURN' || 'LOG' || 'MASQUERADE' || 'SNAT' || 'DNAT' || 'REDIRECT' => nx.accent2,
        _ => nx.muted,
      };

  Widget _row(BuildContext context, _Row r, Nx nx) {
    final busy = applying != null;
    if (r.head != null) {
      final ch = r.head!;
      final builtin = ch['builtin'] == true;
      final pol = '${ch['policy'] ?? ''}';
      final count = mapList(ch['rules']).length;
      return Padding(
        padding: const EdgeInsets.fromLTRB(12, 14, 6, 2),
        child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 8, runSpacing: 4, children: [
          Text('${r.chain}', style: const TextStyle(fontWeight: FontWeight.w700, fontSize: 15)),
          if (builtin && ['ACCEPT', 'DROP'].contains(pol) && table == 'filter')
            SizedBox(
              width: 140,
              child: Pick<String>(label: 'Policy', value: pol, items: const [('ACCEPT', 'ACCEPT'), ('DROP', 'DROP')], onChanged: busy ? null : (v) => op('policy', {'chain': r.chain, 'policy': v})),
            )
          else if (builtin)
            Text('policy ${pol.isEmpty ? '-' : pol}', style: TextStyle(color: nx.muted, fontSize: 12.5))
          else
            StatusChip('your chain', color: nx.accent2),
          Text(plural(count, 'rule'), style: TextStyle(color: nx.muted, fontSize: 12.5)),
          TextButton.icon(onPressed: busy ? null : () => openEdit(chain: r.chain), icon: const Icon(Icons.add, size: 18), label: const Text('Rule')),
          if (!builtin) TextButton(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: busy ? null : () => deleteRow(r), child: const Text('Delete chain')),
        ]),
      );
    }
    String badge, body, sub = '';
    if (tab == 'ufw') {
      final text = '${r.rule!['text']}';
      final f = parseUfw(text);
      badge = f?.action ?? splitArgs(text)?.firstOrNull ?? '';
      body = f != null ? text.replaceFirst(RegExp(r'^\S+(\s+(in|out))?(\s+on\s+\S+)?\s*'), '').replaceFirst(RegExp(r'''\s+comment\s+(['"]).*\1\s*$'''), '') : text;
      final extra = [
        '#${r.rule!['index']}',
        if (f != null && (f.direction == 'out' || f.iface.isNotEmpty)) '${f.direction}${f.iface.isNotEmpty ? ' on ${f.iface}' : ''}',
        if (f != null && f.comment.isNotEmpty) f.comment,
      ];
      sub = extra.join(' · ');
    } else if (tab == 'firewalld') {
      badge = kindLabel(r.kind!);
      body = r.value!;
    } else {
      badge = '${r.rule!['target'] ?? '-'}';
      body = '${r.rule!['spec']}';
      sub = '#${r.rule!['num']}';
    }
    final color = tab == 'firewalld' ? (r.kind == 'rich-rule' ? nx.accent2 : nx.good) : _actionColor(nx, badge);
    final sel = selected.contains(r.id);
    return Card(
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: selecting ? () => setState(() => sel ? selected.remove(r.id) : selected.add(r.id)) : (busy ? null : () => openEdit(rule: r.rule, kind: r.kind, value: r.value, chain: r.chain)),
        onLongPress: selecting || busy ? null : () => showActions(context, title: rowText(r), actions: rowActions(r)),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(4, 8, 4, 8),
          child: Row(children: [
            if (selecting) SelectBox(value: sel, onChanged: (v) => setState(() => v ? selected.add(r.id) : selected.remove(r.id))) else const SizedBox(width: 10),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  StatusChip(badge, color: color),
                  if (sub.isNotEmpty) Text(sub, style: TextStyle(color: nx.muted, fontSize: 12)),
                  if (r.ssh) StatusChip('SSH', color: nx.warn, icon: Icons.key),
                ]),
                const Gap(4),
                Text(body, style: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text)),
              ]),
            ),
            if (!selecting) IconButton(icon: const Icon(Icons.more_vert), tooltip: 'Actions', onPressed: busy ? null : () => showActions(context, title: rowText(r), actions: rowActions(r))),
          ]),
        ),
      ),
    );
  }
}

