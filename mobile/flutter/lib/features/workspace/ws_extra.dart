// What web/js/ws-extra.js and the agent menu add: the command palette, the history pages, plugins (and a plugin's
// terminal), Parallel agent (a git worktree) and Merge back, Publish with the agent, VS Code (code-server).
import 'package:flutter/material.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import 'agent_form.dart';
import 'agent_history.dart';
import 'ws_data.dart';

void openHistory(BuildContext context, {Agent? agent, bool recordingsOnly = false}) {
  Navigator.of(context).push(MaterialPageRoute(builder: (_) => HistoryPage(agentId: agent?.id, recordingsOnly: recordingsOnly, title: agent?.name)));
}

/// VS Code of the web version: a code-server page of the server, opened in the browser.
Future<void> openVsCode(BuildContext context, Agent a) async {
  final r = await run(context, () => apiOf(context).post('/api/agents/${enc(a.id)}/open-vscode'));
  final url = str(asMap(r)['url']);
  if (url.isEmpty) return;
  final ok = await launchUrl(Uri.parse(url), mode: LaunchMode.externalApplication);
  if (!ok && context.mounted) copyText(context, url);
}

// ---------- Parallel agent, Merge back ----------

Future<void> parallelAgent(BuildContext context, Agent a) async {
  final branch = await prompt(context, 'Parallel agent',
      hint: 'agent/task-1', initial: 'agent/task-1', ok: 'Create');
  if (branch == null || branch.trim().isEmpty || !context.mounted) return;
  toast(context, 'Making the worktree of ${branch.trim()}…');
  final made = await run(context, () => apiOf(context).post('/api/agents/${enc(a.id)}/parallel', {'branch': branch.trim()}));
  if (made == null || !context.mounted) return;
  toast(context, 'New agent on branch ${branch.trim()} in ${asMap(made)['folder']}');
  Ws.instance.reloadAgents();
}

Future<void> mergeBack(BuildContext context, Agent a) async {
  if (a.worktreeOf.isEmpty) {
    toast(context, 'This agent is not a parallel agent (no worktree).');
    return;
  }
  final parent = Ws.instance.agent(a.worktreeOf);
  if (!await confirm(context, 'Merge and remove',
      message: 'Merge ${a.branch} into ${parent?.name ?? 'its parent'}\'s branch, then remove the worktree and this agent?', ok: 'Merge')) {
    return;
  }
  if (!context.mounted) return;
  toast(context, 'Merging ${a.branch}…');
  final r = await run(context, () => apiOf(context).post('/api/agents/${enc(a.id)}/merge-back'));
  if (r != null && context.mounted) {
    toast(context, 'Merged ${asMap(r)['branch']} into ${asMap(r)['parentName']}');
    Ws.instance.reloadAgents();
  }
}

// ---------- Plugins ----------

Future<void> runPlugin(BuildContext context, Json action, {String? agentId}) async {
  final r = await run(context, () => apiOf(context).post('/api/plugins/${action['index']}/run', agentId != null ? {'agentId': agentId} : <String, dynamic>{}));
  if (r == null || !context.mounted) return;
  final m = asMap(r);
  if (m['terminal'] != null) {
    Navigator.of(context).push(MaterialPageRoute(
      builder: (_) => Scaffold(
        appBar: AppBar(title: Text(str(m['label']))),
        body: SafeArea(top: false, child: ServerTerminal(path: '/ws/shell', query: {'id': str(m['terminal'])}, autofocus: false)),
      ),
    ));
  } else {
    toast(context, str(m['message']), error: m['ok'] != true);
  }
}

Future<void> openPlugins(BuildContext context, {Agent? agent}) {
  return Navigator.of(context).push(MaterialPageRoute(builder: (_) => _PluginsPage(agent: agent)));
}

class _PluginsPage extends StatefulWidget {
  const _PluginsPage({this.agent});
  final Agent? agent;
  @override
  State<_PluginsPage> createState() => _PluginsPageState();
}

class _PluginsPageState extends State<_PluginsPage> {
  final _key = GlobalKey<AsyncViewState<Json>>();
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final agent = widget.agent;
    return NxPage(
      title: 'Plugins',
      subtitle: agent?.name,
      actions: [
        PageAction(Icons.add_box_outlined, 'Add an example', () async {
          final r = await run(context, () => apiOf(context).post('/api/plugins/example'), done: 'Example plugin added');
          if (r != null) _key.currentState?.reload();
        }),
      ],
      body: AsyncView<Json>(
        key: _key,
        load: () async => asMap(await apiOf(context).get('/api/plugins')),
        builder: (context, data, reload) {
          final actions = asList(data['actions']);
          return ListView(padding: EdgeInsets.all(pagePadding(context)), children: [
            Text('A plugin is a folder with a plugin.json in this folder of the server: its actions show here and in the command palette; its events run on the agents\' events.',
                style: TextStyle(color: nx.text2)),
            const Gap(8),
            KV('Folder', str(data['dir']), mono: true, copy: true),
            const Gap(8),
            if (actions.isEmpty)
              const EmptyState(icon: Icons.extension_off_outlined, title: 'No plugins yet', message: 'Make a folder with a plugin.json in the plugins folder (Add an example adds one).')
            else
              for (final a in actions)
                Card(
                  child: ListTile(
                    title: Text('${a['plugin']}: ${a['label']}'),
                    subtitle: Text(
                      '${a['command']}\n${a['scope'] == 'agent' ? (agent != null ? 'for ${agent.name}' : 'for an agent') : 'global'}${a['terminal'] == true ? ' · terminal' : ''}',
                      style: const TextStyle(fontFamily: mono, fontSize: 12),
                      maxLines: 3,
                      overflow: TextOverflow.ellipsis,
                    ),
                    isThreeLine: true,
                    trailing: FilledButton.tonal(
                      onPressed: a['scope'] == 'agent' && agent == null ? null : () => runPlugin(context, a, agentId: a['scope'] == 'agent' ? agent?.id : null),
                      child: const Text('Run'),
                    ),
                  ),
                ),
          ]);
        },
      ),
    );
  }
}

// ---------- the command palette ----------

class _Cmd {
  _Cmd(this.label, this.icon, this.run);
  final String label;
  final IconData icon;
  final VoidCallback run;
}

/// Every command (agents, plugins, the Workspace's pages) behind one search: tap runs it.
Future<void> openPalette(BuildContext context, {required void Function(Agent a, String tab) onOpen}) {
  return Navigator.of(context).push(MaterialPageRoute(fullscreenDialog: true, builder: (ctx) => _Palette(onOpen: onOpen, host: context)));
}

class _Palette extends StatefulWidget {
  const _Palette({required this.onOpen, required this.host});
  final void Function(Agent a, String tab) onOpen;
  /// the Workspace page's context (the commands run there once the palette is closed)
  final BuildContext host;
  @override
  State<_Palette> createState() => _PaletteState();
}

class _PaletteState extends State<_Palette> {
  String _q = '';
  List<Json> _plugins = [];

  @override
  void initState() {
    super.initState();
    apiOf(context).get('/api/plugins').then((v) {
      if (mounted) setState(() => _plugins = asList(asMap(v)['actions']));
    }, onError: (_) {});
  }

  List<_Cmd> _commands() {
    final host = widget.host;
    final out = <_Cmd>[
      _Cmd('Add an agent', Icons.add, () => openAgentForm(host)),
      _Cmd('Search agent history', Icons.manage_search, () => openHistory(host)),
      _Cmd('Recorded sessions', Icons.video_library_outlined, () => openHistory(host, recordingsOnly: true)),
      _Cmd('Plugins…', Icons.extension_outlined, () => openPlugins(host)),
      _Cmd('Go to Accounts', Icons.group_outlined, () => Shell.open(host, 'accounts')),
      _Cmd('Go to Notes', Icons.sticky_note_2_outlined, () => Shell.open(host, 'notes')),
      _Cmd('Go to Konsole', Icons.terminal, () => Shell.open(host, 'konsole')),
      _Cmd('Go to Background tasks', Icons.task_alt, () => Shell.open(host, 'tasks')),
      _Cmd('Go to Publish', Icons.rocket_launch_outlined, () => Shell.open(host, 'publish')),
      for (final p in _plugins.where((x) => x['scope'] != 'agent')) _Cmd('${p['plugin']}: ${p['label']}', Icons.extension, () => runPlugin(host, p)),
    ];
    for (final a in Ws.instance.agents) {
      final n = a.name;
      out.addAll([
        _Cmd('Open $n', Icons.smart_toy_outlined, () => widget.onOpen(a, 'cli')),
        _Cmd('${a.live ? 'Stop' : 'Start'} $n', a.live ? Icons.stop : Icons.play_arrow, () => setRunning(host, a, !a.live)),
        _Cmd('Files of $n', Icons.folder_outlined, () => widget.onOpen(a, 'files')),
        _Cmd('Todos of $n', Icons.checklist, () => widget.onOpen(a, 'todo')),
        _Cmd('Notes of $n', Icons.sticky_note_2_outlined, () => widget.onOpen(a, 'notes')),
        _Cmd('Git of $n', Icons.merge_type, () => widget.onOpen(a, 'git')),
        _Cmd('Terminal in $n', Icons.tab, () => widget.onOpen(a, 'shells')),
        _Cmd('History of $n', Icons.history, () => widget.onOpen(a, 'history')),
        _Cmd('Review changes of $n', Icons.rate_review_outlined, () => widget.onOpen(a, 'review')),
        for (final p in _plugins.where((x) => x['scope'] == 'agent')) _Cmd('${p['plugin']}: ${p['label']} ($n)', Icons.extension, () => runPlugin(host, p, agentId: a.id)),
        _Cmd('Parallel agent of $n (git worktree)', Icons.call_split, () => parallelAgent(host, a)),
        if (a.worktreeOf.isNotEmpty) _Cmd('Merge back $n', Icons.call_merge, () => mergeBack(host, a)),
        _Cmd('Publish $n with the agent…', Icons.rocket_launch_outlined, () => openPublishAgent(host, a)),
      ]);
    }
    return out;
  }

  /// As the desktop palette: a substring first (earlier is better), else the letters in order.
  static int? _score(String label, String q) {
    if (q.isEmpty) return 0;
    final l = label.toLowerCase();
    final i = l.indexOf(q);
    if (i >= 0) return i;
    var at = 0;
    for (final c in q.split('')) {
      at = l.indexOf(c, at) + 1;
      if (at == 0) return null;
    }
    return 1000 + l.length;
  }

  @override
  Widget build(BuildContext context) {
    final all = _commands();
    final scored = <(int, int, _Cmd)>[];
    for (var i = 0; i < all.length; i++) {
      final s = _score(all[i].label, _q);
      if (s != null) scored.add((s, i, all[i]));
    }
    scored.sort((a, b) => a.$1 != b.$1 ? a.$1.compareTo(b.$1) : a.$2.compareTo(b.$2));
    final shown = scored.take(80).map((e) => e.$3).toList();
    return Scaffold(
      appBar: AppBar(
        title: TextField(
          autofocus: true,
          decoration: const InputDecoration(hintText: 'A command, a menu or an agent…', border: InputBorder.none, filled: false),
          onChanged: (v) => setState(() => _q = v.trim().toLowerCase()),
          onSubmitted: (_) {
            if (shown.isEmpty) return;
            Navigator.pop(context);
            shown.first.run();
          },
        ),
      ),
      body: SafeArea(
        top: false,
        child: shown.isEmpty
            ? const EmptyState(icon: Icons.search_off, title: 'No command matches')
            : ListView.builder(
                itemCount: shown.length,
                itemBuilder: (_, i) => ListTile(
                  leading: Icon(shown[i].icon),
                  title: Text(shown[i].label, overflow: TextOverflow.ellipsis),
                  onTap: () {
                    Navigator.pop(context);
                    shown[i].run();
                  },
                ),
              ),
      ),
    );
  }
}

// ---------- Publish with the agent (web/js/publish-agent.js openPublishAgent) ----------

/// The questions (server, target, deploy method, trigger, after the deploy); the agent then writes a Publish flow
/// (in its CLI or one background run). Its preview, dry run and save are in the Publish menu.
Future<void> openPublishAgent(BuildContext context, Agent a) async {
  final info0 = await run(context, () => apiOf(context).get('/api/publish/agent/${enc(a.id)}'));
  if (info0 == null || !context.mounted) return;
  final info = asMap(info0);
  final ans = asMap(info['answers']);
  final linked = info['linked'] is Map ? asMap(info['linked']) : null;
  final onlyBg = info['onlyBackground'] == true;
  final clis = (info['clis'] as List? ?? []).map(str).toList();
  List<(String, String)> pairs(Object? v) => (v as List? ?? []).whereType<List>().map((p) => (str(p.first), str(p.length > 1 ? p[1] : p.first))).toList();
  final methods = pairs(info['methods']), triggers = pairs(info['triggers']), restarts = pairs(info['restarts']), cronPresets = pairs(info['cronPresets']);
  final servers = asList(info['servers']);

  var mode = onlyBg ? 'background' : (str(ans['mode']) == 'background' ? 'background' : 'cli');
  var cli = str(ans['cli']).isNotEmpty ? str(ans['cli']) : (clis.isNotEmpty ? clis.first : '');
  var server = str(ans['server']);
  var method = methods.any((m) => m.$1 == str(ans['method'])) ? str(ans['method']) : (methods.isNotEmpty ? methods.first.$1 : '');
  var trigger = triggers.any((m) => m.$1 == str(ans['trigger'])) ? str(ans['trigger']) : (triggers.isNotEmpty ? triggers.first.$1 : '');
  var restart = restarts.any((m) => m.$1 == str(ans['restart'])) ? str(ans['restart']) : (restarts.isNotEmpty ? restarts.first.$1 : 'none');
  var notify = ans['notify'] == true, rollback = ans['rollback'] == true;
  var edit = linked != null;
  final target = TextEditingController(text: str(ans['target']));
  final cron = TextEditingController(text: str(ans['cron']));
  final branch = TextEditingController(text: str(ans['branch']));
  final restartName = TextEditingController(text: str(ans['restartName']));
  final health = TextEditingController(text: str(ans['healthUrl']));
  if (!servers.any((s) => str(s['id']) == server)) server = '';

  final go = await showForm<bool>(
    context,
    title: 'Publish with ${a.name}',
    builder: (ctx) => StatefulBuilder(builder: (ctx, set) {
      final nx = Nx.of(ctx);
      Widget drop(String label, String value, List<(String, String)> items, void Function(String) on) => Padding(
            padding: const EdgeInsets.only(bottom: 12),
            child: DropdownButtonFormField<String>(
              initialValue: items.any((i) => i.$1 == value) ? value : null,
              isExpanded: true,
              decoration: InputDecoration(labelText: label),
              items: [for (final i in items) DropdownMenuItem(value: i.$1, child: Text(i.$2, overflow: TextOverflow.ellipsis))],
              onChanged: (v) => set(() => on(v ?? '')),
            ),
          );
      Widget field(String label, TextEditingController c, {String? hint}) => Padding(
            padding: const EdgeInsets.only(bottom: 12),
            child: TextField(controller: c, decoration: InputDecoration(labelText: label, hintText: hint)),
          );
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('The agent looks at its project and writes a Publish flow for it. You see the flow, its problems and a dry run (in Publish) before anything is saved; a saved flow stays inactive until you switch it on.',
            style: TextStyle(color: nx.text2)),
        const Gap(10),
        if (linked != null) ...[
          Section(title: str(linked['name']), children: [
            Text('${linked['text']}${linked['autoFix'] == true ? ' · auto-fix on' : ''}', style: TextStyle(color: nx.muted)),
            const Gap(8),
            drop('What the agent does', edit ? 'edit' : 'new', [('edit', 'Change ${linked['name']}'), ('new', 'Write a new flow')], (v) => edit = v == 'edit'),
            TextButton.icon(
              onPressed: () {
                Navigator.pop(ctx);
                Shell.open(context, 'publish');
              },
              icon: const Icon(Icons.open_in_new),
              label: const Text('Open in Publish'),
            ),
          ]),
          const Gap(10),
        ],
        if (onlyBg)
          Text('${a.name} is a shell: an agent CLI writes the flow in the background.', style: TextStyle(color: nx.muted))
        else ...[
          RadioGroup<String>(
            groupValue: mode,
            onChanged: (v) => set(() => mode = v ?? 'cli'),
            child: Column(children: [
              RadioListTile<String>(contentPadding: EdgeInsets.zero, value: 'cli', title: Text('In its CLI${a.live ? '' : ' (started for it)'}: you can talk to it')),
              RadioListTile<String>(contentPadding: EdgeInsets.zero, value: 'background', enabled: clis.isNotEmpty, title: const Text('In the background (one run, no terminal)')),
            ]),
          ),
        ],
        if (mode == 'background') drop('Agent CLI for the background run', cli, [for (final c in clis) (c, c)], (v) => cli = v),
        drop('Server', server, [('', 'None yet: the agent leaves a placeholder'), for (final s in servers) (str(s['id']), '${s['name']} (${str(s['username']).isNotEmpty ? '${s['username']}@' : ''}${s['host']})')], (v) => server = v),
        field('Target folder on the server', target, hint: '/var/www/my-app (empty: the agent picks one)'),
        drop('Deploy method', method, methods, (v) => method = v),
        drop('Trigger', trigger, triggers, (v) => trigger = v),
        if (trigger == 'schedule') ...[
          field('Cron expression', cron, hint: '0 2 * * *'),
          if (cronPresets.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(bottom: 12),
              child: Wrap(spacing: 6, runSpacing: 6, children: [
                for (final p in cronPresets) ActionChip(label: Text(p.$2), onPressed: () => set(() => cron.text = p.$1)),
              ]),
            ),
        ],
        if (trigger == 'commit' || method == 'git') field('Branch', branch, hint: 'main'),
        drop('After the deploy, restart', restart, restarts, (v) => restart = v),
        if (restart != 'none') field('Its name', restartName, hint: 'my-app'),
        field('Health check URL (optional)', health, hint: 'https://example.com/health'),
        CheckboxListTile(contentPadding: EdgeInsets.zero, controlAffinity: ListTileControlAffinity.leading, value: notify, onChanged: (v) => set(() => notify = v == true), title: const Text('Notify me when it is published (or failed)')),
        CheckboxListTile(contentPadding: EdgeInsets.zero, controlAffinity: ListTileControlAffinity.leading, value: rollback, onChanged: (v) => set(() => rollback = v == true), title: const Text('Roll back when the deploy fails')),
        const Gap(8),
        OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
          TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
          FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Ask the agent')),
        ]),
      ]);
    }),
  );
  final answers = {
    'mode': onlyBg ? 'background' : mode,
    'cli': cli,
    'server': server,
    'target': target.text.trim(),
    'method': method,
    'trigger': trigger,
    'cron': cron.text.trim(),
    'branch': branch.text.trim(),
    'restart': restart,
    'restartName': restartName.text.trim(),
    'healthUrl': health.text.trim(),
    'notify': notify,
    'rollback': rollback,
  };
  // (the controllers are left to the garbage collector: the sheet may still be closing)
  if (go != true || !context.mounted) return;
  final res = await run(context, () => apiOf(context).post('/api/publish/agent/${enc(a.id)}/ask', {'answers': answers, 'edit': linked != null && edit}));
  if (res == null || !context.mounted) return;
  final r = asMap(res);
  toast(context, r['mode'] == 'background' ? '${r['cli']} writes the flow in the background: review it in Publish' : 'Asked ${a.name} in its CLI: review the flow in Publish once ${r['file']} is written');
}
