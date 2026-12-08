// Settings > Projects (web/js/projects.js, src/server/api_sync.rs): the projects folders of the server. Every agent's
// folder lives in one of them, by name; the desktop app sends and gets a project's files with the same names. A new
// path moves the folder's projects there, with their agents (stopped first).
//   GET  /api/projects-folders → {folders: [{name, path, exists, agents}]}
//   POST /api/projects-folders/plan {folders: {name: path}} → {moves: [{name, from, to, exists}], created, removed,
//        agents: [{id, name, running}]}
//   POST /api/projects-folders {folders} → {moved, agents, stopped, error?, folders}
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'common.dart';

class _Row {
  _Row(this.name, this.path, {this.agents = 0, this.exists = true, this.saved = false});
  final TextEditingController name;
  final TextEditingController path;
  final int agents;
  final bool exists, saved;
  void dispose() {
    name.dispose();
    path.dispose();
  }
}

class ProjectsTab extends StatefulWidget {
  const ProjectsTab({super.key});
  @override
  State<ProjectsTab> createState() => _ProjectsTabState();
}

class _ProjectsTabState extends State<ProjectsTab> with AutomaticKeepAliveClientMixin {
  // (the tab keeps its state while another tab is shown)
  @override
  bool get wantKeepAlive => true;

  final List<_Row> _rows = [];
  bool _loading = true;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => _load());
  }

  @override
  void dispose() {
    for (final r in _rows) {
      r.dispose();
    }
    super.dispose();
  }

  Future<void> _load() async {
    setState(() => _error = null);
    try {
      final v = asMap(await apiOf(context).get('/api/projects-folders'));
      final folders = asList(v['folders']).whereType<Map>().toList();
      for (final r in _rows) {
        r.dispose();
      }
      _rows.clear();
      if (folders.isEmpty) {
        _rows.add(_Row(TextEditingController(text: 'projects'), TextEditingController(text: '/srv/neximus/projects'), exists: false));
      }
      for (final f in folders) {
        _rows.add(_Row(TextEditingController(text: '${f['name'] ?? ''}'), TextEditingController(text: '${f['path'] ?? ''}'),
            agents: (f['agents'] as num?)?.toInt() ?? 0, exists: f['exists'] != false, saved: true));
      }
    } catch (e) {
      _error = '$e';
    }
    if (mounted) setState(() => _loading = false);
  }

  Map<String, String> _wanted() {
    final folders = <String, String>{};
    for (final r in _rows) {
      final name = r.name.text.trim();
      final path = r.path.text.trim();
      if (name.isEmpty && path.isEmpty) continue;
      if (folders.containsKey(name)) throw 'The name "$name" is there twice.';
      folders[name] = path;
    }
    return folders;
  }

  Future<void> _apply() async {
    setState(() => _error = null);
    final api = apiOf(context);
    Map<String, String> folders;
    try {
      folders = _wanted();
    } catch (e) {
      setState(() => _error = '$e');
      return;
    }
    Map<String, dynamic> plan;
    try {
      plan = asMap(await api.post('/api/projects-folders/plan', {'folders': folders}));
    } catch (e) {
      setState(() => _error = '$e');
      return;
    }
    if (!mounted) return;
    final go = await showDialog<bool>(context: context, builder: (ctx) => _PlanDialog(plan: plan));
    if (go != true || !mounted) return;
    setState(() => _busy = true);
    try {
      final done = asMap(await api.post('/api/projects-folders', {'folders': folders}));
      final moved = asList(done['moved']).map((e) => '$e').toList();
      if (!mounted) return;
      if ((done['error'] ?? '').toString().isNotEmpty) {
        setState(() => _error = '${done['error']}${moved.isNotEmpty ? ' (moved before it: ${moved.join(', ')})' : ''}');
      } else {
        final n = (done['agents'] as num?)?.toInt() ?? 0;
        toast(context, moved.isNotEmpty ? 'Moved: ${moved.join(', ')}${n > 0 ? ' (${plural(n, 'agent')})' : ''}' : 'Projects folders saved');
      }
      await _load();
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    if (_loading) return const LoadingView();
    final nx = Nx.of(context);
    return RefreshIndicator(
      onRefresh: _load,
      child: SettingsList(children: [
        Section(title: 'Projects folders', children: [
          const Hint('Every agent\'s folder lives in one of these folders on the server, by name. The desktop app sends and gets a project\'s files with the same names: work/shop there is work/shop here. A new path moves the folder\'s projects there, with their agents (stopped first).'),
          for (final r in _rows) _rowView(context, r, nx),
          if (_error != null) Notice(_error!),
          Buttons([
            OutlinedButton.icon(
              onPressed: _busy ? null : () => setState(() => _rows.add(_Row(TextEditingController(), TextEditingController(), exists: false))),
              icon: const Icon(Icons.add),
              label: const Text('Add a folder'),
            ),
            FilledButton.icon(
              onPressed: _busy ? null : _apply,
              icon: _busy ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.check),
              label: Text(_busy ? 'Applying…' : 'Apply folders…'),
            ),
          ]),
        ]),
      ]),
    );
  }

  Widget _rowView(BuildContext context, _Row r, Nx nx) {
    final note = r.saved && !r.exists
        ? const StatusChip('new')
        : r.agents > 0
            ? StatusChip(plural(r.agents, 'agent'))
            : null;
    final del = IconButton(
      tooltip: r.agents > 0 ? 'Agents are in it: give it another path to move them instead' : 'Remove this projects folder (its files stay)',
      icon: const Icon(Icons.close),
      onPressed: r.agents > 0 || _busy
          ? null
          : () => setState(() {
                _rows.remove(r);
                r.dispose();
              }),
    );
    final name = TextField(controller: r.name, maxLength: 40, autocorrect: false, decoration: const InputDecoration(labelText: 'Name', counterText: ''));
    final path = TextField(controller: r.path, autocorrect: false, style: const TextStyle(fontFamily: mono, fontSize: 13), decoration: const InputDecoration(labelText: 'Path on the server', hintText: '/srv/neximus/projects'));
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 6),
      child: Responsive(builder: (context, bp, c) {
        if (c.maxWidth < 520) {
          return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [Expanded(child: name), if (note != null) Padding(padding: const EdgeInsets.only(left: 8), child: note), del]),
            const Gap(6),
            path,
          ]);
        }
        return Row(children: [
          SizedBox(width: 150, child: name),
          const SizedBox(width: 8),
          Expanded(child: path),
          if (note != null) Padding(padding: const EdgeInsets.only(left: 8), child: note),
          del,
        ]);
      }),
    );
  }
}

/// What the change does, for the confirmation (as projects.js describe()).
class _PlanDialog extends StatelessWidget {
  const _PlanDialog({required this.plan});
  final Map<String, dynamic> plan;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final items = <String>[];
    for (final m in asList(plan['moves']).whereType<Map>()) {
      items.add(m['exists'] == true
          ? '${m['name']}: its projects move from ${m['from']} to ${m['to']}'
          : '${m['name']}: now ${m['to']} (${m['from']} does not exist: nothing to move)');
    }
    for (final p in asList(plan['created'])) {
      items.add('New folder $p');
    }
    for (final n in asList(plan['removed'])) {
      items.add('$n is removed from the list (its files stay)');
    }
    final agents = asList(plan['agents']).whereType<Map>().toList();
    final running = agents.where((a) => a['running'] == true).toList();
    final anyMove = asList(plan['moves']).whereType<Map>().any((m) => m['exists'] == true);
    return AlertDialog(
      title: const Text('Change the projects folders'),
      content: SingleChildScrollView(
        child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
          if (items.isEmpty) const Text('Only the names change.'),
          for (final i in items) Padding(padding: const EdgeInsets.only(bottom: 4), child: Text('• $i')),
          if (agents.isNotEmpty) ...[
            const Gap(8),
            Text('${plural(agents.length, 'agent')} move with ${agents.length == 1 ? 'its' : 'their'} folder: ${agents.map((a) => a['name']).join(', ')}.'),
          ],
          if (running.isNotEmpty) ...[
            const Gap(8),
            Text('Stopped first (they run now): ${running.map((a) => a['name']).join(', ')}. Start them again afterwards.', style: TextStyle(color: nx.warn)),
          ],
          if (anyMove) ...[
            const Gap(8),
            Text('On another disk the files are copied, which takes a while for big projects. On the desktop, change the server folder of the same name in Settings > Sync > Workspace files.',
                style: TextStyle(color: nx.text2, fontSize: 13)),
          ],
        ]),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context, false), child: const Text('Cancel')),
        FilledButton(onPressed: () => Navigator.pop(context, true), child: const Text('Apply')),
      ],
    );
  }
}
