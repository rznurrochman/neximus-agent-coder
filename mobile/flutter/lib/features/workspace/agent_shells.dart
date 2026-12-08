// The Terminals tab of an agent (web/js/ws-extra.js shellsPane): shell tabs in the agent's folder besides its CLI.
// They keep running when the page closes. GET/POST /api/agents/:id/shells, PUT/DELETE .../shells/:key, the terminal
// on /ws/shell?id=KEY.
import 'package:flutter/material.dart';

import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'ws_data.dart';

class AgentShellsTab extends StatefulWidget {
  const AgentShellsTab({super.key, required this.id});
  final String id;

  /// a shell to show when the tab opens (made from elsewhere: "New terminal", a file's "Terminal here")
  static final Map<String, String> focus = {};

  @override
  State<AgentShellsTab> createState() => _AgentShellsTabState();
}

class _AgentShellsTabState extends State<AgentShellsTab> {
  List<Json>? _tabs;
  Object? _error;
  String? _active;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load({String? focus}) async {
    try {
      final l = asList(await apiOf(context).get('/api/agents/${enc(widget.id)}/shells'));
      if (!mounted) return;
      final want = focus ?? AgentShellsTab.focus.remove(widget.id) ?? _active;
      setState(() {
        _tabs = l;
        _error = null;
        _active = l.any((t) => str(t['id']) == want) ? want : (l.isEmpty ? null : str(l.first['id']));
      });
    } catch (e) {
      if (mounted) setState(() => _error = e);
    }
  }

  Future<void> _new({bool inFolder = false}) async {
    var dir = '';
    if (inFolder) {
      final d = await prompt(context, 'New terminal', hint: 'a folder inside the agent\'s folder, e.g. src/server', ok: 'Open');
      if (d == null) return;
      dir = d.trim();
    }
    if (!mounted) return;
    final r = await run(context, () => apiOf(context).post('/api/agents/${enc(widget.id)}/shells', {'dir': dir}));
    if (r != null) _load(focus: str(asMap(r)['id']));
  }

  Future<void> _rename(Json t) async {
    final name = await prompt(context, 'Rename the terminal', initial: str(t['title']), ok: 'Rename');
    if (name == null || name.trim().isEmpty || !mounted) return;
    final r = await run(context, () => apiOf(context).put('/api/agents/${enc(widget.id)}/shells/${enc(str(t['id']))}', {'title': name.trim()}));
    if (r != null) _load();
  }

  Future<void> _close(Json t) async {
    if (t['live'] == true && !await confirm(context, 'Close ${t['title']}?', message: 'Its shell ends.', ok: 'Close', danger: true)) return;
    if (!mounted) return;
    await run(context, () => apiOf(context).delete('/api/agents/${enc(widget.id)}/shells/${enc(str(t['id']))}'));
    _load();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final tabs = _tabs;
    if (tabs == null && _error == null) return const LoadingView();
    if (tabs == null) return ErrorView(error: _error!, onRetry: _load);
    return Column(children: [
      Material(
        color: nx.panel2,
        child: SizedBox(
          height: 52,
          child: Row(children: [
            Expanded(
              child: ListView(scrollDirection: Axis.horizontal, padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 8), children: [
                for (final t in tabs)
                  Padding(
                    padding: const EdgeInsets.only(right: 6),
                    child: GestureDetector(
                      onLongPress: () => showActions(context, title: str(t['title']), actions: [
                        PageAction(Icons.edit_outlined, 'Rename', () => _rename(t)),
                        PageAction(Icons.close, 'Close (its shell ends)', () => _close(t), primary: true),
                      ]),
                      child: InputChip(
                        selected: str(t['id']) == _active,
                        avatar: Icon(Icons.terminal, size: 16, color: t['live'] == true ? nx.good : nx.muted),
                        label: Text('${t['title']}${t['live'] == true ? '' : ' (ended)'}', overflow: TextOverflow.ellipsis),
                        onPressed: () => setState(() => _active = str(t['id'])),
                        onDeleted: () => _close(t),
                        deleteButtonTooltipMessage: 'Close',
                      ),
                    ),
                  ),
              ]),
            ),
            IconButton(tooltip: 'New terminal in the agent\'s folder', icon: const Icon(Icons.add), onPressed: _new),
            IconButton(tooltip: 'New terminal in a folder…', icon: const Icon(Icons.create_new_folder_outlined), onPressed: () => _new(inFolder: true)),
            IconButton(tooltip: 'Refresh', icon: const Icon(Icons.refresh), onPressed: _load),
          ]),
        ),
      ),
      Expanded(
        child: _active == null
            ? EmptyState(
                icon: Icons.tab,
                title: 'No terminals yet',
                message: 'A shell in the agent\'s folder, besides its CLI; it keeps running when you close the app.',
                action: FilledButton.icon(onPressed: _new, icon: const Icon(Icons.add), label: const Text('Terminal')),
              )
            : ServerTerminal(
                key: ValueKey('shell-$_active'),
                path: '/ws/shell',
                query: {'id': _active!},
                autofocus: false,
                onExit: (_) => _load(),
              ),
      ),
    ]);
  }
}
