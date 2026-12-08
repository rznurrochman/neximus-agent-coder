// VPS Setup (the web's vps.js): pick a server (saved, or a new host with its root password or a key) and
// templates, fill in their options, preview every command (secrets masked), run it live over SSH step by step in a
// terminal shown here (/ws/vps/term: sudo can be answered in it), or export it as a bash script, a cloud-init
// user-data file or an Ansible playbook. Saved runs can be resumed and have a report; templates can be duplicated,
// edited, imported and exported. API: /api/vps/... (src/server/pages_access/vps.rs).
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'remote_call.dart';
import 'ssh_common.dart';

const _pages = [('setup', 'Setup'), ('run', 'Run'), ('templates', 'Templates'), ('runs', 'Runs')];
const _families = ['debian', 'rhel', 'arch'];
const _familyNames = {'debian': 'Debian / Ubuntu', 'rhel': 'RHEL family', 'arch': 'Arch'};

class VpsView extends StatefulWidget {
  const VpsView({super.key});
  @override
  State<VpsView> createState() => _VpsViewState();
}

class _VpsViewState extends State<VpsView> with AutomaticKeepAliveClientMixin {
  String page = 'setup';
  bool loaded = false;
  Object? loadError;
  List<J> servers = [], templates = [], families = [], derived = [];
  final J target = {'serverId': '', 'host': '', 'port': '', 'user': 'root', 'password': '', 'identityFile': ''};
  late final Map<String, TextEditingController> targetC = {
    for (final k in ['host', 'port', 'user', 'password', 'identityFile']) k: TextEditingController(text: str(target[k])),
  };
  String family = '';
  final Map<String, J> detected = {};
  bool detecting = false;
  List<String> chosen = [];
  final Map<String, String> values = {};
  final Map<String, String> secrets = {};
  final Map<String, TextEditingController> varC = {};
  J? form;
  List<String> errors = [];
  J? plan;
  J? live;
  int termGen = 0;
  int? openStep;
  List<J>? runs;
  J? report;
  final Map<String, String> revealed = {};
  J? editing;
  final TextEditingController editName = TextEditingController(), editDesc = TextEditingController(), editVars = TextEditingController();
  String editNote = '';
  Timer? _formTimer, _poll;

  @override
  bool get wantKeepAlive => true;

  String get _targetKey => str(target['serverId']).isNotEmpty ? 'srv|${target['serverId']}' : 'new|${target['host']}|${target['port']}|${target['user']}';
  J? get detection => detected[_targetKey];

  @override
  void initState() {
    super.initState();
    for (final e in targetC.entries) {
      e.value.addListener(() => target[e.key] = e.value.text);
    }
    _show();
    _poll = Timer.periodic(const Duration(milliseconds: 1500), (_) async {
      if (!mounted || page != 'run' || !AppState.instance.foreground || !TickerMode.valuesOf(context).enabled || ModalRoute.of(context)?.isCurrent != true) return;
      try {
        await _loadLive();
        if (mounted) setState(() {});
      } catch (_) {}
    });
  }

  @override
  void dispose() {
    _formTimer?.cancel();
    _poll?.cancel();
    for (final c in [...targetC.values, ...varC.values, editName, editDesc, editVars]) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _show() async {
    try {
      await _loadBase();
      await _loadLive();
      final r = asMap(live?['run']);
      if (r['status'] == 'running') page = 'run';
      loaded = true;
      loadError = null;
    } catch (e) {
      loadError = e;
    }
    if (mounted) setState(() {});
  }

  Future<void> _loadBase() async {
    final api = apiOf(context);
    final r = await Future.wait([api.get('/api/vps/templates'), api.get('/api/vps/targets')]);
    final t = asMap(r[0]);
    templates = asList(t['templates']);
    families = asList(t['families']);
    derived = asList(t['derived']);
    servers = asList(asMap(r[1])['servers']);
    if (str(target['serverId']).isEmpty && str(target['host']).isEmpty && servers.isNotEmpty) target['serverId'] = str(servers.first['id']);
    chosen = chosen.where((id) => templates.any((x) => x['id'] == id)).toList();
  }

  Future<void> _loadForm() async {
    form = asMap(await apiOf(context).post('/api/vps/form', {'templates': chosen, 'values': values}));
  }

  Future<void> _loadLive() async {
    live = asMap(await apiOf(context).get('/api/vps/run'));
  }

  Map<String, dynamic> get _formBody => {
        'target': {
          for (final e in target.entries) e.key: e.value,
        },
        'templates': chosen,
        'values': values,
        'secrets': secrets,
        'family': family,
      };

  void _go(String p) async {
    setState(() => page = p);
    try {
      if (p == 'run') await _loadLive();
      if (p == 'templates' || p == 'setup') await _loadBase();
      if (p == 'runs') await _loadRuns();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() {});
  }

  // ---------------------------------------------------------------- setup

  void _valueChanged() {
    _formTimer?.cancel();
    _formTimer = Timer(const Duration(milliseconds: 300), () async {
      try {
        await _loadForm();
        if (mounted) setState(() {});
      } catch (_) {
        // checked again on Preview
      }
    });
  }

  Future<void> _toggleTemplate(String id, bool on) async {
    setState(() {
      chosen = on ? [...chosen, id] : chosen.where((x) => x != id).toList();
      chosen = templates.map((x) => str(x['id'])).where(chosen.contains).toList();
    });
    try {
      await _loadForm();
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() {});
  }

  Future<void> _detect() async {
    setState(() => detecting = true);
    final key = _targetKey;
    final d = await runRemote(context, () => callTrusting(context, 'POST', '/api/vps/detect', body: {'target': _formBody['target']}));
    if (d != null) {
      detected[key] = asMap(d);
      final w = str(asMap(d)['warning']);
      if (w.isNotEmpty && mounted) toast(context, w, error: true);
    }
    if (mounted) setState(() => detecting = false);
  }

  Future<void> _preview() async {
    try {
      plan = asMap(await apiOf(context).post('/api/vps/preview', _formBody));
      errors = [];
      page = 'preview';
    } catch (e) {
      errors = '$e'.split('\n');
    }
    if (mounted) setState(() {});
  }

  Future<void> _export([String? kind]) async {
    kind ??= await showModalBottomSheet<String>(
      context: context,
      showDragHandle: true,
      useSafeArea: true,
      builder: (ctx) => SafeArea(
        child: ListView(shrinkWrap: true, children: [
          const Padding(
            padding: EdgeInsets.fromLTRB(20, 0, 20, 8),
            child: Text('A bash script that detects the distro and skips what is done, a cloud-init user-data file for a new server, or an Ansible playbook with its inventory.'),
          ),
          ListTile(leading: const Icon(Icons.terminal), title: const Text('bash script'), onTap: () => Navigator.pop(ctx, 'bash')),
          ListTile(leading: const Icon(Icons.cloud_outlined), title: const Text('cloud-init'), onTap: () => Navigator.pop(ctx, 'cloud-init')),
          ListTile(leading: const Icon(Icons.account_tree_outlined), title: const Text('Ansible'), onTap: () => Navigator.pop(ctx, 'ansible')),
        ]),
      ),
    );
    if (kind == null || !mounted) return;
    var reveal = false;
    final how = await showForm<String>(context, title: 'Export: $kind', builder: (ctx) {
      return StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          const Text('Passwords are not written in the file: the script reads them from NX_... variables or generates them on the server (/root/neximus-credentials); the playbook asks for them.'),
          CheckboxListTile(
            value: reveal,
            contentPadding: EdgeInsets.zero,
            controlAffinity: ListTileControlAffinity.leading,
            title: const Text('Write the passwords in the file in plain text'),
            onChanged: (v) => set(() => reveal = v ?? false),
          ),
          OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
            TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
            OutlinedButton(onPressed: () => Navigator.pop(ctx, 'copy'), child: const Text('Copy')),
            FilledButton(onPressed: () => Navigator.pop(ctx, 'save'), child: const Text('Download')),
          ]),
        ]);
      });
    });
    if (how == null || !mounted) return;
    try {
      final x = asMap(await apiOf(context).post('/api/vps/export', {..._formBody, 'kind': kind, 'reveal': reveal}));
      // the passwords made for the file are kept for a later run (as the desktop panel keeps them)
      asMap(x['generated']).forEach((k, v) => secrets[k] = str(v));
      if (!mounted) return;
      final inv = str(x['inventory']);
      if (how == 'copy') {
        final all = inv.isNotEmpty ? '${x['text']}\n# ---- inventory.ini ----\n${inv.split('\n').map((l) => '# $l').join('\n')}' : str(x['text']);
        copyText(context, all);
        return;
      }
      await saveTextFile(context, str(x['name']), str(x['text']), mime: kind == 'bash' ? 'text/x-shellscript' : 'text/yaml');
      if (inv.isNotEmpty && mounted) await saveTextFile(context, 'inventory.ini', inv);
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  TextEditingController _vc(J v) => varC.putIfAbsent(str(v['key']), () {
        final k = str(v['key']);
        final c = TextEditingController(text: str(v['kind']) == 'secret' ? (secrets[k] ?? '') : (values[k] ?? str(v['default'])));
        c.addListener(() {
          final kind = str(v['kind']);
          if (kind == 'secret') {
            if (c.text.isNotEmpty) secrets[k] = c.text;
          } else {
            values[k] = kind == 'lines' ? c.text : c.text.trim();
          }
          _valueChanged();
        });
        return c;
      });

  Widget _varRow(J v) {
    final nx = Nx.of(context);
    final key = str(v['key']);
    final kind = str(v['kind']);
    final label = str(v['label']);
    final help = str(v['help']);
    final value = values[key] ?? str(v['default']);
    Widget input(Widget w) => Padding(padding: const EdgeInsets.only(bottom: 10), child: w);
    switch (kind) {
      case 'bool':
        return CheckboxListTile(
          value: truthy(value),
          contentPadding: EdgeInsets.zero,
          controlAffinity: ListTileControlAffinity.leading,
          title: Text(label),
          subtitle: help.isEmpty ? null : Text(help),
          onChanged: (x) {
            setState(() => values[key] = '${x ?? false}');
            _valueChanged();
          },
        );
      case 'choice':
        final opts = asStrings(v['options']);
        return input(DropdownButtonFormField<String>(
          initialValue: opts.contains(value) ? value : null,
          isExpanded: true,
          decoration: InputDecoration(labelText: label, helperText: help.isEmpty ? null : help, helperMaxLines: 3),
          items: [for (final o in opts) DropdownMenuItem(value: o, child: Text(o, overflow: TextOverflow.ellipsis))],
          onChanged: (x) {
            setState(() => values[key] = x ?? '');
            _valueChanged();
          },
        ));
      case 'secret':
        return input(TextField(
          controller: _vc(v),
          obscureText: true,
          autocorrect: false,
          enableSuggestions: false,
          decoration: InputDecoration(labelText: label, hintText: 'generated when empty', helperText: help.isEmpty ? null : help, helperMaxLines: 3),
        ));
      case 'key':
        final keys = asList(form?['keys']);
        return input(Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          DropdownButtonFormField<int>(
            isExpanded: true,
            decoration: InputDecoration(labelText: label),
            hint: Text(keys.isEmpty ? 'No public keys in ~/.ssh (make one in SSH Keys)' : 'Pick one of the keys of the server Neximus runs on…', overflow: TextOverflow.ellipsis),
            items: [
              for (var i = 0; i < keys.length; i++)
                DropdownMenuItem(value: i, child: Text('${keys[i]['name']} · ${keys[i]['label']}${str(keys[i]['comment']).isEmpty ? '' : ' · ${keys[i]['comment']}'}', overflow: TextOverflow.ellipsis)),
            ],
            onChanged: (i) {
              if (i != null) _vc(v).text = str(keys[i]['publicKey']);
            },
          ),
          const Gap(6),
          TextField(
            controller: _vc(v),
            autocorrect: false,
            style: const TextStyle(fontFamily: mono, fontSize: 12.5),
            decoration: InputDecoration(hintText: 'ssh-ed25519 AAAA… you@laptop', helperText: help.isEmpty ? null : help, helperMaxLines: 3),
          ),
        ]));
      case 'lines':
        return input(TextField(
          controller: _vc(v),
          minLines: 3,
          maxLines: 10,
          autocorrect: false,
          style: const TextStyle(fontFamily: mono, fontSize: 13),
          decoration: InputDecoration(labelText: label, helperText: help.isEmpty ? null : help, helperMaxLines: 3, alignLabelWithHint: true),
        ));
      case 'file':
        return input(TextField(
          controller: _vc(v),
          autocorrect: false,
          decoration: InputDecoration(
            labelText: '$label (a file of the server Neximus runs on)',
            hintText: '~/project/docker-compose.yml',
            helperText: help.isEmpty ? null : help,
            helperMaxLines: 3,
          ),
        ));
      default:
        return input(TextField(
          controller: _vc(v),
          autocorrect: false,
          keyboardType: kind == 'number' ? TextInputType.number : null,
          decoration: InputDecoration(labelText: label, hintText: str(v['default']), helperText: help.isEmpty ? null : help, helperMaxLines: 3),
          style: TextStyle(color: nx.text),
        ));
    }
  }

  Widget _setup() {
    final nx = Nx.of(context);
    final d = detection;
    final fams = [('', d != null && d['family'] != null ? 'Detected: ${d['familyShort']}' : 'Detected (detect first)'), for (final f in families) (str(f['key']), str(f['label']))];
    final saved = str(target['serverId']).isNotEmpty;
    Widget distro;
    if (detecting) {
      distro = Text('detecting…', style: TextStyle(color: nx.warn));
    } else if (d == null) {
      distro = Text('distro not detected', style: TextStyle(color: nx.muted));
    } else if (d['family'] != null) {
      distro = Text('✓ ${d['os']} · ${d['familyShort']} · as ${d['user']}', style: TextStyle(color: nx.good));
    } else {
      distro = Text('✗ ${d['error']}', style: TextStyle(color: nx.bad));
    }
    final f = form;
    final visible = asMap(f?['visible']);
    return ListView(padding: EdgeInsets.fromLTRB(pagePadding(context), 12, pagePadding(context), 32), children: [
      MaxWidth(
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Section(title: '1. Server', children: [
            DropdownButtonFormField<String>(
              initialValue: str(target['serverId']),
              isExpanded: true,
              decoration: const InputDecoration(labelText: 'Saved server or a new host'),
              items: [
                const DropdownMenuItem(value: '', child: Text('New host (IP, user, password or key)…', overflow: TextOverflow.ellipsis)),
                for (final s in servers) DropdownMenuItem(value: str(s['id']), child: Text('${s['name']} (${s['target']})', overflow: TextOverflow.ellipsis)),
              ],
              onChanged: (v) => setState(() => target['serverId'] = v ?? ''),
            ),
            const Gap(10),
            DropdownButtonFormField<String>(
              initialValue: family,
              isExpanded: true,
              decoration: const InputDecoration(labelText: 'Distro family'),
              items: [for (final x in fams) DropdownMenuItem(value: x.$1, child: Text(x.$2, overflow: TextOverflow.ellipsis))],
              onChanged: (v) => setState(() => family = v ?? ''),
            ),
            const Gap(8),
            Wrap(spacing: 10, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
              OutlinedButton(onPressed: detecting ? null : _detect, child: const Text('Detect distro')),
              distro,
            ]),
            const Gap(10),
            if (saved)
              Text('A saved server of the SSH menu: Neximus logs in with its saved settings.', style: TextStyle(color: nx.muted, fontSize: 12.5))
            else ...[
              for (final x in [
                ('host', 'Host (IP or name)', '203.0.113.7', false),
                ('port', 'Port', '22', false),
                ('user', 'User', 'root', false),
                ('password', 'Password (or use a key)', "the provider's root password", true),
                ('identityFile', 'Private key of the server Neximus runs on (optional)', '~/.ssh/id_ed25519', false),
              ])
                Padding(
                  padding: const EdgeInsets.only(bottom: 10),
                  child: TextField(
                    controller: targetC[x.$1],
                    obscureText: x.$4,
                    autocorrect: false,
                    enableSuggestions: false,
                    keyboardType: x.$1 == 'port' ? TextInputType.number : null,
                    decoration: InputDecoration(labelText: x.$2, hintText: x.$3),
                  ),
                ),
              Text(
                  'A new host: Neximus logs in with this password or key (a fresh VPS usually gives root and a password). It is saved in the SSH menu after a successful run.',
                  style: TextStyle(color: nx.muted, fontSize: 12.5)),
            ],
          ]),
          Section(title: '2. Templates', children: [
            Text('Pick one or more: their steps run in a sensible order (hardening\'s SSH lock-down last).', style: TextStyle(color: nx.muted, fontSize: 12.5)),
            const Gap(6),
            for (final t in templates)
              CheckboxListTile(
                value: chosen.contains(t['id']),
                contentPadding: EdgeInsets.zero,
                controlAffinity: ListTileControlAffinity.leading,
                title: Wrap(spacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  Text(str(t['name']), style: const TextStyle(fontWeight: FontWeight.w600)),
                  if (t['builtin'] != true) const Chip2('custom'),
                ]),
                subtitle: Text('${asList(t['steps']).length} steps · ${str(t['description']).length > 140 ? '${str(t['description']).substring(0, 140)}…' : t['description']}'),
                onChanged: (v) => _toggleTemplate(str(t['id']), v ?? false),
              ),
          ]),
          if (chosen.isEmpty || f == null)
            Padding(padding: const EdgeInsets.all(12), child: Text('Pick a template above to see its options.', style: TextStyle(color: nx.muted)))
          else
            for (final t in asList(f['templates']))
              Builder(builder: (context) {
                final vars = asList(f['vars']).where((v) => v['template'] == t['id']).map((v) => asMap(v['var'])).toList();
                final shown = vars.where((v) => visible[v['key']] != false).toList();
                return Section(title: str(t['name']), children: [
                  if (vars.isEmpty) Text('No options.', style: TextStyle(color: nx.muted)),
                  for (final v in shown) _varRow(v),
                ]);
              }),
          if (errors.isNotEmpty)
            Padding(
              padding: const EdgeInsets.all(8),
              child: Text(errors.map((e) => '⚠ $e').join('\n'), style: TextStyle(color: nx.bad)),
            ),
          const Gap(8),
          Wrap(spacing: 8, runSpacing: 6, children: [
            FilledButton.icon(onPressed: _preview, icon: const Icon(Icons.preview_outlined), label: const Text('Preview the commands')),
            OutlinedButton.icon(onPressed: () => _export(), icon: const Icon(Icons.ios_share), label: const Text('Export…')),
          ]),
        ]),
      ),
    ]);
  }

  // ---------------------------------------------------------------- preview

  Widget _preview_() {
    final nx = Nx.of(context);
    final p = plan;
    if (p == null) return _setup();
    final steps = asList(p['steps']);
    final head = <Widget>[
      Wrap(spacing: 8, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
        TextButton.icon(onPressed: () => setState(() => page = 'setup'), icon: const Icon(Icons.arrow_back, size: 18), label: const Text('Back')),
        Text('Dry run: ${steps.length} steps for ${p['familyLabel'] ?? ''}', style: const TextStyle(fontWeight: FontWeight.w600)),
      ]),
      const Gap(6),
      Wrap(spacing: 8, runSpacing: 6, children: [
        FilledButton.icon(onPressed: p['canRun'] == true ? _startRun : null, icon: const Icon(Icons.play_arrow), label: const Text('Run live over SSH')),
        OutlinedButton(onPressed: () => _export('bash'), child: const Text('bash')),
        OutlinedButton(onPressed: () => _export('cloud-init'), child: const Text('cloud-init')),
        OutlinedButton(onPressed: () => _export('ansible'), child: const Text('Ansible')),
      ]),
      if (p['canRun'] != true)
        Padding(padding: const EdgeInsets.only(top: 6), child: Text('Detect the distro of a server to run this live; exports work without one.', style: TextStyle(color: nx.muted))),
      for (final w in asStrings(p['warnings'])) Padding(padding: const EdgeInsets.only(top: 6), child: Text('⚠ $w', style: TextStyle(color: nx.warn))),
      Padding(
        padding: const EdgeInsets.only(top: 6),
        child: Text(
            'Commands run as root (with sudo when you log in as another user); a step is skipped when its check says it is done. Passwords show as ${p['mask']}. Firewall ports: ${asStrings(p['ports']).isEmpty ? 'none' : asStrings(p['ports']).join(', ')}.',
            style: TextStyle(color: nx.muted, fontSize: 12.5)),
      ),
      if (asStrings(p['notApplicable']).isNotEmpty)
        Text('Not needed on this distro: ${asStrings(p['notApplicable']).join(', ')}.', style: TextStyle(color: nx.muted, fontSize: 12.5)),
    ];
    return ListView.builder(
      padding: EdgeInsets.fromLTRB(pagePadding(context), 10, pagePadding(context), 32),
      itemCount: steps.length + 1,
      itemBuilder: (_, i) {
        if (i == 0) return MaxWidth(child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: head));
        final s = steps[i - 1];
        final kind = str(s['kind']);
        return MaxWidth(
          child: Card(
            margin: const EdgeInsets.symmetric(vertical: 5),
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                  Text('$i.', style: TextStyle(color: nx.muted)),
                  Text(str(s['name']), style: const TextStyle(fontWeight: FontWeight.w600)),
                  if (kind == 'test-login') const Chip2('safety check'),
                  if (kind == 'lockdown') StatusChip('lock-down', color: nx.warn),
                  Text(str(s['templateName']), style: TextStyle(color: nx.muted, fontSize: 12)),
                ]),
                if (str(s['note']).isNotEmpty) Padding(padding: const EdgeInsets.only(top: 4), child: Text(str(s['note']), style: TextStyle(color: nx.muted, fontSize: 12.5))),
                if (kind == 'test-login')
                  Padding(
                    padding: const EdgeInsets.only(top: 4),
                    child: Text(
                        'Neximus opens a new SSH connection with the new user and key (and port). Only when it works does the next step lock SSH down; otherwise the run stops here.',
                        style: TextStyle(color: nx.muted, fontSize: 12.5)),
                  )
                else ...[
                  CmdBox(str(s['cmd']), label: '\$'),
                  if (str(s['check']).isNotEmpty) CmdBox(str(s['check']), label: 'Already done when:'),
                  if (str(s['rollback']).isNotEmpty) CmdBox(str(s['rollback']), label: 'Rollback:'),
                ],
              ]),
            ),
          ),
        );
      },
    );
  }

  // ---------------------------------------------------------------- the live run

  Future<void> _startRun() async {
    try {
      live = asMap(await apiOf(context).post('/api/vps/run', _formBody));
      secrets.clear();
      for (final v in varC.entries) {
        // secret fields are emptied (the run keeps them)
        if (asList(form?['vars']).any((x) => asMap(x['var'])['key'] == v.key && asMap(x['var'])['kind'] == 'secret')) v.value.clear();
      }
      openStep = null;
      termGen++;
      page = 'run';
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() {});
  }

  Future<void> _runAction(String action, [int? step]) async {
    final r = asMap(live?['run']);
    final steps = asList(r['steps']);
    if (action == 'skip') {
      final next = r['next'];
      if (next is int && next < steps.length && steps[next]['kind'] == 'test-login') {
        if (!await confirm(context, 'Skip the login test?', message: 'Without a working new login, the lock-down step does not run either: it is skipped too.', ok: 'Skip')) return;
      }
    }
    if (action == 'rollback' && step != null) {
      final s = steps[step];
      if (!mounted || !await confirm(context, 'Roll back?', message: 'Run the rollback of "${s['name']}" on ${r['targetLabel']}?\n\n${s['rollback']}', ok: 'Roll back', danger: true)) return;
    }
    if (!mounted) return;
    try {
      live = asMap(await apiOf(context).post('/api/vps/run/action', {'action': action, 'step': step}));
      if (action == 'reconnect') termGen++;
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    if (mounted) setState(() {});
  }

  Widget _run() {
    final nx = Nx.of(context);
    final l = live ?? {};
    final r = asMap(l['run']);
    if (r.isEmpty) {
      return const EmptyState(icon: Icons.play_circle_outline, title: 'No run', message: 'Start one from the preview, or resume one in Runs.');
    }
    final busy = l['busy'] == true;
    final status = str(r['status']);
    final c = asMap(r['counts']);
    final steps = asList(r['steps']);
    final next = r['next'] is int ? r['next'] as int : null;
    final failedNext = next != null && next < steps.length && steps[next]['status'] == 'failed';
    final label = const {'running': 'running', 'paused': 'paused', 'failed': 'stopped at a failure', 'done': 'done', 'ready': 'ready'}[status] ?? status;
    final color = status == 'running' ? nx.warn : status == 'failed' ? nx.bad : status == 'done' ? nx.good : nx.muted;
    final actions = <Widget>[
      if (status == 'running') ...[
        OutlinedButton(onPressed: () => _runAction('pause'), child: const Text('Pause')),
        OutlinedButton(onPressed: busy ? () => _runAction('stop') : null, child: const Text('Stop waiting')),
      ] else if (status != 'done' && next != null) ...[
        FilledButton(onPressed: busy ? null : () => _runAction(failedNext ? 'retry' : 'continue'), child: Text(failedNext ? 'Retry step' : 'Continue')),
        OutlinedButton(onPressed: busy ? null : () => _runAction('skip'), child: const Text('Skip step')),
      ],
      OutlinedButton(onPressed: busy ? null : () => _runAction('reconnect'), child: Text(l['live'] == true ? 'Reconnect' : 'Connect terminal')),
      if (r['hasUserPassword'] == true)
        OutlinedButton(
          onPressed: () async {
            final x = await run(context, () => apiOf(context).post('/api/vps/run/sudo'));
            if (x != null && mounted) {
              copyText(context, str(asMap(x)['password']));
              toast(context, "The new user's password is copied (paste it in the terminal)");
            }
          },
          child: const Text('Copy sudo password'),
        ),
      OutlinedButton(onPressed: () => _openReport(str(r['id'])), child: const Text('Report')),
    ];
    final user = str(asMap(r['target'])['user']);
    final sudoHint = user.isNotEmpty && user != 'root' && status == 'running' ? 'Logged in as $user: if sudo asks, type the password in the terminal. ' : '';
    final msg = sudoHint + str(r['message']);
    final top = Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Text(str(r['title']), style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15)),
      Text('$label · ${c['done']} ✓ · ${c['failed']} ✗ · ${c['skipped']} skipped · ${c['pending']} to go', style: TextStyle(color: color)),
      const Gap(6),
      Wrap(spacing: 6, runSpacing: 4, children: actions),
      if (msg.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 6), child: Text(msg, style: TextStyle(color: status == 'failed' ? nx.bad : nx.muted, fontSize: 12.5))),
    ]);
    final term = ClipRRect(
      borderRadius: BorderRadius.circular(8),
      child: ServerTerminal(key: ValueKey('vps:$termGen'), path: '/ws/vps/term', query: const {'id': 'run'}, autofocus: false),
    );
    Widget stepTile(int i) {
      final s = steps[i];
      var st = str(s['status']);
      if (st == 'running' && !busy) st = 'pending';
      final (icon, sc) = switch (st) {
        'running' => ('◐', nx.warn),
        'done' || 'already-done' => ('✓', nx.good),
        'skipped' => ('⤼', nx.muted),
        'failed' => ('✗', nx.bad),
        _ => ('○', nx.muted),
      };
      final open = openStep == i;
      final attempts = (s['attempts'] as num?)?.toInt() ?? 0;
      final log = str(s['log']);
      return Card(
        margin: const EdgeInsets.symmetric(vertical: 4, horizontal: 0),
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10), side: BorderSide(color: i == next && status != 'done' ? nx.accent : nx.line)),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          ListTile(
            dense: true,
            leading: Text(icon, style: TextStyle(color: sc, fontSize: 18)),
            title: Text('${i + 1}. ${s['name']}', overflow: TextOverflow.ellipsis),
            subtitle: Text('${st.replaceAll('-', ' ')}${attempts > 1 ? ' · try $attempts' : ''}', style: TextStyle(color: sc)),
            trailing: Icon(open ? Icons.expand_less : Icons.expand_more),
            onTap: () => setState(() => openStep = open ? null : i),
          ),
          if (open)
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 0, 12, 10),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                if (str(s['error']).isNotEmpty) Text(str(s['error']), style: TextStyle(color: nx.bad, fontSize: 12.5)),
                if (s['kind'] != 'test-login') CmdBox(str(s['cmd'])),
                if (log.isNotEmpty) CmdBox(log.split('\n').reversed.take(60).toList().reversed.join('\n'), label: 'Output (last lines)'),
                if (str(s['rollback']).isNotEmpty && (s['status'] == 'done' || s['status'] == 'failed'))
                  Wrap(spacing: 6, children: [
                    TextButton(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: () => _runAction('rollback', i), child: const Text('Roll back')),
                    TextButton(onPressed: () => copyText(context, str(s['rollback'])), child: const Text('Copy rollback')),
                  ]),
              ]),
            ),
        ]),
      );
    }

    return LayoutBuilder(builder: (context, cons) {
      final pad = pagePadding(context);
      if (cons.maxWidth >= 900) {
        return Padding(
          padding: EdgeInsets.all(pad),
          child: Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Expanded(child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [top, const Gap(8), Expanded(child: term)])),
            const SizedBox(width: 12),
            SizedBox(width: 380, child: ListView.builder(itemCount: steps.length, itemBuilder: (_, i) => stepTile(i))),
          ]),
        );
      }
      final termH = (cons.maxHeight * 0.42).clamp(180.0, 440.0);
      return Padding(
        padding: EdgeInsets.fromLTRB(pad, 8, pad, 0),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          ConstrainedBox(constraints: BoxConstraints(maxHeight: cons.maxHeight * 0.32), child: SingleChildScrollView(child: top)),
          const Gap(6),
          SizedBox(height: termH, child: term),
          const Gap(6),
          Expanded(child: ListView.builder(padding: const EdgeInsets.only(bottom: 16), itemCount: steps.length, itemBuilder: (_, i) => stepTile(i))),
        ]),
      );
    });
  }

  // ---------------------------------------------------------------- runs and reports

  Future<void> _loadRuns() async {
    runs = asList(asMap(await apiOf(context).get('/api/vps/runs'))['runs']);
  }

  Future<void> _openReport(String id) async {
    final r = await run(context, () => apiOf(context).get('/api/vps/runs/${Uri.encodeComponent(id)}/report'));
    if (r == null || !mounted) return;
    setState(() {
      report = asMap(r);
      page = 'report';
    });
  }

  Future<void> _openRun(String id, bool resume) async {
    final r = await run(context, () => apiOf(context).post('/api/vps/runs/${Uri.encodeComponent(id)}/open', {'resume': resume}));
    if (r == null || !mounted) return;
    setState(() {
      live = asMap(r);
      termGen++;
      page = 'run';
    });
  }

  Future<void> _deleteRun(String id) async {
    if (!await confirm(context, 'Delete the run', message: 'Delete this run and its report? The passwords it made are then gone from Neximus.', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    await run(context, () async {
      await apiOf(context).delete('/api/vps/runs/${Uri.encodeComponent(id)}');
      await _loadRuns();
    });
    if (mounted) setState(() {});
  }

  Widget _runs() {
    final nx = Nx.of(context);
    final list = runs;
    if (list == null) return const LoadingView();
    return ListView(padding: EdgeInsets.fromLTRB(pagePadding(context), 10, pagePadding(context), 32), children: [
      Text('Every run is saved after each step: resume one after a restart, or read its report.', style: TextStyle(color: nx.text2)),
      const Gap(8),
      if (list.isEmpty) const EmptyState(icon: Icons.history, title: 'No runs yet', message: 'Preview a setup and tap Run live over SSH.'),
      for (final r in list)
        Card(
          margin: const EdgeInsets.symmetric(vertical: 5),
          shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(12), side: BorderSide(color: r['current'] == true ? nx.accent : nx.line)),
          child: Padding(
            padding: const EdgeInsets.all(12),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Row(children: [
                Expanded(child: Text(str(r['title']), style: const TextStyle(fontWeight: FontWeight.w600))),
                StatusChip(r['status'] == 'done' ? 'done' : r['status'] == 'failed' ? 'failed' : 'paused'),
              ]),
              const Gap(4),
              Text(() {
                final c = asMap(r['counts']);
                return '${r['createdAt']} · ${r['target']} · ${r['distro']} · ${c['done']} done, ${c['failed']} failed, ${c['skipped']} skipped, ${c['pending']} to go';
              }(), style: TextStyle(color: nx.muted, fontSize: 12.5)),
              const Gap(6),
              Wrap(spacing: 6, runSpacing: 4, children: [
                if (r['status'] != 'done') FilledButton(onPressed: () => _openRun(str(r['id']), true), child: const Text('Resume')),
                OutlinedButton(onPressed: () => _openRun(str(r['id']), false), child: const Text('Open')),
                OutlinedButton(onPressed: () => _openReport(str(r['id'])), child: const Text('Report')),
                TextButton(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: () => _deleteRun(str(r['id'])), child: const Text('Delete')),
              ]),
            ]),
          ),
        ),
    ]);
  }

  Future<String?> _secret(String key) async {
    final r = await run(context, () => apiOf(context).post('/api/vps/runs/${Uri.encodeComponent(str(report!['id']))}/secret', {'key': key}));
    return r == null ? null : str(asMap(r)['value']);
  }

  Widget _report() {
    final nx = Nx.of(context);
    final r = report;
    if (r == null) return _runs();
    final id = str(r['id']);
    final secretsList = asList(r['secrets']);
    return ListView(padding: EdgeInsets.fromLTRB(pagePadding(context), 8, pagePadding(context), 32), children: [
      MaxWidth(
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
            TextButton.icon(onPressed: () => _go('runs'), icon: const Icon(Icons.arrow_back, size: 18), label: const Text('Runs')),
            const Text('Setup report', style: TextStyle(fontWeight: FontWeight.w600)),
            OutlinedButton(onPressed: () => saveTextFile(context, 'vps-report-${id.length > 8 ? id.substring(0, 8) : id}.md', str(r['markdown']), mime: 'text/markdown'), child: const Text('Download Markdown')),
            OutlinedButton(onPressed: () => copyText(context, str(r['markdown'])), child: const Text('Copy')),
          ]),
          Section(title: 'Credentials', children: [
            if (secretsList.isEmpty) Text('No passwords in this run.', style: TextStyle(color: nx.muted)),
            for (final x in secretsList)
              Builder(builder: (context) {
                final k = '$id:${x['key']}';
                final v = revealed[k];
                return Padding(
                  padding: const EdgeInsets.symmetric(vertical: 4),
                  child: Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                    ConstrainedBox(constraints: const BoxConstraints(minWidth: 140), child: Text(str(x['label']))),
                    SelectableText(v ?? '••••••••', style: const TextStyle(fontFamily: mono)),
                    TextButton(
                      onPressed: () async {
                        if (v != null) {
                          setState(() => revealed.remove(k));
                          return;
                        }
                        final s = await _secret(str(x['key']));
                        if (s != null && mounted) setState(() => revealed[k] = s);
                      },
                      child: Text(v == null ? 'Reveal' : 'Hide'),
                    ),
                    TextButton(
                      onPressed: () async {
                        final s = await _secret(str(x['key']));
                        if (s != null && mounted) copyText(this.context, s);
                      },
                      child: const Text('Copy'),
                    ),
                  ]),
                );
              }),
          ]),
          Section(children: [MarkdownBody(data: str(r['markdown']), selectable: true)]),
        ]),
      ),
    ]);
  }

  // ---------------------------------------------------------------- templates and the editor

  Widget _templates() {
    final nx = Nx.of(context);
    return ListView(padding: EdgeInsets.fromLTRB(pagePadding(context), 8, pagePadding(context), 32), children: [
      Wrap(spacing: 6, runSpacing: 4, children: [
        OutlinedButton.icon(onPressed: () => _importTemplates(false), icon: const Icon(Icons.file_open_outlined, size: 18), label: const Text('Import JSON…')),
        OutlinedButton.icon(onPressed: () => _importTemplates(true), icon: const Icon(Icons.content_paste, size: 18), label: const Text('Import from text…')),
      ]),
      const Gap(8),
      for (final t in templates)
        Card(
          margin: const EdgeInsets.symmetric(vertical: 5),
          child: Padding(
            padding: const EdgeInsets.all(12),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Text(str(t['name']), style: const TextStyle(fontWeight: FontWeight.w600)),
              Text('${t['builtin'] == true ? 'built-in' : 'custom'} · ${asList(t['steps']).length} steps · ${asList(t['vars']).length} variables', style: TextStyle(color: nx.muted, fontSize: 12)),
              const Gap(4),
              Text(str(t['description']), style: TextStyle(color: nx.text2, fontSize: 13)),
              const Gap(6),
              Wrap(spacing: 6, runSpacing: 4, children: [
                if (t['builtin'] != true) FilledButton(onPressed: () => _openEditor(t), child: const Text('Edit')),
                OutlinedButton(onPressed: () => _dupTemplate(str(t['id'])), child: Text(t['builtin'] == true ? 'Duplicate and edit' : 'Duplicate')),
                OutlinedButton(onPressed: () => _exportTemplate(t), child: const Text('Export JSON')),
                if (t['builtin'] != true) TextButton(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: () => _deleteTemplate(t), child: const Text('Delete')),
              ]),
            ]),
          ),
        ),
    ]);
  }

  Future<void> _importTemplates(bool paste) async {
    String? text;
    if (paste) {
      text = await prompt(context, 'Import templates', hint: 'Paste the JSON of one or more templates', multiline: true, ok: 'Import');
    } else {
      text = await pickTextFile();
    }
    if (text == null || text.trim().isEmpty || !mounted) return;
    final r = await run(context, () => apiOf(context).post('/api/vps/templates/import', {'text': text}));
    if (r == null || !mounted) return;
    toast(context, '${asMap(r)['imported']} template(s) imported');
    await _loadBase();
    if (mounted) setState(() {});
  }

  Future<void> _exportTemplate(J t) async {
    final b = await run(context, () => apiOf(context).bytes('/api/vps/templates/${Uri.encodeComponent(str(t['id']))}/export'));
    if (b == null || !mounted) return;
    final slug = str(t['name']).toLowerCase().replaceAll(RegExp(r'[^a-z0-9]'), '-');
    await saveBytesFile(context, '$slug.vps-template.json', b, mime: 'application/json');
  }

  Future<void> _dupTemplate(String id) async {
    final r = await run(context, () => apiOf(context).post('/api/vps/templates/${Uri.encodeComponent(id)}/duplicate'));
    if (r == null || !mounted) return;
    final copy = asMap(r);
    toast(context, '${copy['name']} added');
    await _loadBase();
    _openEditor(copy);
  }

  Future<void> _deleteTemplate(J t) async {
    if (!await confirm(context, 'Delete the template', message: 'Delete ${t['name']}?', ok: 'Delete', danger: true)) return;
    if (!mounted) return;
    await run(context, () async {
      await apiOf(context).delete('/api/vps/templates/${Uri.encodeComponent(str(t['id']))}');
      chosen.remove(t['id']);
      await _loadBase();
    });
    if (mounted) setState(() {});
  }

  void _openEditor(J t) {
    setState(() {
      editing = {...t, 'steps': asList(t['steps']).map((s) => {...s}).toList()};
      editName.text = str(t['name']);
      editDesc.text = str(t['description']);
      editVars.text = str(t['varsText']);
      editNote = '';
      page = 'editor';
    });
  }

  Future<void> _saveEditor() async {
    final t = editing!;
    t['name'] = editName.text;
    t['description'] = editDesc.text;
    try {
      final saved = asMap(await apiOf(context).post('/api/vps/templates', {'template': t, 'varsText': editVars.text}));
      editing = {...saved, 'steps': asList(saved['steps']).map((s) => {...s}).toList()};
      editVars.text = str(saved['varsText']);
      editNote = str(saved['note']).isEmpty ? 'Saved.' : str(saved['note']);
      if (mounted) toast(context, '${saved['name']} saved');
      await _loadBase();
    } catch (e) {
      editNote = '$e';
    }
    if (mounted) setState(() {});
  }

  Future<void> _editStep([int? i]) async {
    final t = editing!;
    final steps = asList(t['steps']);
    final add = i == null;
    final maxOrder = steps.fold<int>(0, (m, s) => ((s['order'] as num?)?.toInt() ?? 0) > m ? (s['order'] as num).toInt() : m);
    final s = add
        ? <String, dynamic>{'id': 'step-${steps.length + 1}', 'name': 'New step', 'order': maxOrder + 1, 'kind': 'shell', 'when': '', 'foreach': '', 'cmd': {}, 'check': {}, 'rollback': {}, 'ports': '', 'note': '', 'ansible': ''}
        : {...steps[i]};
    final c = <String, TextEditingController>{
      for (final k in ['id', 'name', 'order', 'when', 'foreach', 'ports', 'note', 'ansible']) k: TextEditingController(text: str(s[k])),
      for (final f in ['cmd', 'check', 'rollback'])
        for (final fam in _families) '${f}_$fam': TextEditingController(text: str(asMap(s[f])[fam])),
    };
    var kind = str(s['kind']).isEmpty ? 'shell' : str(s['kind']);
    final ok = await showForm<bool>(context, title: add ? 'Add step' : 'Edit step ${s['name']}', builder: (ctx) {
      Widget f(String k, String label, {String? hint, int lines = 1, bool code = false, TextInputType? type}) => Padding(
            padding: const EdgeInsets.only(bottom: 10),
            child: TextField(
              controller: c[k],
              minLines: lines,
              maxLines: lines == 1 ? 1 : lines + 6,
              keyboardType: type,
              autocorrect: false,
              style: code ? const TextStyle(fontFamily: mono, fontSize: 12.5) : null,
              decoration: InputDecoration(labelText: label, hintText: hint, alignLabelWithHint: lines > 1),
            ),
          );
      Widget per(String field, String title) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Padding(padding: const EdgeInsets.only(top: 6, bottom: 6), child: Text(title, style: const TextStyle(fontWeight: FontWeight.w600))),
            for (final fam in _families) f('${field}_$fam', _familyNames[fam]!, lines: 3, code: true),
          ]);
      return StatefulBuilder(builder: (ctx, set) {
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          f('id', 'Id', code: true),
          f('name', 'Name'),
          Padding(
            padding: const EdgeInsets.only(bottom: 10),
            child: DropdownButtonFormField<String>(
              initialValue: kind,
              decoration: const InputDecoration(labelText: 'Kind'),
              items: const [
                DropdownMenuItem(value: 'shell', child: Text('shell')),
                DropdownMenuItem(value: 'test-login', child: Text('test-login')),
                DropdownMenuItem(value: 'lockdown', child: Text('lockdown')),
              ],
              onChanged: (v) => set(() => kind = v ?? 'shell'),
            ),
          ),
          f('order', 'Order', type: TextInputType.number),
          f('when', 'When (a condition on the variables)', hint: 'docker && !rootless', code: true),
          f('foreach', 'For each line of', hint: 'sites', code: true),
          f('ports', 'Ports it opens', hint: '80/tcp 443/tcp', code: true),
          f('note', 'Note'),
          per('cmd', 'Commands'),
          per('check', 'Already done when (exits 0)'),
          per('rollback', 'Rollback'),
          f('ansible', 'Ansible tasks (YAML, optional)', lines: 3, code: true),
          OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
            TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
            FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('OK')),
          ]),
        ]);
      });
    });
    if (ok != true || !mounted) return;
    Map<String, String> pf(String field) => {
          for (final fam in _families)
            if (c['${field}_$fam']!.text.trim().isNotEmpty) fam: c['${field}_$fam']!.text,
        };
    final next = <String, dynamic>{
      ...s,
      'id': c['id']!.text.trim(),
      'name': c['name']!.text.trim(),
      'kind': kind,
      'order': int.tryParse(c['order']!.text.trim()) ?? 0,
      'when': c['when']!.text.trim(),
      'foreach': c['foreach']!.text.trim(),
      'ports': c['ports']!.text.trim(),
      'note': c['note']!.text,
      'ansible': c['ansible']!.text,
      'cmd': pf('cmd'),
      'check': pf('check'),
      'rollback': pf('rollback'),
    };
    final clash = steps.asMap().entries.any((e) => e.key != i && e.value['id'] == next['id']);
    if (str(next['id']).isEmpty || clash) {
      toast(context, 'The id is empty or used by another step.', error: true);
      return;
    }
    setState(() {
      if (add) {
        steps.add(next);
      } else {
        steps[i] = next;
      }
      t['steps'] = steps;
    });
  }

  void _moveStep(int i, int j) {
    final steps = asList(editing!['steps']);
    if (j < 0 || j >= steps.length) return;
    setState(() {
      final a = steps[i], b = steps[j];
      steps[i] = b;
      steps[j] = a;
      final oa = a['order'];
      a['order'] = b['order'];
      b['order'] = oa;
      editing!['steps'] = steps;
    });
  }

  Future<void> _removeStep(int i) async {
    if (!await confirm(context, 'Remove the step?', message: 'It is removed from this template when you save.', ok: 'Remove', danger: true)) return;
    setState(() {
      final steps = asList(editing!['steps'])..removeAt(i);
      editing!['steps'] = steps;
    });
  }

  Widget _editor() {
    final nx = Nx.of(context);
    final t = editing;
    if (t == null) return _templates();
    final steps = asList(t['steps']);
    return ListView(padding: EdgeInsets.fromLTRB(pagePadding(context), 8, pagePadding(context), 32), children: [
      MaxWidth(
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
            TextButton.icon(onPressed: () => _go('templates'), icon: const Icon(Icons.arrow_back, size: 18), label: const Text('Templates')),
            const Text('Edit template', style: TextStyle(fontWeight: FontWeight.w600)),
            FilledButton.icon(onPressed: _saveEditor, icon: const Icon(Icons.save_outlined, size: 18), label: const Text('Save')),
          ]),
          if (editNote.isNotEmpty)
            Padding(padding: const EdgeInsets.all(6), child: Text(editNote, style: TextStyle(color: editNote.startsWith('Saved') ? nx.warn : nx.bad))),
          const Gap(8),
          TextField(controller: editName, decoration: const InputDecoration(labelText: 'Name')),
          const Gap(10),
          TextField(controller: editDesc, decoration: const InputDecoration(labelText: 'Description'), maxLines: 3, minLines: 1),
          const Gap(10),
          TextField(
            controller: editVars,
            minLines: 5,
            maxLines: 16,
            autocorrect: false,
            style: const TextStyle(fontFamily: mono, fontSize: 12.5),
            decoration: const InputDecoration(
              labelText: 'Variables',
              alignLabelWithHint: true,
              helperMaxLines: 6,
              helperText:
                  'One per line: key | kind | label | default | options or fields (a,b) | check | help. Kinds: text, number, bool, choice, secret, lines, key, file. Checks: user, domain, port, ports, email, number, timezone, locale, hostname, ident, path.',
            ),
          ),
          const Gap(6),
          Text(
              'Neximus fills in: ${derived.map((d) => '{{${d['key']}}} (${d['about']})').join(', ')}. A lines variable repeats a step (for each) with its fields as variables; a file variable gives {{name_b64}}.',
              style: TextStyle(color: nx.muted, fontSize: 12)),
          const Gap(12),
          Row(children: [
            const Expanded(child: Text('Steps', style: TextStyle(fontWeight: FontWeight.w600, fontSize: 15))),
            TextButton.icon(onPressed: () => _editStep(), icon: const Icon(Icons.add, size: 18), label: const Text('Add step')),
          ]),
          for (var i = 0; i < steps.length; i++)
            Card(
              margin: const EdgeInsets.symmetric(vertical: 4),
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 8, 4, 8),
                child: Row(children: [
                  Expanded(
                    child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      Text('${i + 1}. ${steps[i]['name']}', style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
                      Text(
                          '${steps[i]['id']} · ${str(steps[i]['kind']).isEmpty ? 'shell' : steps[i]['kind']}${str(steps[i]['when']).isNotEmpty ? ' · when ${steps[i]['when']}' : ''}${str(steps[i]['foreach']).isNotEmpty ? ' · for each ${steps[i]['foreach']}' : ''}',
                          style: TextStyle(color: nx.muted, fontSize: 12),
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis),
                    ]),
                  ),
                  PopupMenuButton<String>(
                    tooltip: 'Step actions',
                    onSelected: (a) => switch (a) {
                      'up' => _moveStep(i, i - 1),
                      'down' => _moveStep(i, i + 1),
                      'edit' => _editStep(i),
                      _ => _removeStep(i),
                    },
                    itemBuilder: (_) => [
                      PopupMenuItem(value: 'up', enabled: i > 0, child: const Text('Move up')),
                      PopupMenuItem(value: 'down', enabled: i < steps.length - 1, child: const Text('Move down')),
                      const PopupMenuItem(value: 'edit', child: Text('Edit')),
                      const PopupMenuItem(value: 'remove', child: Text('Remove')),
                    ],
                  ),
                ]),
              ),
            ),
        ]),
      ),
    ]);
  }

  // ---------------------------------------------------------------- page

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final nx = Nx.of(context);
    if (!loaded) return loadError != null ? ErrorView(error: loadError!, onRetry: _show) : const LoadingView();
    final tabOf = page == 'preview' ? 'setup' : page == 'report' ? 'runs' : page == 'editor' ? 'templates' : page;
    final r = asMap(live?['run']);
    final running = r['status'] == 'running';
    final body = switch (page) {
      'preview' => _preview_(),
      'run' => _run(),
      'report' => _report(),
      'templates' => _templates(),
      'editor' => _editor(),
      'runs' => _runs(),
      _ => _setup(),
    };
    return Column(children: [
      Material(
        color: nx.surface,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(8, 6, 8, 6),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            SizedBox(
              height: 40,
              child: ListView(scrollDirection: Axis.horizontal, children: [
                for (final p in _pages)
                  Padding(
                    padding: const EdgeInsets.only(right: 6),
                    child: ChoiceChip(label: Text(p.$2), selected: tabOf == p.$1, onSelected: (_) => _go(p.$1)),
                  ),
              ]),
            ),
            if (running) Padding(padding: const EdgeInsets.only(top: 4, left: 4), child: Text('running: ${r['title']}', style: TextStyle(color: nx.warn, fontSize: 12), overflow: TextOverflow.ellipsis)),
          ]),
        ),
      ),
      const Divider(height: 1),
      Expanded(child: body),
    ]);
  }
}
