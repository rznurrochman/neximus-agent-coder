// Cloudflare Tunnel: the API token (encrypted on the server), account / zone, the tunnels with their live status,
// ingress, rotate, install command, delete (one or several), a manual config (no token).
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'access_common.dart';

String _enc(String s) => Uri.encodeComponent(s);

/// The install lines of a tunnel's token (new tunnel, rotate, install command).
Future<void> showInstall(BuildContext context, String title, Map<String, dynamic> x) {
  final nx = Nx.of(context);
  final warnings = asStrings(x['warnings']);
  return showTextDialog(context, title, [
    Text('The token lets anyone run this tunnel: send it privately.', style: TextStyle(color: nx.bad)),
    const Gap(8),
    MonoBlock(str(x, 'install')),
    const Gap(8),
    Align(
      alignment: Alignment.centerLeft,
      child: OutlinedButton.icon(onPressed: () => copyText(context, str(x, 'command')), icon: const Icon(Icons.copy, size: 18), label: const Text('Copy the Linux command')),
    ),
    if (warnings.isNotEmpty) ...[const Gap(8), Text(warnings.join('; '), style: TextStyle(color: nx.warn))],
  ]);
}

class _Row {
  _Row(this.api, this.rec);
  final Map<String, dynamic>? api;
  final Map<String, dynamic>? rec;
  String get id => str(api ?? rec, 'id');
  String get name => str(api ?? rec, 'name');
  /// api (made here) | foreign (not made by Neximus) | manual | missing (gone at Cloudflare)
  String get mode => api != null ? (rec != null ? 'api' : 'foreign') : (str(rec, 'mode') == 'manual' ? 'manual' : 'missing');
}

class CfTab extends StatefulWidget {
  const CfTab({super.key, required this.model});
  final AccessModel model;
  @override
  State<CfTab> createState() => _CfTabState();
}

class _CfTabState extends State<CfTab> with AutomaticKeepAliveClientMixin {
  final Set<String> _sel = {};
  bool _busy = false;

  AccessModel get model => widget.model;

  @override
  bool get wantKeepAlive => true;

  List<_Row> _rows() {
    final c = model.cf;
    final tunnels = asMaps(c['tunnels']);
    final saved = asMaps(c['saved']);
    final rows = [for (final t in tunnels) _Row(t, saved.where((r) => str(r, 'id') == str(t, 'id')).firstOrNull)];
    for (final r in saved) {
      if (!tunnels.any((t) => str(t, 'id') == str(r, 'id')) && (str(r, 'mode') == 'manual' || c['hasToken'] == true)) rows.add(_Row(null, r));
    }
    return rows;
  }

  Future<void> _setToken() async {
    final token = await prompt(context, 'Cloudflare API token', hint: 'Paste the token. It is checked, then saved encrypted.', obscure: true, ok: 'Save');
    if (token == null || token.trim().isEmpty || !mounted) return;
    final s = await run(context, () => apiOf(context).post('/api/access/cf/token', {'token': token.trim()}), done: '✓ Token saved');
    model.setState(s);
  }

  Future<void> _removeToken() async {
    if (!await confirm(context, 'Remove the token', message: 'Forget the Cloudflare API token? The tunnels keep running.', ok: 'Remove', danger: true) || !mounted) return;
    model.setState(await run<dynamic>(context, () => apiOf(context).delete('/api/access/cf/token')));
  }

  Future<void> _pick(String key, String value) async {
    model.setState(await run<dynamic>(context, () => apiOf(context).put('/api/access/cf/pick', {key: value})));
  }

  Future<void> _refresh() async {
    setState(() => _busy = true);
    model.setState(await run<dynamic>(context, () => apiOf(context).post('/api/access/cf/refresh')));
    if (mounted) setState(() => _busy = false);
  }

  String get _zoneName => pairs(model.cf['zones']).where((z) => z.$1 == str(model.cf, 'zone')).firstOrNull?.$2 ?? 'example.com';

  /// The tunnel form (new / manual / ingress): name, hostnames → services, WARP routes, Access login.
  Future<Map<String, dynamic>?> _tunnelForm(String title, String ok, {String name = '', String rules = '', String routes = '', bool access = false, bool nameEditable = true}) {
    final n = TextEditingController(text: name), ru = TextEditingController(text: rules), ro = TextEditingController(text: routes);
    final em = TextEditingController(), ed = TextEditingController();
    var otp = false;
    final zone = _zoneName;
    return showForm<Map<String, dynamic>>(context, title: title, builder: (ctx) {
      return StatefulBuilder(builder: (ctx, setS) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          if (nameEditable) FieldText(n, 'Name'),
          FieldText(ru, 'Hostnames: one per line, the hostname then the service on the target', lines: 8, mono: true,
              hint: 'ssh.office.$zone ssh://localhost:22\nrdp.office.$zone rdp://localhost:3389\nvnc.office.$zone tcp://localhost:5900\napp.office.$zone http://localhost:3000'),
          Hint('The hostnames are in the zone picked in this tab ($zone). A catch-all 404 is added last.'),
          const Gap(8),
          if (nameEditable) FieldText(ro, 'WARP routes: whole LANs (optional)', hint: '192.168.1.0/24'),
          if (access) ...[
            FieldText(em, 'Access login: allowed e-mails (optional)'),
            FieldText(ed, 'or an e-mail domain'),
            FieldCheck('One-time PIN by e-mail', otp, (v) => setS(() => otp = v)),
          ],
          FormButtons(
            ok: ok,
            onOk: () => Navigator.pop(ctx, {'name': n.text.trim(), 'rules': ru.text, 'routes': ro.text, if (access) ...{'emails': em.text, 'emailDomain': ed.text, 'otp': otp}}),
          ),
        ]);
      });
    });
  }

  Future<void> _new() async {
    final v = await _tunnelForm('New tunnel', 'Create', access: true);
    if (v == null || !mounted) return;
    toast(context, 'Creating the tunnel…');
    final x = await run(context, () => apiOf(context).post('/api/access/cf/tunnels', v));
    await model.load();
    if (x is Map && mounted) await showInstall(context, 'Run ${v['name']} on the target', x.cast<String, dynamic>());
  }

  Future<void> _manual() async {
    final v = await _tunnelForm('Manual tunnel', 'Make the files', name: 'office');
    if (v == null || !mounted) return;
    final x = asMap(await run<dynamic>(context, () => apiOf(context).post('/api/access/cf/manual', v)));
    await model.load();
    if (x.isEmpty || !mounted) return;
    final script = str(x, 'script');
    await showTextDialog(context, 'Manual tunnel', [
      const Text('Run cloudflare-tunnel.sh on the target PC (Linux or macOS). It logs in, creates the tunnel, routes the hostnames, writes this config and installs the service.'),
      const Gap(10),
      const Text('config.yml', style: TextStyle(fontWeight: FontWeight.w600)),
      MonoBlock(str(x, 'yml'), maxHeight: 220),
      const Gap(10),
      const Text('cloudflare-tunnel.sh', style: TextStyle(fontWeight: FontWeight.w600)),
      MonoBlock(script, maxHeight: 260),
      Hint(str(x, 'note')),
      ActionsWrap(children: [
        smallBtn('Save the script', () => saveOrShare(context, Uint8List.fromList(utf8.encode(script)), 'cloudflare-tunnel.sh', mime: 'text/x-shellscript'), icon: Icons.save_alt),
        smallBtn('Copy the script', () => copyText(context, script), icon: Icons.copy),
      ]),
    ]);
  }

  Future<void> _ingress(String id) async {
    final cur = asMap(await run<dynamic>(context, () => apiOf(context).get('/api/access/cf/tunnels/${_enc(id)}/ingress')));
    if (cur.isEmpty || !mounted) return;
    final v = await _tunnelForm('Ingress of ${str(cur, 'name').isEmpty ? 'the tunnel' : str(cur, 'name')}', 'Save', name: str(cur, 'name'), rules: str(cur, 'rules'), routes: str(cur, 'routes'), nameEditable: false);
    if (v == null || !mounted) return;
    final x = asMap(await run<dynamic>(context, () => apiOf(context).put('/api/access/cf/tunnels/${_enc(id)}/ingress', {'rules': v['rules']})));
    if (!mounted) return;
    final w = asStrings(x['warnings']);
    if (x.isNotEmpty) toast(context, w.isNotEmpty ? w.join('; ') : '✓ Ingress saved: cloudflared picks it up by itself', error: w.isNotEmpty);
    model.load();
  }

  Future<void> _rotate(String id) async {
    if (!await confirm(context, 'Rotate the token',
            message: 'Give the tunnel a new secret? The old token stops working: every PC running this tunnel needs the new install command (or a new package).', ok: 'Rotate', danger: true) ||
        !mounted) {
      return;
    }
    final x = await run(context, () => apiOf(context).post('/api/access/cf/tunnels/${_enc(id)}/rotate'));
    if (x is Map && mounted) await showInstall(context, 'Run the tunnel on the target', x.cast<String, dynamic>());
  }

  Future<void> _install(String id) async {
    final x = await run(context, () => apiOf(context).post('/api/access/cf/tunnels/${_enc(id)}/install'));
    if (x is Map && mounted) await showInstall(context, 'Run the tunnel on the target', x.cast<String, dynamic>());
  }

  List<String> _pcsUsing(String id) => [for (final p in model.pcs) if (str(p, 'tunnelId') == id) str(p, 'name')];

  Future<void> _delete(_Row r) async {
    final manual = r.mode == 'manual';
    final pcs = _pcsUsing(r.id);
    final msg = manual
        ? 'Forget this hand-made tunnel in Neximus? (Delete it on the PC with: cloudflared tunnel delete <name>.)'
        : 'Delete the tunnel at Cloudflare, with the DNS records, Access apps and WARP routes Neximus made for it? PCs using it lose their access.';
    if (!await confirm(context, 'Delete the tunnel', message: '$msg${pcs.isEmpty ? '' : '\n\nPCs using it: ${pcs.join(', ')}'}', ok: 'Delete', danger: true) || !mounted) return;
    final x = asMap(await run<dynamic>(context, () => apiOf(context).delete('/api/access/cf/tunnels/${_enc(r.id)}')));
    if (!mounted) return;
    final w = asStrings(x['warnings']);
    if (x.isNotEmpty) toast(context, w.isNotEmpty ? w.join('; ') : 'Tunnel deleted', error: w.isNotEmpty);
    model.load();
  }

  Future<void> _bulkDelete(List<_Row> rows) async {
    final hasToken = model.cf['hasToken'] == true;
    final picked = rows.where((r) => _sel.contains(r.id)).toList();
    final skipped = picked.where((r) => (r.mode == 'api' || r.mode == 'foreign') && !hasToken).toList();
    final todo = picked.where((r) => !skipped.contains(r)).toList();
    if (todo.isEmpty) {
      toast(context, 'No API token: set it first', error: true);
      return;
    }
    const what = {'manual': 'forgotten here (made by hand)', 'missing': 'forgotten here (Cloudflare does not list it)', 'foreign': 'deleted at Cloudflare (not made by Neximus)', 'api': 'deleted at Cloudflare'};
    final lines = [
      for (final r in todo) '• ${r.name}: ${what[r.mode]}${_pcsUsing(r.id).isEmpty ? '' : ' — PCs using it lose their access: ${_pcsUsing(r.id).join(', ')}'}',
      for (final r in skipped) '• ${r.name}: skipped (no API token)',
    ];
    if (!await confirm(context, 'Delete ${todo.length} tunnel${todo.length == 1 ? '' : 's'}?',
            message: 'Tunnels made with the API are deleted at Cloudflare with the DNS records, Access apps and WARP routes Neximus made for them; hand-made ones are only forgotten here.\n\n${lines.join('\n')}',
            ok: 'Delete',
            danger: true) ||
        !mounted) {
      return;
    }
    setState(() => _busy = true);
    final api = apiOf(context);
    final errors = <String>[];
    for (final r in todo) {
      try {
        final x = asMap(await api.delete('/api/access/cf/tunnels/${_enc(r.id)}'));
        final w = asStrings(x['warnings']);
        if (w.isNotEmpty) errors.add('${r.name}: ${w.join('; ')}');
      } catch (e) {
        errors.add('${r.name}: $e');
      }
    }
    if (!mounted) return;
    setState(() {
      _busy = false;
      _sel.clear();
    });
    toast(context, errors.isEmpty ? 'Deleted ${todo.length}' : errors.join('\n'), error: errors.isNotEmpty);
    model.load();
  }

  void _actions(_Row r) {
    final api = r.api != null;
    showActions(context, title: r.name, actions: [
      if (api) PageAction(Icons.alt_route, 'Edit ingress', () => _ingress(r.id)),
      if (api) PageAction(Icons.autorenew, 'Rotate token', () => _rotate(r.id)),
      if (api) PageAction(Icons.terminal, 'Install command', () => _install(r.id)),
      if (api) PageAction(Icons.copy, 'Copy id', () => copyText(context, r.id)),
      PageAction(Icons.check_box_outlined, 'Select', () => setState(() => _sel.add(r.id))),
      PageAction(Icons.delete_outline, 'Delete', () => _delete(r), primary: true),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final nx = Nx.of(context);
    final c = model.cf;
    final hasToken = c['hasToken'] == true;
    final rows = _rows();
    _sel.removeWhere((id) => !rows.any((r) => r.id == id));
    final selecting = _sel.isNotEmpty;
    return Column(children: [
      if (selecting)
        Material(
          color: nx.accentSoft,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8),
            child: Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 4, children: [
              IconButton(tooltip: 'Cancel', icon: const Icon(Icons.close), onPressed: () => setState(_sel.clear)),
              Text('${_sel.length} selected'),
              TextButton(onPressed: () => setState(() => _sel.addAll(rows.map((r) => r.id))), child: const Text('Select all')),
              TextButton.icon(
                onPressed: _busy ? null : () => _bulkDelete(rows),
                icon: Icon(Icons.delete_outline, color: nx.bad),
                label: Text('Delete', style: TextStyle(color: nx.bad)),
              ),
            ]),
          ),
        ),
      Expanded(
        child: AccessList(onRefresh: model.load, children: [
          Section(
            title: 'API token',
            trailing: StatusChip(hasToken ? 'saved ✓ (encrypted)' : 'not set', color: hasToken ? nx.good : nx.muted),
            children: [
              Wrap(spacing: 8, runSpacing: 6, children: [
                smallBtn('Set token…', _setToken, icon: Icons.key),
                if (hasToken) smallBtn('Remove', _removeToken, danger: true, context: context),
              ]),
              const Hint('Create it at dash.cloudflare.com › My Profile › API Tokens › Create Custom Token, with these permissions:'),
              for (final p in asMaps(c['permissions']))
                Padding(
                  padding: const EdgeInsets.only(top: 4, left: 4),
                  child: Text.rich(TextSpan(children: [
                    TextSpan(text: '• ${str(p, 'where')}', style: const TextStyle(fontWeight: FontWeight.w600)),
                    TextSpan(text: ' · ${str(p, 'permission')} '),
                    TextSpan(text: '— ${str(p, 'for')}', style: TextStyle(color: nx.muted)),
                  ]), style: const TextStyle(fontSize: 13)),
                ),
              const Hint('Without a token, use Manual config: Neximus writes config.yml and a script with cloudflared tunnel login / create / route / run.'),
              if (hasToken) ...[
                const Gap(10),
                FieldSelect<String>(label: 'Account', value: str(c, 'account'), items: pairs(c['accounts']), onChanged: (v) => _pick('account', v)),
                FieldSelect<String>(label: 'Zone', value: str(c, 'zone'), items: pairs(c['zones']), onChanged: (v) => _pick('zone', v)),
              ],
            ],
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
            child: Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
              FilledButton.icon(onPressed: hasToken ? _new : null, icon: const Icon(Icons.add), label: const Text('New tunnel')),
              smallBtn('Manual config…', _manual, icon: Icons.description_outlined),
              smallBtn('Refresh', _busy ? null : _refresh, icon: Icons.refresh),
              if (c['busy'] == true || str(c, 'error').isNotEmpty)
                Text(c['busy'] == true ? 'Reading your Cloudflare account…' : str(c, 'error'), style: TextStyle(fontSize: 12.5, color: str(c, 'error').isNotEmpty ? nx.bad : nx.muted)),
              if (!hasToken) Text('Set the API token first to make tunnels here.', style: TextStyle(fontSize: 12.5, color: nx.muted)),
            ]),
          ),
          if (rows.isEmpty)
            Padding(
              padding: const EdgeInsets.all(16),
              child: Text(hasToken ? 'No tunnel in this account yet: New tunnel, or New PC in the PCs tab.' : 'Set an API token to list and manage tunnels, or use Manual config.', style: TextStyle(color: nx.muted)),
            ),
          for (final r in rows) _card(context, r, selecting),
          if (asMaps(c['saved']).any((r) => asStrings(r['networks']).isNotEmpty)) Padding(padding: const EdgeInsets.all(12), child: Hint(str(c, 'warpNote'))),
          const Gap(60),
        ]),
      ),
    ]);
  }

  Widget _card(BuildContext context, _Row r, bool selecting) {
    final nx = Nx.of(context);
    final t = r.api;
    final rules = asMaps(r.rec?['rules']);
    final selected = _sel.contains(r.id);
    final check = selecting
        ? Checkbox(value: selected, onChanged: (v) => setState(() => v == true ? _sel.add(r.id) : _sel.remove(r.id)))
        : null;
    void toggle() => setState(() => selected ? _sel.remove(r.id) : _sel.add(r.id));
    if (t == null) {
      final manual = r.mode == 'manual';
      return GestureDetector(
        onTap: selecting ? toggle : null,
        child: AccessCard(
          title: r.name,
          leading: check,
          selected: selected,
          state: StatusChip(manual ? 'made by hand' : 'not found at Cloudflare', color: nx.muted),
          onLongPress: () => selecting ? toggle() : setState(() => _sel.add(r.id)),
          lines: [
            Hint(manual ? 'config.yml + cloudflare-tunnel.sh: see its status on the PC with cloudflared tunnel info' : 'deleted outside Neximus, or in another account?'),
            for (final x in rules) Cmd('${str(x, 'hostname')} → ${str(x, 'service')}'),
          ],
          actions: selecting ? const [] : [smallBtn('Delete', () => _delete(r), danger: true, context: context)],
        ),
      );
    }
    final status = str(t, 'status').isEmpty ? 'inactive' : str(t, 'status');
    final color = status == 'healthy' ? nx.good : (status == 'degraded' ? nx.warn : nx.bad);
    final colos = asStrings(t['colos']), versions = asStrings(t['versions']);
    final line = '${str(t, 'connections')} connection(s)${colos.isNotEmpty ? ' · ${colos.join(', ')}' : ''}${versions.isNotEmpty ? ' · cloudflared ${versions.join(', ')}' : ''} · created ${str(t, 'created').split('T').first}';
    return GestureDetector(
      onTap: selecting ? toggle : null,
      child: AccessCard(
        title: r.name,
        leading: check,
        selected: selected,
        state: Wrap(spacing: 6, children: [
          StatusChip('● $status', color: color),
          if (r.rec == null) StatusChip('not made by Neximus', color: nx.muted),
        ]),
        onLongPress: () => selecting ? toggle() : setState(() => _sel.add(r.id)),
        lines: [
          Hint(line),
          for (final x in rules) Cmd('${str(x, 'hostname')} → ${str(x, 'service')}'),
        ],
        actions: selecting
            ? const []
            : [
                smallBtn('Ingress', () => _ingress(r.id), icon: Icons.alt_route),
                smallBtn('Install', () => _install(r.id), icon: Icons.terminal),
                IconButton(tooltip: 'More', icon: const Icon(Icons.more_horiz), onPressed: () => _actions(r)),
              ],
      ),
    );
  }
}
