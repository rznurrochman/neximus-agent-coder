// Workspace (menu 'agents'): the agents of the server, live (/ws/events "agents", "todos", "notes", "accounts",
// "clis"), with search, status and type filters, sort, the usage of the agent CLIs, and each agent's page (its CLI,
// files, git, review, todos, notes, terminals, history, details). Phones: a list of cards (tap opens the agent,
// swipe right starts / stops it, swipe left opens its CLI, long-press for every action); from 720 dp the list and
// the open agent side by side. The source of truth: web/js/app.js, ws-extra.js, agent-files.js, todos.js, usage.js.
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import 'agent_form.dart';
import 'agent_page.dart';
import 'ws_data.dart';
import 'ws_extra.dart';

class WorkspacePage extends StatefulWidget {
  const WorkspacePage({super.key});

  @override
  State<WorkspacePage> createState() => _WorkspacePageState();
}

class _WorkspacePageState extends State<WorkspacePage> {
  final ws = Ws.instance;
  final _search = TextEditingController();
  String _q = '';
  String? _selected;
  String _selectedTab = 'cli';
  Timer? _usageTimer;
  bool _loading = true;

  @override
  void initState() {
    super.initState();
    _load();
    // the usage of the CLIs, every minute while this page is shown (web: usage.js REFRESH_MS)
    _usageTimer = Timer.periodic(const Duration(minutes: 1), (_) {
      if (mounted && AppState.instance.foreground && TickerMode.valuesOf(context).enabled) ws.refreshUsage();
    });
  }

  Future<void> _load() async {
    await ws.ensure();
    if (mounted) setState(() => _loading = false);
    if (ws.usage == null) ws.refreshUsage();
    if (!mounted) return;
    // an agent another part of the app asked to show (a tapped notification, Tasks' "Open"): now, and while open
    Shell.targets.addListener(_onTarget);
    _onTarget();
  }

  void _onTarget() {
    if (!mounted || !Shell.targets.value.containsKey('agents')) return;
    final id = Shell.takeTarget('agents');
    if (id == null || id.isEmpty) return;
    final a = ws.agent(id);
    if (a == null) {
      toast(context, 'That agent is not on the server any more.', error: true);
      return;
    }
    final wide = MediaQuery.sizeOf(context).width >= 720;
    if (!wide) Navigator.of(context).popUntil((r) => r.isFirst);
    _open(a, wide: wide);
  }

  @override
  void dispose() {
    Shell.targets.removeListener(_onTarget);
    _usageTimer?.cancel();
    _search.dispose();
    super.dispose();
  }

  List<Agent> _visible(List<Agent> all) {
    final terms = _q.toLowerCase().split(RegExp(r'\s+')).where((t) => t.isNotEmpty).toList();
    final f = statusFilters.firstWhere((s) => s.key == ws.filter, orElse: () => statusFilters.first);
    final list = all.where((a) {
      if (!f.test(a)) return false;
      if (ws.typeFilter != null && a.type != ws.typeFilter) return false;
      if (terms.isEmpty) return true;
      final hay = [a.name, a.folder, a.type, ws.typeName(a.type), a.statusLabel, a.resolvedCommand].join(' ').toLowerCase();
      return terms.every(hay.contains);
    }).toList();
    int rank(Agent a) => switch (a.mood) { 'waiting' => 0, 'working' => 1, 'idle' => 2, 'stopping' => 3, 'crashed' => 4, _ => 5 };
    switch (ws.sort) {
      case 'name':
        list.sort((a, b) => a.name.toLowerCase().compareTo(b.name.toLowerCase()));
      case 'status':
        list.sort((a, b) => rank(a).compareTo(rank(b)));
      case 'type':
        list.sort((a, b) => ws.typeName(a.type).compareTo(ws.typeName(b.type)));
      case 'recent':
        num last(Agent a) => (ws.usageOf(a.id)?['lastAt'] as num?) ?? 0;
        list.sort((a, b) => last(b).compareTo(last(a)));
    }
    return list;
  }

  void _open(Agent a, {String tab = 'cli', required bool wide}) {
    if (wide) {
      setState(() {
        _selected = a.id;
        _selectedTab = tab;
      });
    } else {
      Navigator.of(context).push(MaterialPageRoute(builder: (_) => AgentPage(id: a.id, initialTab: tab)));
    }
  }

  Future<void> _add() async {
    final saved = await openAgentForm(context);
    if (saved != null && mounted) {
      await ws.reloadAgents();
      if (!mounted) return;
      final wide = MediaQuery.sizeOf(context).width >= 720;
      final a = ws.agent(str(saved['id']));
      if (a != null && wide) setState(() => _selected = a.id);
    }
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: ws,
      builder: (context, _) {
        final all = ws.agents;
        final waiting = all.where((a) => a.mood == 'waiting').length;
        final running = all.where((a) => a.live).length;
        return LayoutBuilder(builder: (context, c) {
          final wide = c.maxWidth >= 720;
          final list = _list(context, all, wide);
          return NxPage(
            title: 'Workspace',
            subtitle: all.isEmpty ? null : '${all.length} agents · $running running${waiting > 0 ? ' · $waiting your turn' : ''}',
            actions: [
              PageAction(Icons.add, 'Add agent', _add, primary: true),
              PageAction(Icons.search, 'Command palette', () => openPalette(context, onOpen: (a, tab) => _open(a, tab: tab, wide: wide))),
              PageAction(Icons.manage_search, 'Search agent history', () => openHistory(context)),
              PageAction(Icons.video_library_outlined, 'Recorded sessions', () => openHistory(context, recordingsOnly: true)),
              PageAction(Icons.extension_outlined, 'Plugins', () => openPlugins(context)),
              PageAction(Icons.data_usage, 'Refresh usage', ws.refreshUsage),
            ],
            fab: wide ? null : FloatingActionButton(onPressed: _add, tooltip: 'Add agent', child: const Icon(Icons.add)),
            body: !wide
                ? list
                : Row(children: [
                    SizedBox(width: c.maxWidth >= 1100 ? 420 : 360, child: list),
                    const VerticalDivider(width: 1),
                    Expanded(
                      child: _selected == null || ws.agent(_selected!) == null
                          ? EmptyState(
                              icon: Icons.smart_toy_outlined,
                              title: all.isEmpty ? 'No agents yet' : 'Open an agent',
                              message: all.isEmpty ? 'Add an agent: pick a project folder of the server.' : 'Its CLI, files, git, todos and notes show here.',
                              action: all.isEmpty ? FilledButton.icon(onPressed: _add, icon: const Icon(Icons.add), label: const Text('Add agent')) : null,
                            )
                          : AgentPage(key: ValueKey('$_selected/$_selectedTab'), id: _selected!, initialTab: _selectedTab, embedded: true, onClosed: () => setState(() => _selected = null)),
                    ),
                  ]),
          );
        });
      },
    );
  }

  Widget _list(BuildContext context, List<Agent> all, bool wide) {
    final nx = Nx.of(context);
    if (_loading && !ws.agentsLoaded) return const LoadingView();
    if (ws.meta == null && ws.metaError != null && !ws.agentsLoaded) {
      return ErrorView(error: ws.metaError!, onRetry: () {
        setState(() => _loading = true);
        _load();
      });
    }
    final shown = _visible(all);
    final pad = pagePadding(context);
    final counts = <String, int>{};
    for (final a in all) {
      counts[a.type] = (counts[a.type] ?? 0) + 1;
    }
    return RefreshIndicator(
      onRefresh: () async {
        await Future.wait([ws.reloadAgents(), ws.reloadMeta(), ws.refreshUsage()]);
      },
      child: CustomScrollView(slivers: [
        SliverPadding(
          padding: EdgeInsets.fromLTRB(pad, 10, pad, 4),
          sliver: SliverToBoxAdapter(
            child: Row(children: [
              Expanded(
                child: SearchField(
                  controller: _search,
                  hint: 'Search agents',
                  onChanged: (v) => setState(() => _q = v.trim()),
                ),
              ),
              const SizedBox(width: 4),
              PopupMenuButton<String>(
                tooltip: 'Sort',
                icon: const Icon(Icons.sort),
                initialValue: ws.sort,
                onSelected: (v) => setState(() => ws.sort = v),
                itemBuilder: (_) => const [
                  PopupMenuItem(value: 'manual', child: Text('Manual order')),
                  PopupMenuItem(value: 'status', child: Text('Your turn first')),
                  PopupMenuItem(value: 'name', child: Text('Name')),
                  PopupMenuItem(value: 'type', child: Text('Type')),
                  PopupMenuItem(value: 'recent', child: Text('Recently used')),
                ],
              ),
            ]),
          ),
        ),
        SliverToBoxAdapter(
          child: SizedBox(
            height: 48,
            child: ListView(scrollDirection: Axis.horizontal, padding: EdgeInsets.symmetric(horizontal: pad), children: [
              for (final f in statusFilters)
                Padding(
                  padding: const EdgeInsets.only(right: 6),
                  child: FilterChip(
                    label: Text('${f.label} ${all.where(f.test).length}'),
                    selected: ws.filter == f.key,
                    onSelected: (_) => setState(() => ws.filter = ws.filter == f.key && f.key != 'all' ? 'all' : f.key),
                  ),
                ),
              if (counts.length > 1) ...[
                const VerticalDivider(width: 12, indent: 10, endIndent: 10),
                for (final e in counts.entries)
                  Padding(
                    padding: const EdgeInsets.only(right: 6),
                    child: FilterChip(
                      avatar: CircleAvatar(radius: 6, backgroundColor: ws.typeColor(e.key)),
                      label: Text('${ws.typeName(e.key)} ${e.value}'),
                      selected: ws.typeFilter == e.key,
                      onSelected: (_) => setState(() => ws.typeFilter = ws.typeFilter == e.key ? null : e.key),
                    ),
                  ),
              ],
            ]),
          ),
        ),
        SliverPadding(padding: EdgeInsets.symmetric(horizontal: pad - 12), sliver: SliverToBoxAdapter(child: _UsagePanel(ws: ws))),
        if (all.isEmpty)
          SliverFillRemaining(
            hasScrollBody: false,
            child: EmptyState(
              icon: Icons.smart_toy_outlined,
              title: 'No agents yet',
              message: 'An agent is an AI CLI (Claude Code, Codex, Gemini…) working in a project folder of the server.',
              action: FilledButton.icon(onPressed: _add, icon: const Icon(Icons.add), label: const Text('Add agent')),
            ),
          )
        else if (shown.isEmpty)
          SliverFillRemaining(
            hasScrollBody: false,
            child: EmptyState(
              icon: Icons.filter_alt_off_outlined,
              title: 'No agents match',
              message: _q.isEmpty ? 'None right now with this filter.' : 'Nothing matches "$_q".',
              action: TextButton(
                onPressed: () => setState(() {
                  _search.clear();
                  _q = '';
                  ws.filter = 'all';
                  ws.typeFilter = null;
                }),
                child: const Text('Show all'),
              ),
            ),
          )
        else
          SliverList.builder(
            itemCount: shown.length,
            itemBuilder: (context, i) {
              final a = shown[i];
              return AgentCard(
                key: ValueKey(a.id),
                agent: a,
                selected: wide && a.id == _selected,
                onOpen: (tab) => _open(a, tab: tab, wide: wide),
                onMove: ws.sort == 'manual' && _q.isEmpty && ws.filter == 'all' && ws.typeFilter == null ? (step) => _move(all, a, step) : null,
              );
            },
          ),
        SliverToBoxAdapter(child: SizedBox(height: wide ? 24 : 88)),
        if (ws.limitedAccounts > 0)
          SliverToBoxAdapter(
            child: Padding(
              padding: EdgeInsets.fromLTRB(pad, 0, pad, 16),
              child: Text('${ws.limitedAccounts} account(s) at their usage limit (see Accounts).', style: TextStyle(color: nx.warn, fontSize: 12.5)),
            ),
          ),
      ]),
    );
  }

  /// Manual order: moves an agent up or down (PUT /api/agents/order).
  Future<void> _move(List<Agent> all, Agent a, int step) async {
    final ids = all.map((x) => x.id).toList();
    final i = ids.indexOf(a.id);
    final j = i + step;
    if (i < 0 || j < 0 || j >= ids.length) return;
    ids
      ..removeAt(i)
      ..insert(j, a.id);
    await run(context, () => apiOf(context).put('/api/agents/order', {'ids': ids}));
    await ws.reloadAgents();
  }
}

// ---------- the usage panel (web/js/usage.js usagePanelHtml) ----------

class _UsagePanel extends StatelessWidget {
  const _UsagePanel({required this.ws});
  final Ws ws;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final u = ws.usage;
    final tools = asMap(u?['tools']);
    final rows = tools.entries.where((e) => asMap(e.value)['installed'] == true || asMap(e.value)['lastAt'] != null).toList();
    num today = 0;
    for (final t in tools.values) {
      today += (asMap(asMap(t)['today'])['total'] as num?) ?? 0;
    }
    return Card(
      child: Theme(
        data: Theme.of(context).copyWith(dividerColor: Colors.transparent),
        child: ExpansionTile(
          initiallyExpanded: ws.usageOpen,
          onExpansionChanged: (v) => ws.usageOpen = v,
          tilePadding: const EdgeInsets.symmetric(horizontal: 14),
          childrenPadding: const EdgeInsets.fromLTRB(14, 0, 14, 12),
          leading: ws.usageLoading ? const SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.data_usage),
          title: const Text('Usage'),
          subtitle: Text(today > 0 ? '${fmtTokens(today)} tokens today' : (u == null ? 'Reading usage…' : 'Nothing today'), style: TextStyle(color: nx.muted, fontSize: 12.5)),
          children: [
            if (u == null)
              Text('Reading usage…', style: TextStyle(color: nx.muted))
            else if (rows.isEmpty)
              Text('No agent CLI is installed yet. Install one in Settings.', style: TextStyle(color: nx.muted))
            else
              for (final e in rows) _UsageRow(cli: e.key, t: asMap(e.value)),
          ],
        ),
      ),
    );
  }
}

class _UsageRow extends StatelessWidget {
  const _UsageRow({required this.cli, required this.t});
  final String cli;
  final Json t;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final ws = Ws.instance;
    Widget cell(String label, Object? w) {
      final m = asMap(w);
      return Tooltip(
        message: '$label: ${fmtTokens(m['total'])} tokens in ${m['requests'] ?? 0} responses\ninput ${fmtTokens(m['input'])} · output ${fmtTokens(m['output'])} · cache ${fmtTokens(m['cache'])}',
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
          decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(8)),
          child: Column(children: [
            Text(label, style: TextStyle(fontSize: 11, color: nx.muted)),
            Text(fmtTokens(m['total']), style: const TextStyle(fontWeight: FontWeight.w600)),
          ]),
        ),
      );
    }

    final rl = asMap(t['rateLimits']);
    final models = asList(t['topModels']);
    return Padding(
      padding: const EdgeInsets.only(top: 10),
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Row(children: [
          CircleAvatar(radius: 5, backgroundColor: ws.typeColor(cli)),
          const SizedBox(width: 8),
          Expanded(child: Text(ws.typeName(cli), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis)),
          if (t['available'] == true) Text(t['lastAt'] == null ? 'never' : ago(t['lastAt']), style: TextStyle(fontSize: 12, color: nx.muted)),
        ]),
        const SizedBox(height: 6),
        if (t['available'] != true)
          Text(str(t['note']).isEmpty ? 'No usage log found yet.' : str(t['note']), style: TextStyle(color: nx.muted, fontSize: 12.5))
        else ...[
          Wrap(spacing: 6, runSpacing: 6, children: [cell('5h', t['h5']), cell('today', t['today']), cell('7d', t['d7']), cell('30d', t['d30'])]),
          if (rl['primary'] is Map) LimitBar('5h', asMap(rl['primary'])),
          if (rl['secondary'] is Map) LimitBar('week', asMap(rl['secondary'])),
          if (models.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(models.map((m) => '${m['model']} ${fmtTokens(m['total'])}').join(' · '), style: TextStyle(color: nx.muted, fontSize: 12)),
            ),
        ],
      ]),
    );
  }
}

// ---------- an agent's card ----------

class AgentCard extends StatelessWidget {
  const AgentCard({super.key, required this.agent, required this.onOpen, this.selected = false, this.onMove});
  final Agent agent;
  final bool selected;
  final void Function(String tab) onOpen;
  /// manual order: move up (-1) / down (+1)
  final void Function(int step)? onMove;

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final ws = Ws.instance;
    final a = agent;
    final mood = a.mood;
    final mc = moodColor(context, mood);
    final typeColor = ws.typeColor(a.type);
    final busy = ws.pending.contains(a.id) || a.state == 'stopping';
    final todos = ws.openTodos(a.id);
    final notes = ws.notesOf(a.id).length;
    final usage = ws.usageOf(a.id);
    final todayTokens = asMap(usage?['today'])['total'];
    final acc = a.accountView;
    final accCount = acc == null ? 0 : ws.accountsOf(str(acc['cli'])).length;
    final home = ws.accountReturnTarget(a);

    final card = Card(
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(12),
        side: BorderSide(color: selected ? nx.accent : (mood == 'waiting' ? nx.warn.withValues(alpha: 0.7) : nx.line), width: selected || mood == 'waiting' ? 1.5 : 1),
      ),
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        onTap: () => onOpen('cli'),
        onLongPress: () => agentActions(context, a, onOpen: onOpen, onMove: onMove),
        child: IntrinsicHeight(
          child: Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Container(width: 4, color: typeColor),
            Expanded(
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 10, 4, 4),
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Row(children: [
                    AgentAvatar(a, size: 36),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Text(a.name, style: const TextStyle(fontSize: 15.5, fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
                        Row(children: [
                          Icon(moodIcon(mood), size: 13, color: mc),
                          const SizedBox(width: 4),
                          Flexible(child: Text(a.statusLabel, style: TextStyle(color: mc, fontSize: 12.5, fontWeight: FontWeight.w500), overflow: TextOverflow.ellipsis)),
                        ]),
                      ]),
                    ),
                    Tooltip(
                      message: a.live ? 'Stop this agent' : 'Start this agent',
                      child: Switch(
                        value: a.live,
                        onChanged: busy ? null : (v) => setRunning(context, a, v),
                      ),
                    ),
                  ]),
                  const SizedBox(height: 6),
                  Text(a.folder, style: TextStyle(color: nx.text2, fontSize: 12.5, fontFamily: mono), overflow: TextOverflow.ellipsis, maxLines: 1),
                  const SizedBox(height: 6),
                  Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                    Pill(ws.typeLabel(a), color: typeColor),
                    if (a.runAs.isNotEmpty) Pill('as ${a.runAs}', icon: Icons.admin_panel_settings_outlined, color: nx.warn, tooltip: 'Its shell runs as ${a.runAs}, through sudo'),
                    if (acc != null && accCount > 1)
                      Pill(str(acc['name']),
                          icon: Icons.person_outline,
                          color: acc['limited'] == true ? nx.warn : nx.text2,
                          tooltip: 'Account: tap to switch',
                          onTap: () => showAccountMenu(context, a)),
                    if (home != null) Pill('Back to ${home['name']}', icon: Icons.undo, color: nx.accent2, onTap: () => switchAccount(context, a, '@home')),
                    if (todayTokens is num && todayTokens > 0) Pill('${fmtTokens(todayTokens)} today', icon: Icons.data_usage),
                    if (a.worktreeOf.isNotEmpty) Pill(a.branch.isEmpty ? 'worktree' : a.branch, icon: Icons.call_split),
                  ]),
                  const SizedBox(height: 4),
                  Text(ws.commandLine(a), style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted), overflow: TextOverflow.ellipsis, maxLines: 1),
                  Row(children: [
                    // (on a 320 dp phone the five do not fit beside ⋮: they scroll sideways)
                    Expanded(
                      child: SingleChildScrollView(
                        scrollDirection: Axis.horizontal,
                        child: Row(children: [
                          _QuickAction(Icons.terminal, 'CLI', () => onOpen('cli')),
                          _QuickAction(Icons.folder_outlined, 'Files', () => onOpen('files')),
                          if (ws.gitAvailable) _QuickAction(Icons.merge_type, 'Git', () => onOpen('git')),
                          _QuickAction(Icons.checklist, 'Todo', () => onOpen('todo'), badge: todos),
                          _QuickAction(Icons.sticky_note_2_outlined, 'Notes', () => onOpen('notes'), badge: notes),
                        ]),
                      ),
                    ),
                    IconButton(
                      tooltip: 'More',
                      icon: const Icon(Icons.more_vert),
                      onPressed: () => agentActions(context, a, onOpen: onOpen, onMove: onMove),
                    ),
                  ]),
                ]),
              ),
            ),
          ]),
        ),
      ),
    );

    // swipe right: start / stop; swipe left: its CLI (the card stays)
    return Dismissible(
      key: ValueKey('swipe-${a.id}'),
      direction: busy ? DismissDirection.endToStart : DismissDirection.horizontal,
      confirmDismiss: (d) async {
        if (d == DismissDirection.startToEnd) {
          setRunning(context, a, !a.live);
        } else {
          onOpen('cli');
        }
        return false;
      },
      background: _SwipeBg(left: true, color: a.live ? nx.bad : nx.good, icon: a.live ? Icons.stop : Icons.play_arrow, label: a.live ? 'Stop' : 'Start'),
      secondaryBackground: _SwipeBg(left: false, color: nx.accent, icon: Icons.terminal, label: 'CLI'),
      child: card,
    );
  }
}

class _SwipeBg extends StatelessWidget {
  const _SwipeBg({required this.left, required this.color, required this.icon, required this.label});
  final bool left;
  final Color color;
  final IconData icon;
  final String label;
  @override
  Widget build(BuildContext context) => Container(
        margin: const EdgeInsets.symmetric(horizontal: 12, vertical: 5),
        decoration: BoxDecoration(color: color.withValues(alpha: 0.18), borderRadius: BorderRadius.circular(12)),
        alignment: left ? Alignment.centerLeft : Alignment.centerRight,
        padding: const EdgeInsets.symmetric(horizontal: 24),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          Icon(icon, color: color),
          const SizedBox(width: 6),
          Text(label, style: TextStyle(color: color, fontWeight: FontWeight.w600)),
        ]),
      );
}

class _QuickAction extends StatelessWidget {
  const _QuickAction(this.icon, this.label, this.onTap, {this.badge = 0});
  final IconData icon;
  final String label;
  final VoidCallback onTap;
  final int badge;
  @override
  Widget build(BuildContext context) {
    final i = Icon(icon, size: 21);
    return IconButton(
      tooltip: badge > 0 ? '$label ($badge)' : label,
      onPressed: onTap,
      icon: badge > 0 ? Badge(label: Text('$badge'), child: i) : i,
    );
  }
}

/// Every action of an agent (its card's ⋮ / long press; web: the right-click menu of an agent).
Future<void> agentActions(BuildContext context, Agent a, {required void Function(String tab) onOpen, void Function(int step)? onMove}) {
  final ws = Ws.instance;
  final busy = ws.pending.contains(a.id) || a.state == 'stopping';
  final acc = a.accountView;
  final accCount = acc == null ? 0 : ws.accountsOf(str(acc['cli'])).length;
  final home = ws.accountReturnTarget(a);
  return showActions(context, title: a.name, actions: [
    PageAction(a.live ? Icons.stop : Icons.play_arrow, a.live ? 'Stop' : 'Start', busy ? null : () => setRunning(context, a, !a.live)),
    if (a.live) PageAction(Icons.restart_alt, 'Restart', busy ? null : () => restartAgent(context, a)),
    PageAction(Icons.terminal, 'Workspace (CLI)', () => onOpen('cli')),
    PageAction(Icons.folder_outlined, 'Files', () => onOpen('files')),
    if (ws.gitAvailable) PageAction(Icons.merge_type, 'Git', () => onOpen('git')),
    PageAction(Icons.rate_review_outlined, 'Review changes', () => onOpen('review')),
    PageAction(Icons.checklist, 'Todo (${ws.openTodos(a.id)})', () => onOpen('todo')),
    PageAction(Icons.sticky_note_2_outlined, 'Notes (${ws.notesOf(a.id).length})', () => onOpen('notes')),
    PageAction(Icons.tab, 'Terminals', () => onOpen('shells')),
    PageAction(Icons.history, 'History', () => onOpen('history')),
    PageAction(Icons.info_outline, 'Details', () => onOpen('info')),
    if (acc != null && accCount > 1) PageAction(Icons.person_outline, 'Account: ${acc['name']}…', () => showAccountMenu(context, a)),
    if (home != null) PageAction(Icons.undo, 'Back to ${home['name']} now', () => switchAccount(context, a, '@home')),
    if (ws.vscode) PageAction(Icons.code, 'Open in VS Code (code-server)', () => openVsCode(context, a)),
    PageAction(Icons.rocket_launch_outlined, 'Publish with the agent…', () => openPublishAgent(context, a)),
    PageAction(Icons.call_split, 'Parallel agent… (git worktree)', () => parallelAgent(context, a)),
    if (a.worktreeOf.isNotEmpty) PageAction(Icons.call_merge, 'Merge back${a.branch.isEmpty ? '' : ' ${a.branch}'}', () => mergeBack(context, a)),
    PageAction(Icons.extension_outlined, 'Plugins…', () => openPlugins(context, agent: a)),
    if (onMove != null) PageAction(Icons.arrow_upward, 'Move up', () => onMove(-1)),
    if (onMove != null) PageAction(Icons.arrow_downward, 'Move down', () => onMove(1)),
    PageAction(Icons.edit_outlined, 'Edit agent', () => openAgentForm(context, agent: a)),
    PageAction(Icons.delete_outline, 'Delete agent', () => deleteAgent(context, a), primary: true),
  ]);
}
