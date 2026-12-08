// "Publish with the agent" (web/js/publish-agent.js): a few questions (server, target folder, deploy method,
// trigger, what comes after the deploy), then the agent writes a Publish flow, typed into its CLI (the server
// watches neximus-flows.json in its folder) or in one background run of an agent CLI. The preview shows the flow,
// its problems and a dry run; Save keeps it inactive and linked to the agent. A dry run or a run of the linked flow
// that fails goes back to the same agent to fix (at most 3 times in a row). Server: /api/publish/agent/...
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../proxy/common.dart';
import 'publish_model.dart';

String _enc(String s) => Uri.encodeComponent(s);

/// Opens the questions for an agent (the first one with a folder when none is given). edit: change its linked flow.
Future<void> openPublishAgent(BuildContext context, PublishHub hub, {String? agentId, bool? edit, required void Function(String id) onOpenFlow}) async {
  final agents = (await hub.loadAgentNames()).where((a) => str(a['folder']).isNotEmpty).toList();
  if (!context.mounted) return;
  if (agents.isEmpty) {
    toast(context, 'Add an agent first: the agent writes the flow for its own folder.', error: true);
    return;
  }
  final id = agentId != null && agents.any((a) => a['id'] == agentId) ? agentId : str(agents.first['id']);
  await openForm<void>(context, _AskPage(hub: hub, agents: agents, agentId: id, edit: edit, onOpenFlow: onOpenFlow));
}

class _AskPage extends StatefulWidget {
  const _AskPage({required this.hub, required this.agents, required this.agentId, required this.edit, required this.onOpenFlow});
  final PublishHub hub;
  final List<Map<String, dynamic>> agents;
  final String agentId;
  final bool? edit;
  final void Function(String id) onOpenFlow;
  @override
  State<_AskPage> createState() => _AskPageState();
}

class _AskPageState extends State<_AskPage> {
  late String id = widget.agentId;
  Map<String, dynamic>? info;
  String? loadError;
  final Map<String, dynamic> _v = {};
  final _target = TextEditingController();
  final _cron = TextEditingController();
  final _branch = TextEditingController();
  final _restartName = TextEditingController();
  final _health = TextEditingController();
  String _cronNext = '';
  bool _cronBad = false;
  Timer? _cronTimer;

  PublishHub get hub => widget.hub;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _cronTimer?.cancel();
    for (final c in [_target, _cron, _branch, _restartName, _health]) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _load() async {
    setState(() {
      info = null;
      loadError = null;
    });
    try {
      final i = asMap(await hub.api.get('/api/publish/agent/${_enc(id)}'));
      final a = asMap(i['answers']);
      if (!mounted) return;
      setState(() {
        info = i;
        _v
          ..clear()
          ..addAll({
            'mode': a['mode'] == 'background' ? 'background' : 'cli',
            'cli': str(a['cli']).isNotEmpty ? str(a['cli']) : (strs(i['clis']).isEmpty ? '' : strs(i['clis']).first),
            'server': str(a['server']),
            'method': str(a['method']).isEmpty ? 'auto' : str(a['method']),
            'trigger': str(a['trigger']).isEmpty ? 'manual' : str(a['trigger']),
            'restart': str(a['restart']).isEmpty ? 'none' : str(a['restart']),
            'notify': truthy(a['notify']),
            'rollback': truthy(a['rollback']),
            'what': (widget.edit ?? i['linked'] != null) ? 'edit' : 'new',
          });
        _target.text = str(a['target']);
        _cron.text = str(a['cron']).isEmpty ? '0 2 * * *' : str(a['cron']);
        _branch.text = str(a['branch']);
        _restartName.text = str(a['restartName']);
        _health.text = str(a['healthUrl']);
      });
      if (_v['trigger'] == 'schedule') _cronPreview();
    } catch (e) {
      if (mounted) setState(() => loadError = '$e');
    }
  }

  void _cronPreview() {
    _cronTimer?.cancel();
    _cronTimer = Timer(const Duration(milliseconds: 250), () async {
      try {
        final r = asMap(await hub.api.get('/api/publish/cron', query: {'expr': _cron.text}));
        final next = strs(r['next']);
        if (mounted) {
          setState(() {
            _cronNext = next.isEmpty ? 'Never runs.' : 'Next: ${next.map(when).join(' · ')}';
            _cronBad = false;
          });
        }
      } catch (e) {
        if (mounted) {
          setState(() {
            _cronNext = '$e';
            _cronBad = true;
          });
        }
      }
    });
  }

  void set(String k, Object v) {
    setState(() => _v[k] = v);
    if (k == 'trigger' && v == 'schedule') _cronPreview();
  }

  List<(String, String)> _pairs(Object? list) => [for (final p in asList(list)) (str(asList(p).first), str(asList(p).length > 1 ? asList(p)[1] : asList(p).first))];

  Future<void> _ask(FormPageState form) async {
    final i = info;
    if (i == null) return;
    final answers = {
      'mode': truthy(i['onlyBackground']) ? 'background' : _v['mode'],
      'cli': _v['cli'] ?? '',
      'server': _v['server'],
      'target': _target.text.trim(),
      'method': _v['method'],
      'trigger': _v['trigger'],
      'cron': _cron.text.trim(),
      'branch': _branch.text.trim(),
      'restart': _v['restart'],
      'restartName': _restartName.text.trim(),
      'healthUrl': _health.text.trim(),
      'notify': truthy(_v['notify']),
      'rollback': truthy(_v['rollback']),
    };
    try {
      final res = asMap(await hub.api.post('/api/publish/agent/${_enc(id)}/ask', {'answers': answers, 'edit': i['linked'] != null && _v['what'] == 'edit'}));
      hub.watching.add(id);
      if (!mounted) return;
      toast(
        context,
        res['mode'] == 'background'
            ? '${str(res['cli'])} writes the flow in the background'
            : 'Asked ${hub.agentNames[id] ?? 'the agent'} in its CLI: the preview opens once ${str(res['file'])} is written',
      );
      Navigator.pop(context);
    } catch (e) {
      form.setError('$e');
    }
  }

  Future<void> _publishNow(Map<String, dynamic> linked) async {
    try {
      if (truthy(linked['running'])) {
        final st = asMap(await hub.api.get('/api/publish/state'));
        final live = asMaps(st['running']).where((r) => r['flowId'] == linked['id']).firstOrNull;
        if (live != null) await hub.api.post('/api/publish/runs/${_enc(str(live['id']))}/cancel');
        if (mounted) toast(context, 'Stopping the publish…');
      } else {
        await hub.api.post('/api/publish/flows/${_enc(str(linked['id']))}/run', const {});
        if (mounted) toast(context, 'Publishing ${str(linked['name'])}');
      }
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final i = info;
    return FormPage(
      title: 'Publish with the agent',
      saveLabel: 'Ask the agent',
      onSave: i == null ? null : _ask,
      sections: [
        (
          'q',
          'Questions',
          (_) {
            final children = <Widget>[
              const Hint(
                'The agent looks at its project and writes a Publish flow for it. You see the flow, its problems and a dry run before anything is saved; a saved flow stays inactive until you switch it on.',
              ),
              Pick<String>('Agent', id, [for (final a in widget.agents) (str(a['id']), '${str(a['name'])} · ${str(a['folder'])}')], (v) {
                id = v;
                _load();
              }),
            ];
            if (loadError != null) {
              children.add(Text(loadError!, style: TextStyle(color: nx.bad)));
            } else if (i == null) {
              children.add(
                const Padding(
                  padding: EdgeInsets.all(16),
                  child: LoadingView(),
                ),
              );
            } else {
              final linked = i['linked'] == null ? null : asMap(i['linked']);
              final clis = strs(i['clis']);
              final mode = str(_v['mode']);
              final trigger = str(_v['trigger']);
              final method = str(_v['method']);
              if (linked != null) {
                children.add(
                  Card(
                    margin: const EdgeInsets.only(bottom: 12),
                    color: nx.panel2,
                    child: Padding(
                      padding: const EdgeInsets.all(12),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          Text(str(linked['name']), style: const TextStyle(fontWeight: FontWeight.w600)),
                          Text('${str(linked['text'])}${truthy(linked['autoFix']) ? ' · auto-fix on' : ''}', style: TextStyle(color: nx.text2, fontSize: 13)),
                          const Gap(8),
                          Wrap(
                            spacing: 8,
                            runSpacing: 6,
                            children: [
                              FilledButton.tonal(
                                onPressed: () {
                                  Navigator.pop(context);
                                  _publishNow(linked);
                                },
                                child: Text(truthy(linked['running']) ? '■ Stop' : '▶ Publish now'),
                              ),
                              OutlinedButton(
                                onPressed: () {
                                  Navigator.pop(context);
                                  openPreview(context, hub, id, 'linked', onSaved: widget.onOpenFlow);
                                },
                                child: const Text('Test (dry run)…'),
                              ),
                              OutlinedButton(
                                onPressed: () {
                                  Navigator.pop(context);
                                  widget.onOpenFlow(str(linked['id']));
                                },
                                child: const Text('Open in Publish'),
                              ),
                            ],
                          ),
                          const Gap(10),
                          Pick<String>('What the agent does', str(_v['what']), [('edit', 'Change ${str(linked['name'])}'), ('new', 'Write a new flow')], (v) => set('what', v)),
                        ],
                      ),
                    ),
                  ),
                );
              }
              if (truthy(i['onlyBackground'])) {
                children.add(Hint('${str(asMap(i['agent'])['name'])} is a shell: an agent CLI writes the flow in the background.'));
              } else {
                children.add(
                  Choice<String>(
                    mode,
                    [('cli', 'In its CLI${truthy(asMap(i['agent'])['live']) ? '' : ' (started for it)'}: you can talk to it'), ('background', 'In the background (one run, no terminal)')],
                    (v) => set('mode', v),
                    label: 'How',
                    disabled: clis.isEmpty ? {'background'} : const {},
                  ),
                );
              }
              if (mode == 'background' || truthy(i['onlyBackground'])) {
                children.add(Pick<String>('Agent CLI for the background run', str(_v['cli']), clis.isEmpty ? [('', 'none installed')] : [for (final c in clis) (c, c)], (v) => set('cli', v)));
              }
              final servers = asMaps(i['servers']);
              children.addAll([
                Pick<String>('Server', str(_v['server']), [
                  ('', 'None yet: the agent leaves a placeholder'),
                  for (final s in servers) (str(s['id']), '${str(s['name'])} (${str(s['username']).isEmpty ? '' : '${str(s['username'])}@'}${str(s['host'])})'),
                ], (v) => set('server', v)),
                Field('Target folder on the server', _target, mono: true, hint: '/var/www/my-app (empty: the agent picks one)'),
                Pick<String>('Deploy method', method, _pairs(i['methods']), (v) => set('method', v)),
                Pick<String>('Trigger', trigger, _pairs(i['triggers']), (v) => set('trigger', v)),
              ]);
              if (trigger == 'schedule') {
                children.add(
                  Field(
                    'Cron expression',
                    _cron,
                    mono: true,
                    onChanged: (_) => _cronPreview(),
                    suffix: PopupMenuButton<String>(
                      tooltip: 'Presets',
                      icon: const Icon(Icons.schedule),
                      onSelected: (v) {
                        _cron.text = v;
                        _cronPreview();
                      },
                      itemBuilder: (_) => [for (final p in _pairs(i['cronPresets'])) PopupMenuItem(value: p.$1, child: Text(p.$2))],
                    ),
                  ),
                );
                if (_cronNext.isNotEmpty) {
                  children.add(
                    Padding(
                      padding: const EdgeInsets.only(bottom: 12),
                      child: Text(_cronNext, style: TextStyle(color: _cronBad ? nx.bad : nx.text2, fontSize: 12.5)),
                    ),
                  );
                }
              }
              if (trigger == 'commit' || method == 'git') children.add(Field('Branch', _branch, hint: 'main'));
              children.add(Pick<String>('After the deploy, restart', str(_v['restart']), _pairs(i['restarts']), (v) => set('restart', v)));
              if (_v['restart'] != 'none') children.add(Field('Its name', _restartName, hint: 'my-app'));
              children.addAll([
                Field('Health check URL (optional)', _health, hint: 'https://example.com/health'),
                Check('Notify me when it is published (or failed)', truthy(_v['notify']), (v) => set('notify', v)),
                Check('Roll back when the deploy fails', truthy(_v['rollback']), (v) => set('rollback', v)),
              ]);
            }
            return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: children);
          },
        ),
      ],
    );
  }
}

// ---------------------------------------------------------------- the preview

/// from: "ready" (what the agent wrote), "file" (its neximus-flows.json, problems and all), "linked" (its saved
/// flow). A saved flow opens with `onSaved`.
Future<void> openPreview(BuildContext context, PublishHub hub, String agentId, String from, {required void Function(String id) onSaved}) async {
  if (hub.previewOpen) return;
  Map<String, dynamic> data;
  try {
    data = asMap(await hub.api.post('/api/publish/agent/${_enc(agentId)}/preview', {'from': from}));
  } catch (e) {
    if (context.mounted) toast(context, '$e', error: true);
    return;
  }
  if (!context.mounted) return;
  hub.previewOpen = true;
  final r = await openForm<Object>(context, _PreviewPage(hub: hub, agentId: agentId, data: data));
  hub.previewOpen = false;
  if (r == 'fixing') hub.watching.add(agentId);
  if (r is Map && r['id'] != null) {
    if (context.mounted) toast(context, 'Saved ${str(r['name'])} (inactive), linked to ${str(asMap(data['agent'])['name'])}');
    await hub.refreshState();
    onSaved(str(r['id']));
  }
}

class _PreviewPage extends StatefulWidget {
  const _PreviewPage({required this.hub, required this.agentId, required this.data});
  final PublishHub hub;
  final String agentId;
  final Map<String, dynamic> data;
  @override
  State<_PreviewPage> createState() => _PreviewPageState();
}

class _PreviewPageState extends State<_PreviewPage> {
  late bool _auto = truthy(widget.data['autoFix']);
  String? _dryId;
  Map<String, dynamic>? _dry;
  bool _testing = false;
  bool _busy = false;
  String? _error;
  Timer? _poll;

  Map<String, dynamic> get data => widget.data;
  Map<String, dynamic>? get flow => data['flow'] == null ? null : asMap(data['flow']);
  PublishHub get hub => widget.hub;

  @override
  void initState() {
    super.initState();
    if (truthy(data['retest']) && flow != null) WidgetsBinding.instance.addPostFrameCallback((_) => _startDry());
  }

  @override
  void dispose() {
    _poll?.cancel();
    super.dispose();
  }

  Future<void> _startDry() async {
    if (flow == null) return;
    setState(() {
      _testing = true;
      _error = null;
    });
    try {
      final r = asMap(await hub.api.post('/api/publish/dry-run', {'flow': flow, 'agentId': widget.agentId}));
      _dryId = str(r['id']);
      _pollDry();
    } catch (e) {
      if (mounted) {
        setState(() {
          _testing = false;
          _error = '$e';
        });
      }
    }
  }

  Future<void> _pollDry() async {
    _poll?.cancel();
    final id = _dryId;
    if (id == null || !mounted) return;
    try {
      final r = asMap(await hub.api.get('/api/publish/dry-run/${_enc(id)}'));
      if (!mounted) return;
      setState(() => _dry = r);
      if (!truthy(r['done'])) {
        _poll = Timer(const Duration(milliseconds: 500), _pollDry);
        return;
      }
      setState(() => _testing = false);
      if (asMap(r['run'])['state'] == 'failed' && _auto) {
        try {
          final fix = asMap(await hub.api.post('/api/publish/agent/${_enc(widget.agentId)}/fix', {'flow': flow, 'why': r['failure'], 'dry': true, 'replace': data['replace'], 'auto': true}));
          if (!mounted) return;
          toast(context, 'The dry run failed: asking the agent to fix it (${str(fix['attempt'])}/${str(fix['max'])})');
          Navigator.pop(context, 'fixing');
        } catch (e) {
          if (mounted) setState(() => _error = '$e');
        }
      }
    } catch (e) {
      if (mounted) {
        setState(() {
          _testing = false;
          _error = '$e';
        });
      }
    }
  }

  Future<void> _fix() async {
    final dryRun = asMap(_dry?['run']);
    final problems = strs(data['problems']);
    final why = dryRun['state'] == 'failed' ? str(_dry?['failure']) : (problems.isNotEmpty ? 'Problems Neximus found in the file:\n${problems.join('\n')}' : '');
    if (why.isEmpty) {
      setState(() => _error = flow != null ? 'Nothing to fix yet: run Test (dry run) first.' : 'Nothing to fix.');
      return;
    }
    setState(() => _busy = true);
    try {
      final fix = asMap(await hub.api.post('/api/publish/agent/${_enc(widget.agentId)}/fix', {'flow': flow, 'why': why, 'dry': _dry != null, 'replace': data['replace'], 'auto': false}));
      if (!mounted) return;
      toast(context, 'Asked ${str(asMap(data['agent'])['name'])} to fix the flow (${str(fix['attempt'])}/${str(fix['max'])})');
      Navigator.pop(context, 'fixing');
    } catch (e) {
      if (mounted) {
        setState(() {
          _busy = false;
          _error = '$e';
        });
      }
    }
  }

  Future<void> _save() async {
    setState(() => _busy = true);
    try {
      final s = asMap(await hub.api.post('/api/publish/agent/${_enc(widget.agentId)}/save', {'flow': flow, 'autoFix': _auto, 'replace': data['replace']}));
      if (mounted) Navigator.pop(context, s);
    } catch (e) {
      if (mounted) {
        setState(() {
          _busy = false;
          _error = '$e';
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final f = flow;
    final agentName = str(asMap(data['agent'])['name']);
    final problems = strs(data['problems']);
    final warnings = strs(data['warnings']);
    final attempts = asInt(data['attempts']) ?? 0;
    final pad = pagePadding(context);
    final dryRun = asMap(_dry?['run']);
    final states = asMap(dryRun['nodes']);
    final drawn = dryRun['snapshot'] != null && asList(asMap(dryRun['snapshot'])['nodes']).isNotEmpty ? asMap(dryRun['snapshot']) : f;
    final dryState = _dry == null ? '' : (truthy(_dry!['done']) ? str(dryRun['state']) : 'running');
    return Scaffold(
      appBar: AppBar(
        title: Text(f != null ? 'Preview: ${str(f['name'])}' : "The agent's flow file", overflow: TextOverflow.ellipsis),
        actions: [
          if (f != null)
            Padding(
              padding: const EdgeInsets.only(right: 8),
              child: FilledButton(onPressed: _busy ? null : _save, child: const Text('Save')),
            ),
        ],
      ),
      body: SafeArea(
        top: false,
        child: ListView(
          padding: EdgeInsets.fromLTRB(pad, 12, pad, 40),
          children: [
            MaxWidth(
              max: 860,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Hint(
                    'From $agentName (${str(data['source'])}). Saved only when you press Save: ${str(data['replaceName']).isNotEmpty ? 'it replaces ${str(data['replaceName'])}' : 'linked to $agentName'}, inactive (switch it on in Publish).${attempts > 0 ? ' Fixed by the agent: attempt $attempts of ${str(data['maxAutoFix'])}.' : ''}',
                  ),
                  if (drawn != null) ..._graph(context, drawn, states),
                  if (problems.isNotEmpty)
                    Section(
                      title: 'Problems in the file',
                      children: [for (final p in problems) Text('• $p', style: TextStyle(color: nx.bad, fontSize: 13))],
                    )
                  else
                    Padding(
                      padding: const EdgeInsets.only(bottom: 8),
                      child: Text('No problems in the file${(asInt(data['count']) ?? 1) > 1 ? ' (only the first of its ${str(data['count'])} flows is used)' : ''}.', style: TextStyle(color: nx.good)),
                    ),
                  if (warnings.isNotEmpty)
                    Section(
                      title: 'Still to check',
                      children: [for (final w in warnings) Text('• $w', style: TextStyle(color: nx.warn, fontSize: 13))],
                    ),
                  if (_dry != null)
                    Section(
                      title: 'Dry run',
                      trailing: RunChip(dryState, label: dryState == 'success' ? 'passed' : dryState),
                      children: [
                        Text('every node checks what it needs; nothing is changed', style: TextStyle(color: nx.muted, fontSize: 12.5)),
                        const Gap(6),
                        for (final l in asMaps(_dry!['lines']))
                          Padding(
                            padding: const EdgeInsets.symmetric(vertical: 3),
                            child: Row(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                SizedBox(
                                  width: 22,
                                  child: Text(switch (str(l['state'])) {
                                    'success' => '✓',
                                    'failed' => '✗',
                                    'skipped' => '»',
                                    'running' => '…',
                                    'cancelled' => '–',
                                    _ => '·',
                                  }, style: TextStyle(color: runColor(context, str(l['state'])), fontWeight: FontWeight.w700)),
                                ),
                                Expanded(
                                  child: Column(
                                    crossAxisAlignment: CrossAxisAlignment.start,
                                    children: [
                                      Text(str(l['name']), style: const TextStyle(fontWeight: FontWeight.w500)),
                                      if (str(l['note']).isNotEmpty)
                                        Text(str(l['note']).length > 400 ? str(l['note']).substring(0, 400) : str(l['note']), style: TextStyle(color: nx.text2, fontSize: 12.5)),
                                    ],
                                  ),
                                ),
                              ],
                            ),
                          ),
                      ],
                    ),
                  CheckboxListTile(
                    contentPadding: EdgeInsets.zero,
                    value: _auto,
                    onChanged: (v) => setState(() => _auto = v == true),
                    title: Text('Auto-fix with the agent: a failed dry run or run goes back to $agentName (at most ${str(data['maxAutoFix'])} times in a row)'),
                  ),
                  if (_error != null)
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 6),
                      child: Text(_error!, style: TextStyle(color: nx.bad)),
                    ),
                  const Gap(6),
                  Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      if (f != null) FilledButton(onPressed: _busy ? null : _save, child: const Text('Save')),
                      if (f != null) OutlinedButton(onPressed: _testing || _busy ? null : _startDry, child: Text(_testing ? 'Testing…' : 'Test (dry run)')),
                      OutlinedButton(onPressed: _busy ? null : _fix, child: const Text('Ask the agent to fix')),
                    ],
                  ),
                  const Gap(12),
                  ExpansionTile(tilePadding: EdgeInsets.zero, title: const Text('The file'), children: [MonoBlock(str(data['text']), maxHeight: 400)]),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  /// The flow as a list of its nodes in reading order, with the states of the dry run and the wires.
  List<Widget> _graph(BuildContext context, Map<String, dynamic> f, Map<String, dynamic> states) {
    final nx = Nx.of(context);
    final order = nodeOrder(hub, f);
    final edges = asMaps(f['edges']);
    final byId = {for (final n in asMaps(f['nodes'])) str(n['id']): n};
    return [
      Section(
        title: 'The flow',
        children: [
          for (final n in order)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 4),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Container(
                    width: 32,
                    height: 32,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(color: hexColor(str(hub.typeOf(n)['color']), nx.accent).withValues(alpha: 0.15), borderRadius: BorderRadius.circular(8)),
                    child: Text(str(hub.typeOf(n)['icon'])),
                  ),
                  const Gap.h(8),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Wrap(
                          spacing: 6,
                          crossAxisAlignment: WrapCrossAlignment.center,
                          children: [
                            Text(str(n['name']), style: const TextStyle(fontWeight: FontWeight.w500)),
                            if (str(asMap(states[str(n['id'])])['state']).isNotEmpty && asMap(states[str(n['id'])])['state'] != 'idle') RunChip(str(asMap(states[str(n['id'])])['state'])),
                          ],
                        ),
                        Text(str(n['type']), style: TextStyle(color: nx.muted, fontSize: 12)),
                        for (final e in edges.where((e) => e['from'] == n['id']))
                          Text(
                            '${portLabels[str(e['port'])] ?? '✓'} → ${str(byId[str(e['to'])]?['name'] ?? e['to'])}',
                            style: TextStyle(color: portColor(context, str(e['port']).isEmpty ? 'success' : str(e['port'])), fontSize: 12),
                          ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
        ],
      ),
    ];
  }
}

// ---------------------------------------------------------------- what the agents are doing (above the flows)

class AgentStrip extends StatelessWidget {
  const AgentStrip({super.key, required this.hub, required this.onOpenFlow});
  final PublishHub hub;
  final void Function(String id) onOpenFlow;

  Future<void> _stop(BuildContext context, String id) async {
    try {
      await hub.api.post('/api/publish/agent/${_enc(id)}/stop');
      hub.watching.remove(id);
      await hub.refreshState();
    } catch (e) {
      if (context.mounted) toast(context, '$e', error: true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final rows = hub.agentWork.entries.where((e) => asMap(e.value)['state'] != 'idle' || str(asMap(e.value)['note']).isNotEmpty).toList();
    if (rows.isEmpty) return const SizedBox.shrink();
    return Column(
      children: [
        for (final e in rows)
          () {
            final w = asMap(e.value);
            final id = e.key;
            final name = hub.agentNames[id] ?? 'Agent';
            String text;
            Color? color;
            final actions = <Widget>[];
            if (w['state'] == 'waiting') {
              text = w['mode'] == 'background' ? '${str(w['cli']).isEmpty ? 'An agent CLI' : str(w['cli'])} writes the flow in the background…' : 'writes the flow in its CLI…';
              if (str(w['problem']).isNotEmpty) {
                text += '\n${str(w['problem'])}';
                actions.add(
                  TextButton(
                    onPressed: () => openPreview(context, hub, id, 'file', onSaved: onOpenFlow),
                    child: const Text('Show the file'),
                  ),
                );
              }
              actions.add(TextButton(onPressed: () => _stop(context, id), child: const Text('Stop')));
            } else if (w['state'] == 'ready') {
              text = 'its flow is ready${truthy(w['retest']) ? ' (fixed: it is tested at once)' : ''}';
              actions.add(
                FilledButton.tonal(
                  onPressed: () => openPreview(context, hub, id, 'ready', onSaved: onOpenFlow),
                  child: const Text('Review'),
                ),
              );
              actions.add(TextButton(onPressed: () => _stop(context, id), child: const Text('Dismiss')));
            } else {
              text = str(w['note']);
              color = truthy(w['bad']) ? nx.bad : nx.muted;
              actions.add(IconButton(onPressed: () => _stop(context, id), icon: const Icon(Icons.close, size: 18), tooltip: 'Hide this note'));
            }
            return Card(
              color: nx.panel2,
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 8, 6, 6),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Row(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        const Text('🚀  '),
                        Expanded(
                          child: Text.rich(
                            TextSpan(
                              children: [
                                TextSpan(
                                  text: '$name ',
                                  style: const TextStyle(fontWeight: FontWeight.w600),
                                ),
                                TextSpan(
                                  text: text,
                                  style: TextStyle(color: color ?? nx.text2),
                                ),
                              ],
                            ),
                          ),
                        ),
                      ],
                    ),
                    Wrap(alignment: WrapAlignment.end, spacing: 4, children: actions),
                  ],
                ),
              ),
            );
          }(),
      ],
    );
  }
}
