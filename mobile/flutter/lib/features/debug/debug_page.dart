// Debug: a debugger on the server speaking the Debug Adapter Protocol (gdb, lldb-dap, debugpy, delve, js-debug)
// with VS Code's launch configurations (.vscode/launch.json), the breakpoints and watches of each project, threads,
// call stack, variables, a console with evaluation, the terminal of the program, and a log viewer — the web UI's
// Debug menu (web/js/debug.js; API /api/debug/*, src/server/pages_dev/debug.rs).
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import '../code/dev_common.dart';
import '../code/remember_tab.dart';
import 'debug_logs.dart';
import 'debug_state.dart';
import 'debug_views.dart';

class DebugPage extends StatefulWidget {
  const DebugPage({super.key});
  @override
  State<DebugPage> createState() => _DebugPageState();
}

class _DebugPageState extends State<DebugPage> {
  DebugState? _st;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_st == null) {
      _st = DebugState(apiOf(context))..isVisible = () => mounted && TickerMode.valuesOf(context).enabled;
      _st!.loadProjects();
      _st!.startPolling();
    }
  }

  @override
  void dispose() {
    _st?.dispose();
    super.dispose();
  }

  DebugState get st => _st!;

  Future<void> _chooseProject() async {
    if (st.projects == null) await st.loadProjects();
    if (!mounted) return;
    final f = await pickProject(context, projects: st.projects?.list ?? const [], current: st.folder);
    if (f == null || !mounted) return;
    await run(context, () => st.setFolder(f));
  }

  Future<void> _start() async {
    if (st.config == null) return toast(context, 'No launch configuration: make one with Configurations › New configuration.');
    final pick = await st.start();
    if (!pick || !mounted) return;
    final pid = await _pickProcess();
    if (pid != null && mounted) await st.start({'pid': pid});
  }

  Future<int?> _pickProcess() async {
    final list = await run(context, () => st.api.get('/api/debug/processes'));
    if (list == null || !mounted) return null;
    final procs = asList(list).map(asMap).toList();
    return Navigator.of(context).push<int>(MaterialPageRoute(fullscreenDialog: true, builder: (_) => _ProcessPicker(procs: procs)));
  }

  Future<void> _attach() async {
    final pid = await _pickProcess();
    if (pid == null || !mounted) return;
    const adapters = ['cppdbg', 'lldb', 'go', 'debugpy', 'node'];
    final i = await chooseOne(context, title: 'Attach with', options: const ['gdb', 'lldb', 'delve', 'debugpy', 'Node']);
    if (i == null || !mounted) return;
    await run(context, () => st.attach(pid, adapters[i]));
  }

  Future<void> _newConfig() async {
    final p = st.proj;
    if (p == null) return toast(context, 'Choose a project first.');
    final options = <(String, dynamic)>[
      for (final c in asList(p['suggested'])) ('Suggested: ${asMap(c)['name']}', c),
      for (final t in asList(p['templates'])) (str(asMap(t)['label']), asMap(t)['config']),
    ];
    if (options.isEmpty) return toast(context, 'No template.');
    final i = await chooseOne(context, title: 'New configuration: start from', options: options.map((o) => o.$1).toList());
    if (i == null || !mounted) return;
    final initial = const JsonEncoder.withIndent('  ').convert(options[i].$2 ?? {});
    String? name;
    final r = await editText(
      context,
      title: 'New configuration',
      initial: initial,
      note: r'The configuration (JSON; ${workspaceFolder}, ${file}… are filled in). It is added to launch.json.',
      saveLabel: 'Add',
      onSave: (text) async {
        dynamic cfg;
        try {
          cfg = jsonDecode(text);
        } catch (e) {
          throw 'Not JSON: $e';
        }
        if (cfg is! Map) throw 'A configuration is a JSON object.';
        await st.api.put('/api/debug/launch', {'folder': st.folder, 'config': cfg, 'index': null});
        name = str(cfg['name']);
      },
    );
    if (r != null && mounted) {
      await st.loadProject();
      if (mounted) toast(context, 'Added ${name ?? ''}');
    }
  }

  Future<void> _editLaunch() async {
    final l = await run(context, () => st.api.get('/api/debug/launch', query: {'folder': st.folder}));
    if (l == null || !mounted) return;
    final m = asMap(l);
    final text = str(m['text']).isEmpty ? '{\n  "version": "0.2.0",\n  "configurations": []\n}\n' : str(m['text']);
    final r = await editText(
      context,
      title: 'launch.json',
      initial: text,
      note: '${m['path']} (comments and trailing commas are fine)',
      onSave: (t) => st.api.put('/api/debug/launch', {'folder': st.folder, 'text': t}),
    );
    if (r != null) await st.loadProject();
  }

  void _adapters() {
    final list = asList(st.proj?['adapters']).map(asMap).toList();
    showModalBottomSheet(
      context: context,
      useSafeArea: true,
      showDragHandle: true,
      isScrollControlled: true,
      builder: (ctx) {
        final nx = Nx.of(ctx);
        return ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.8),
          child: ListView(shrinkWrap: true, children: [
            Padding(padding: const EdgeInsets.fromLTRB(20, 0, 20, 8), child: Text('Debuggers on the server', style: Theme.of(ctx).textTheme.titleMedium)),
            if (list.isEmpty) const ListTile(title: Text('Choose a project first.')),
            for (final a in list)
              ListTile(
                leading: Icon(a['ok'] == true ? Icons.check_circle : Icons.radio_button_unchecked, color: a['ok'] == true ? nx.good : nx.muted),
                title: Text(str(a['label'])),
                subtitle: Text(str(a['detail']), style: TextStyle(color: nx.muted, fontSize: 12)),
              ),
          ]),
        );
      },
    );
  }

  void _configMenu() {
    showActions(context, title: 'Configurations', actions: [
      PageAction(Icons.add, 'New configuration…', _newConfig),
      PageAction(Icons.edit_note, 'Edit launch.json…', _editLaunch),
      PageAction(Icons.link, 'Attach to a process…', _attach),
      PageAction(Icons.refresh, 'Reload launch.json', st.loadProject),
      PageAction(Icons.bug_report_outlined, 'Debuggers on the server…', _adapters),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: st,
      builder: (context, _) => NxPage(
        title: 'Debug',
        subtitle: st.folder.isEmpty ? 'No project' : st.folderLabel,
        actions: [
          PageAction(Icons.folder_open, 'Project', _chooseProject, primary: true),
          PageAction(Icons.tune, 'Configurations', _configMenu),
          if (st.folder.isNotEmpty) PageAction(Icons.drive_folder_upload_outlined, 'Show the project in Files', () => Shell.open(context, 'files', target: st.folder)),
        ],
        tabs: const [
          Tab(text: 'Source'),
          Tab(text: 'Variables'),
          Tab(text: 'Watch'),
          Tab(text: 'Stack'),
          Tab(text: 'Breakpoints'),
          Tab(text: 'Console'),
          Tab(text: 'Terminal'),
          Tab(text: 'Logs'),
        ],
        body: _TabFollower(
          state: st,
          child: RememberTab(
            prefKey: 'debug.tab',
            child: Column(children: [
            _ControlBar(state: st, onStart: _start, onConfigs: _configMenu),
            if (st.hint.isNotEmpty)
              Material(
                color: Nx.of(context).warn.withValues(alpha: 0.12),
                child: InkWell(
                  onTap: () => showTextSheet(context, title: 'Debug', text: st.hint),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
                    child: Row(children: [
                      Icon(Icons.warning_amber, size: 18, color: Nx.of(context).warn),
                      const Gap.h(8),
                      Expanded(child: Text(st.hint, maxLines: 3, overflow: TextOverflow.ellipsis, style: TextStyle(color: Nx.of(context).warn, fontSize: 12.5))),
                    ]),
                  ),
                ),
              ),
            const Divider(height: 1),
            Expanded(
              child: TabBarView(
                physics: const NeverScrollableScrollPhysics(),
                children: [
                  DebugSourceTab(state: st),
                  DebugVariablesTab(state: st),
                  DebugWatchTab(state: st),
                  DebugStackTab(state: st),
                  DebugBreakpointsTab(state: st),
                  DebugConsoleTab(state: st),
                  const DevTerminal(termKey: 'debug', idleText: 'A program the debugger runs in a terminal shows here.'),
                  DebugLogsTab(api: st.api),
                ],
              ),
            ),
          ]),
          ),
        ),
      ),
    );
  }
}

/// The configuration, Start, the step controls and the session's status.
class _ControlBar extends StatelessWidget {
  const _ControlBar({required this.state, required this.onStart, required this.onConfigs});
  final DebugState state;
  final VoidCallback onStart, onConfigs;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final st = state;
    final s = st.sess;
    final stopped = st.stopped;
    final names = st.configs.map((c) => '${asMap(c)['name']}${st.suggested ? ' (suggested)' : ''}').toList();
    Widget ctl(IconData icon, String tip, String cmd, bool enabled, {Color? color}) => IconButton(
          icon: Icon(icon, color: enabled ? color : null),
          tooltip: tip,
          onPressed: enabled ? () => run(context, () => st.control(cmd)) : null,
        );
    final controls = [
      ctl(Icons.play_arrow, 'Continue', 'continue', s != null && stopped, color: nx.good),
      ctl(Icons.pause, 'Pause', 'pause', s != null && st.state == 'running'),
      ctl(Icons.redo, 'Step over', 'next', s != null && stopped),
      ctl(Icons.south_east, 'Step into', 'stepIn', s != null && stopped),
      ctl(Icons.north_west, 'Step out', 'stepOut', s != null && stopped),
      ctl(Icons.restart_alt, 'Restart', 'restart', s != null && st.state != 'starting'),
      ctl(Icons.stop, 'Stop', 'stop', s != null, color: nx.bad),
    ];
    final status = Text(
      s == null ? 'Not running' : str(s['status']),
      overflow: TextOverflow.ellipsis,
      style: TextStyle(fontSize: 12.5, color: stopped ? nx.warn : (s != null ? nx.good : nx.muted)),
    );
    final cfg = Expanded(
      child: InkWell(
        borderRadius: BorderRadius.circular(10),
        onTap: () async {
          if (names.isEmpty) return onConfigs();
          final i = await chooseOne(context, title: 'Launch configuration', options: names, selected: st.configIndex);
          if (i != null) st.selectConfig(i);
        },
        child: InputDecorator(
          decoration: const InputDecoration(labelText: 'Configuration', suffixIcon: Icon(Icons.arrow_drop_down)),
          child: Text(names.isEmpty ? 'No configuration: Configurations › New' : names[st.configIndex.clamp(0, names.length - 1)], overflow: TextOverflow.ellipsis),
        ),
      ),
    );
    final start = FilledButton.icon(onPressed: s == null ? onStart : null, icon: const Icon(Icons.play_arrow, size: 18), label: const Text('Start'));
    return Material(
      color: nx.surface,
      child: Padding(
        padding: EdgeInsets.fromLTRB(pagePadding(context), 8, pagePadding(context), 2),
        child: LayoutBuilder(builder: (context, c) {
          if (c.maxWidth >= 840) {
            return Row(children: [
              cfg,
              const Gap.h(8),
              start,
              const Gap.h(8),
              ...controls,
              const Gap.h(8),
              Flexible(child: status),
            ]);
          }
          return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [cfg, const Gap.h(8), start]),
            Row(children: [
              Expanded(child: SingleChildScrollView(scrollDirection: Axis.horizontal, child: Row(children: controls))),
            ]),
            Padding(padding: const EdgeInsets.only(left: 4, bottom: 4), child: status),
          ]);
        }),
      ),
    );
  }
}

class _ProcessPicker extends StatefulWidget {
  const _ProcessPicker({required this.procs});
  final List<Map<String, dynamic>> procs;
  @override
  State<_ProcessPicker> createState() => _ProcessPickerState();
}

class _ProcessPickerState extends State<_ProcessPicker> {
  String _q = '';
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final q = _q.toLowerCase();
    final list = widget.procs.where((p) => q.isEmpty || '${p['pid']} ${p['cmd']}'.toLowerCase().contains(q)).toList();
    return Scaffold(
      appBar: AppBar(title: const Text('Attach to a process')),
      body: SafeArea(
        top: false,
        child: Column(children: [
          Padding(padding: const EdgeInsets.all(12), child: SearchField(hint: 'Filter', onChanged: (v) => setState(() => _q = v))),
          Expanded(
            child: ListView.builder(
              itemCount: list.length,
              itemBuilder: (_, i) => ListTile(
                leading: Text('${list[i]['pid']}', style: TextStyle(fontFamily: mono, color: nx.accent2)),
                title: Text(str(list[i]['cmd']), maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontFamily: mono, fontSize: 12.5)),
                onTap: () => Navigator.pop(context, intOf(list[i]['pid'])),
              ),
            ),
          ),
        ]),
      ),
    );
  }
}

/// Moves to the tab the state asks for.
class _TabFollower extends StatefulWidget {
  const _TabFollower({required this.state, required this.child});
  final DebugState state;
  final Widget child;
  @override
  State<_TabFollower> createState() => _TabFollowerState();
}

class _TabFollowerState extends State<_TabFollower> {
  @override
  void initState() {
    super.initState();
    widget.state.showTab.addListener(_follow);
  }

  @override
  void dispose() {
    widget.state.showTab.removeListener(_follow);
    super.dispose();
  }

  void _follow() {
    final i = widget.state.showTab.value;
    if (i == null || !mounted) return;
    widget.state.showTab.value = null;
    DefaultTabController.maybeOf(context)?.animateTo(i);
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
