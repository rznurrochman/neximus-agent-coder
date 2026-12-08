// One agent's page (web: the agent window): its CLI (terminal + a prompt box), files, git, review, todos, notes,
// shell terminals, history and details, with start / stop and every action in the app bar. On a phone it is a
// pushed page; on a tablet it fills the right pane of the Workspace.
import 'package:flutter/material.dart';

import '../../core/native.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'agent_cli.dart';
import 'agent_files.dart';
import 'agent_form.dart';
import 'agent_git.dart';
import 'agent_history.dart';
import 'agent_info.dart';
import 'agent_notes.dart';
import 'agent_review.dart';
import 'agent_shells.dart';
import 'agent_todos.dart';
import 'workspace_page.dart' show agentActions;
import 'ws_data.dart';
import 'ws_extra.dart';

const agentTabs = ['cli', 'files', 'git', 'review', 'todo', 'notes', 'shells', 'history', 'info'];

class AgentPage extends StatefulWidget {
  const AgentPage({super.key, required this.id, this.initialTab = 'cli', this.embedded = false, this.onClosed});
  final String id;
  final String initialTab;
  /// in the Workspace's right pane (no back button; a close button instead)
  final bool embedded;
  final VoidCallback? onClosed;

  @override
  State<AgentPage> createState() => _AgentPageState();
}

class _AgentPageState extends State<AgentPage> with SingleTickerProviderStateMixin {
  final ws = Ws.instance;
  late final TabController _tabs = TabController(length: agentTabs.length, vsync: this, initialIndex: agentTabs.indexOf(widget.initialTab).clamp(0, agentTabs.length - 1));
  final _cli = GlobalKey<AgentCliTabState>();

  @override
  void initState() {
    super.initState();
    ws.ensure();
  }

  @override
  void dispose() {
    _tabs.dispose();
    super.dispose();
  }

  void _goTab(String tab) => _tabs.animateTo(agentTabs.indexOf(tab).clamp(0, agentTabs.length - 1));

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: ws,
      builder: (context, _) {
        final a = ws.agent(widget.id);
        if (a == null) {
          return Scaffold(
            appBar: AppBar(automaticallyImplyLeading: !widget.embedded),
            body: EmptyState(
              icon: Icons.smart_toy_outlined,
              title: ws.agentsLoaded ? 'This agent does not exist any more' : 'Loading…',
              action: widget.embedded || !ws.agentsLoaded ? null : TextButton(onPressed: () => Navigator.maybePop(context), child: const Text('Back')),
            ),
          );
        }
        // (the app icon's "last agent" shortcut; sent only when it changes)
        Native.setLastAgent(a.id, a.name.isEmpty ? a.id : a.name);
        final nx = Nx.of(context);
        final mc = moodColor(context, a.mood);
        final busy = ws.pending.contains(a.id) || a.state == 'stopping';
        final todos = ws.openTodos(a.id);
        final notes = ws.notesOf(a.id).length;
        final narrow = MediaQuery.sizeOf(context).width < 400;
        return Scaffold(
          appBar: AppBar(
            automaticallyImplyLeading: !widget.embedded,
            titleSpacing: widget.embedded ? 16 : 0,
            title: Row(children: [
              AgentAvatar(a, size: 32),
              const SizedBox(width: 10),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
                  Text(a.name, overflow: TextOverflow.ellipsis),
                  Text('${ws.typeLabel(a)} · ${a.statusLabel}', overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 12, color: mc, fontFamily: 'Inter')),
                ]),
              ),
            ]),
            actions: [
              if (busy)
                const Padding(padding: EdgeInsets.all(14), child: SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)))
              else if (narrow)
                IconButton(
                  tooltip: a.live ? 'Stop' : 'Start',
                  icon: Icon(a.live ? Icons.stop_circle_outlined : Icons.play_circle_outline, color: a.live ? nx.bad : nx.good),
                  onPressed: () => setRunning(context, a, !a.live),
                )
              else
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 4),
                  child: a.live
                      ? OutlinedButton.icon(
                          style: OutlinedButton.styleFrom(foregroundColor: nx.bad),
                          onPressed: () => setRunning(context, a, false),
                          icon: const Icon(Icons.stop, size: 18),
                          label: const Text('Stop'),
                        )
                      : FilledButton.icon(
                          onPressed: () => setRunning(context, a, true),
                          icon: const Icon(Icons.play_arrow, size: 18),
                          label: Text(a.type == 'none' ? 'Start with…' : 'Start'),
                        ),
                ),
              PopupMenuButton<String>(
                tooltip: 'More',
                onSelected: (v) => _menu(v, a),
                itemBuilder: (_) => [
                  if (a.live) const PopupMenuItem(value: 'restart', child: ListTile(leading: Icon(Icons.restart_alt), title: Text('Restart'), dense: true)),
                  const PopupMenuItem(value: 'note', child: ListTile(leading: Icon(Icons.note_add_outlined), title: Text('Save output to a note'), dense: true)),
                  const PopupMenuItem(value: 'shell', child: ListTile(leading: Icon(Icons.tab), title: Text('New terminal'), dense: true)),
                  const PopupMenuItem(value: 'edit', child: ListTile(leading: Icon(Icons.edit_outlined), title: Text('Edit agent'), dense: true)),
                  const PopupMenuItem(value: 'more', child: ListTile(leading: Icon(Icons.more_horiz), title: Text('All actions…'), dense: true)),
                  if (widget.embedded) const PopupMenuItem(value: 'close', child: ListTile(leading: Icon(Icons.close), title: Text('Close'), dense: true)),
                ],
              ),
            ],
            bottom: TabBar(
              controller: _tabs,
              isScrollable: true,
              tabAlignment: TabAlignment.start,
              tabs: [
                const Tab(text: 'CLI'),
                const Tab(text: 'Files'),
                const Tab(text: 'Git'),
                const Tab(text: 'Review'),
                Tab(child: _count('Todo', todos)),
                Tab(child: _count('Notes', notes)),
                const Tab(text: 'Terminals'),
                const Tab(text: 'History'),
                const Tab(text: 'Details'),
              ],
            ),
          ),
          body: SafeArea(
            top: false,
            child: TabBarView(
              controller: _tabs,
              // (a terminal or an editor gets the horizontal drags)
              physics: const NeverScrollableScrollPhysics(),
              children: [
                AgentCliTab(key: _cli, id: a.id),
                AgentFilesTab(id: a.id, onMention: (rel) => _mention(rel)),
                AgentGitTab(id: a.id),
                AgentReviewTab(id: a.id),
                AgentTodosTab(id: a.id, onSent: () => _goTab('cli')),
                AgentNotesTab(id: a.id, outputText: () => _cli.currentState?.outputText()),
                AgentShellsTab(id: a.id),
                HistoryView(agentId: a.id),
                AgentInfoTab(id: a.id, onTab: _goTab),
              ],
            ),
          ),
        );
      },
    );
  }

  Widget _count(String label, int n) => n > 0
      ? Row(mainAxisSize: MainAxisSize.min, children: [Text(label), const SizedBox(width: 6), Badge(label: Text('$n'))])
      : Text(label);

  /// Types a file's path into the agent's CLI (web: agent-files.js mention).
  void _mention(String rel) {
    final a = ws.agent(widget.id);
    if (a == null || !a.live) {
      toast(context, 'Switch the agent ON to mention a file in its CLI.');
      return;
    }
    _goTab('cli');
    _cli.currentState?.typeText('@$rel ');
  }

  Future<void> _menu(String v, Agent a) async {
    switch (v) {
      case 'restart':
        restartAgent(context, a);
      case 'note':
        final text = _cli.currentState?.outputText() ?? '';
        saveOutputToNote(context, a, text);
      case 'shell':
        final r = await run(context, () => apiOf(context).post('/api/agents/${enc(a.id)}/shells', <String, dynamic>{}));
        if (r != null && mounted) {
          AgentShellsTab.focus[a.id] = str(asMap(r)['id']);
          _goTab('shells');
        }
      case 'edit':
        openAgentForm(context, agent: a);
      case 'close':
        widget.onClosed?.call();
      case 'more':
        agentActions(context, a, onOpen: (tab) {
          if (tab == 'cli' || agentTabs.contains(tab)) _goTab(tab);
        });
      default:
        if (v == 'history') openHistory(context, agent: a);
    }
  }
}
