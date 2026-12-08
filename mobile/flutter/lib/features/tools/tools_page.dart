// Tools (web/js/tools.js, src/server/pages_access/tools.rs): for one project folder of the server, the ports that
// listen there and the processes behind them, the project's tasks (test / build…) run in a terminal with their
// history (/ws/tools/term?id=RUN), an HTTP client with saved requests and {{NAME}} values from .env, and the .env
// files with an encrypted vault.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import '../code/dev_common.dart';
import '../code/remember_tab.dart';
import '../quality/quality_common.dart';
import 'tools_env.dart';
import 'tools_http.dart';
import 'tools_tasks.dart';

/// What the tabs keep while the page is open: the folder, the HTTP form and its answer, the .env file shown.
class ToolsState {
  String folder = '';
  String envFile = '';
  final http = HttpModel();

  void reset(String f) {
    folder = f;
    envFile = '';
    http.reset();
  }
}

class ToolsPage extends StatefulWidget {
  const ToolsPage({super.key});

  @override
  State<ToolsPage> createState() => _ToolsPageState();
}

class _ToolsPageState extends State<ToolsPage> {
  final st = ToolsState();
  DevProjects? _projects;
  int _gen = 0;

  @override
  void initState() {
    super.initState();
    _loadProjects();
  }

  Future<void> _loadProjects() async {
    try {
      final p = await DevProjects.load(apiOf(context), '/api/tools/projects');
      if (!mounted) return;
      setState(() {
        _projects = p;
        if (st.folder.isEmpty || !p.list.any((x) => x.folder == st.folder)) {
          // the project open last time on this phone (when the server still lists it), else the server's
          final saved = Prefs.str('tools.folder') ?? '';
          st.reset(saved.isNotEmpty && p.list.any((x) => x.folder == saved)
              ? saved
              : (p.current.isNotEmpty ? p.current : (p.list.isNotEmpty ? p.list.first.folder : '')));
        }
      });
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _choose() async {
    final list = _projects?.list ?? const <DevProject>[];
    final f = await pickProject(context, projects: list, current: st.folder);
    if (f == null || !mounted) return;
    // a folder of the list is selected; one picked in the folder browser is also kept in the list
    final remember = !list.any((p) => p.folder == f);
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/tools/projects', {'folder': f, 'select': !remember}));
    if (r == null || !mounted) return;
    final m = asMap(r);
    setState(() {
      _projects = DevProjects(asList(m['projects']).map(DevProject.of).toList(), str(m['current']), str(m['home']));
      st.reset(str(m['current']).isEmpty ? f : str(m['current']));
      _gen++;
    });
    Prefs.setStr('tools.folder', st.folder);
  }

  @override
  Widget build(BuildContext context) {
    final label = st.folder.isEmpty ? '' : (_projects?.labelOf(st.folder) ?? st.folder);
    return NxPage(
      title: 'Tools',
      tabs: const [Tab(text: 'Ports'), Tab(text: 'Tasks'), Tab(text: 'HTTP'), Tab(text: '.env')],
      actions: [
        PageAction(Icons.refresh, 'Refresh', () {
          _loadProjects();
          setState(() => _gen++);
        }),
        PageAction(Icons.folder_open, 'Project', _choose),
        if (st.folder.isNotEmpty) PageAction(Icons.drive_folder_upload_outlined, 'Show the project in Files', () => Shell.open(context, 'files', target: st.folder)),
      ],
      body: RememberTab(
        prefKey: 'tools.tab',
        child: Column(children: [
        ProjectChip(label: label, onTap: _choose),
        const Divider(height: 1),
        Expanded(
          child: TabBarView(key: ValueKey('${st.folder}#$_gen'), children: [
            PortsTab(folder: st.folder),
            _needsFolder(() => TasksTab(folder: st.folder)),
            _needsFolder(() => HttpTab(st: st)),
            _needsFolder(() => EnvTab(st: st)),
          ]),
        ),
      ]),
      ),
    );
  }

  Widget _needsFolder(Widget Function() build) => st.folder.isEmpty
      ? EmptyState(
          icon: Icons.folder_open,
          title: 'Choose a project',
          message: 'Pick an agent\'s folder, or a folder of the server.',
          action: FilledButton(onPressed: _choose, child: const Text('Choose…')),
        )
      : build();
}

// ---------------------------------------------------------------- ports

class PortsTab extends StatefulWidget {
  const PortsTab({super.key, required this.folder});
  final String folder;
  @override
  State<PortsTab> createState() => _PortsTabState();
}

class _PortsTabState extends State<PortsTab> {
  Map<String, dynamic>? _data;
  Object? _error;
  String _filter = '';
  bool _mine = false, _udp = false;
  VisibleTimer? _timer;

  @override
  void initState() {
    super.initState();
    _load();
    // every 10 s while shown (the desktop view's timer)
    _timer = VisibleTimer(this, const Duration(seconds: 10), _load);
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final r = asMap(await apiOf(context).get('/api/tools/ports', query: {'folder': widget.folder}));
      if (mounted) {
        setState(() {
          _data = r;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  Future<void> _process(int pid) async {
    final api = apiOf(context);
    final p0 = await run(context, () => api.get('/api/tools/process/$pid'));
    if (p0 == null || !mounted) return;
    final p = asMap(p0);
    final text = 'Program   ${p['name']}\nPID       ${p['pid']}   (parent ${p['ppid']})\nUser      ${p['user']}\nFolder    ${p['cwd']}\nBinary    ${p['exe']}\n'
        'Listens   ${asList(p['listens']).join(', ')}\n\nCommand line\n${p['cmdline']}\n\nProcess tree (parents, ▶ this one, children)\n${p['tree']}';
    await showTextSheet(context, title: '${p['name']} · pid ${p['pid']}', text: text);
  }

  Future<void> _stop(int pid, String name, int port) async {
    if (!await confirm(context, 'Stop process', message: 'Send SIGTERM to $name (pid $pid), which listens on port $port?', ok: 'Stop', danger: true)) return;
    if (!mounted) return;
    final api = apiOf(context);
    try {
      final r = asMap(await api.post('/api/tools/process/$pid/signal', {'signal': 'TERM'}));
      if (r['alive'] == true) {
        await Future<void>.delayed(const Duration(milliseconds: 1500));
        if (!mounted) return;
        if (await confirm(context, 'Still running', message: '$name (pid $pid) is still running after SIGTERM. Kill it with SIGKILL? It cannot clean up.', ok: 'Kill', danger: true)) {
          await api.post('/api/tools/process/$pid/signal', {'signal': 'KILL'});
          if (mounted) toast(context, 'SIGKILL sent to $name');
        }
      } else if (mounted) {
        toast(context, '$name stopped');
      }
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
    unawaited(_load());
  }

  Widget _card(Map<String, dynamic> l) {
    final nx = Nx.of(context);
    final p = l['process'] is Map ? asMap(l['process']) : null;
    final own = p != null && p['pid'] == _data?['self'];
    final inProject = l['inProject'] == true;
    final url = str(l['url']);
    return Card(
      shape: inProject ? RoundedRectangleBorder(borderRadius: BorderRadius.circular(12), side: BorderSide(color: nx.accent)) : null,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(14, 10, 10, 6),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
            Text(':${l['port']}', style: const TextStyle(fontFamily: mono, fontSize: 16, fontWeight: FontWeight.w700)),
            Pill(str(l['proto']).toUpperCase(), color: nx.accent2),
            Text(str(l['addr']), style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.muted)),
            if (inProject) Pill('this project', color: nx.good, icon: Icons.circle),
          ]),
          const SizedBox(height: 4),
          Text(p != null ? '${p['name']} · pid ${p['pid']} · ${l['user']}' : 'process hidden · ${l['user']}', style: TextStyle(color: nx.text2, fontSize: 13)),
          const SizedBox(height: 2),
          Text(p != null ? str(p['cmdline']) : 'Another user\'s process: /proc does not show who holds it.',
              style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.text), maxLines: 3, overflow: TextOverflow.ellipsis),
          if (p != null && str(p['cwd']).isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Row(children: [
                Icon(Icons.folder_outlined, size: 14, color: nx.muted),
                const SizedBox(width: 4),
                Expanded(child: Text(str(p['cwd']), style: TextStyle(color: nx.muted, fontSize: 12), overflow: TextOverflow.ellipsis)),
              ]),
            ),
          Wrap(spacing: 4, children: [
            if (l['tcp'] == true) TextButton.icon(icon: const Icon(Icons.open_in_new, size: 18), label: const Text('Open'), onPressed: () => openLink(context, url)),
            if (l['tcp'] == true) TextButton(onPressed: () => copyText(context, url), child: const Text('Copy URL')),
            if (p != null) TextButton(onPressed: () => _process(intOf(p['pid'])), child: const Text('Process')),
            if (p != null && !own)
              TextButton(
                style: TextButton.styleFrom(foregroundColor: nx.bad),
                onPressed: () => _stop(intOf(p['pid']), str(p['name']), intOf(l['port'])),
                child: const Text('Stop'),
              ),
          ]),
        ]),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    if (_data == null) return _error != null ? ErrorView(error: _error!, onRetry: _load) : const LoadingView();
    final q = _filter.toLowerCase();
    final rows = asList(_data!['ports']).map(asMap).where((l) {
      if (!_udp && l['tcp'] != true) return false;
      if (_mine && l['inProject'] != true) return false;
      if (q.isEmpty) return true;
      final p = asMap(l['process']);
      return '${l['port']} ${l['addr']} ${p['name'] ?? ''} ${p['cmdline'] ?? ''} ${p['cwd'] ?? ''}'.toLowerCase().contains(q);
    }).toList();
    return RefreshIndicator(
      onRefresh: _load,
      child: CustomScrollView(slivers: [
        SliverToBoxAdapter(
          child: Padding(padding: const EdgeInsets.fromLTRB(12, 10, 12, 4), child: SearchField(hint: 'Filter: port, program, folder…', onChanged: (v) => setState(() => _filter = v))),
        ),
        SliverToBoxAdapter(
          child: ActionStrip(children: [
            FilterChip(label: const Text('Only this project'), selected: _mine, onSelected: widget.folder.isEmpty ? null : (v) => setState(() => _mine = v)),
            FilterChip(label: const Text('UDP'), selected: _udp, onSelected: (v) => setState(() => _udp = v)),
            Text('${rows.length} shown · ${intOf(_data!['inProject'])} in this project', style: TextStyle(color: Nx.of(context).muted, fontSize: 12.5)),
          ]),
        ),
        if (_error != null) SliverToBoxAdapter(child: Note('$_error', error: true)),
        if (rows.isEmpty)
          SliverToBoxAdapter(
            child: Note(_mine ? 'Nothing of this project listens on a port. Start its dev server (Tasks tab) and it shows here.' : 'No listening port matches.', padding: const EdgeInsets.all(16)),
          ),
        SliverList.builder(itemCount: rows.length, itemBuilder: (_, i) => _card(rows[i])),
        const SliverToBoxAdapter(child: SizedBox(height: 24)),
      ]),
    );
  }
}
