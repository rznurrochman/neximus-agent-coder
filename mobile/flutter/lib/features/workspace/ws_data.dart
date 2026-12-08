// The Workspace's data: the agents (and their todos, notes, accounts, CLIs) live from /ws/events, the server's
// /api/meta (agent types, shells, settings) and the token usage of the agent CLIs (/api/usage), plus the helpers
// every Workspace screen shares (state words and colours, start/stop, account switching).
//
// One instance for the whole app (`Ws.instance`): the agent pages pushed on the menu's navigator are not under the
// Workspace page's widget tree, so they listen to it directly (ListenableBuilder).
import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/api.dart';
import '../../core/app_state.dart';
import '../../core/prefs.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';

typedef Json = Map<String, dynamic>;

Json asMap(Object? v) => v is Map ? v.cast<String, dynamic>() : <String, dynamic>{};
List<Json> asList(Object? v) => v is List ? v.whereType<Map>().map((m) => m.cast<String, dynamic>()).toList() : <Json>[];
String str(Object? v) => v == null ? '' : '$v';
int intOf(Object? v) => v is num ? v.toInt() : int.tryParse('$v') ?? 0;
String enc(String s) => Uri.encodeComponent(s);

/// The CLIs an agent without one (type "none") can be started with.
const startTypes = ['claude', 'codex', 'gemini', 'agy', 'opencode', 'terminal'];

/// "#d97757" → a Color (grey when it is not a colour).
Color hexColor(Object? hex, [Color fallback = const Color(0xFF94A3B8)]) {
  final s = str(hex).replaceFirst('#', '');
  if (s.length != 6) return fallback;
  final v = int.tryParse(s, radix: 16);
  return v == null ? fallback : Color(0xFF000000 | v);
}

/// Token counts as the web shows them: 950, 12.3k, 4.1M.
String fmtTokens(Object? n) {
  final v = n is num ? n.toDouble() : 0.0;
  if (v == 0) return '0';
  if (v < 1000) return v.toInt().toString();
  final (div, unit) = v >= 1e9 ? (1e9, 'B') : (v >= 1e6 ? (1e6, 'M') : (1e3, 'k'));
  final x = v / div;
  final t = x >= 100 ? x.round().toString() : x.toStringAsFixed(1).replaceAll(RegExp(r'\.0$'), '');
  return '$t$unit';
}

/// An agent as the server lists it (src/server/api.rs agent_view).
class Agent {
  Agent(this.raw);
  final Json raw;

  String get id => str(raw['id']);
  String get name => str(raw['name']);
  String get folder => str(raw['folder']);
  String get type => str(raw['type']).isEmpty ? 'claude' : str(raw['type']);
  String get command => str(raw['command']);
  String get args => str(raw['args']);
  String get shell => str(raw['shell']).isEmpty ? 'default' : str(raw['shell']);
  String get runAs => str(raw['runAs']);
  String get account => str(raw['account']);
  String get accountNow => str(raw['accountNow']);
  String get startedAs => str(raw['startedAs']);
  String get resolvedCommand => str(raw['resolvedCommand']);
  String get worktreeOf => str(raw['worktreeOf']);
  String get branch => str(raw['branch']);
  bool get resume => raw['resume'] != false;
  bool get autoStart => raw['autoStart'] == true;
  bool get autoSwitch => raw['autoSwitch'] != false;
  Json get look => asMap(raw['look']);
  Json get status => asMap(raw['status']);
  Json? get accountView => raw['accountView'] is Map ? asMap(raw['accountView']) : null;

  String get state => str(status['state']).isEmpty ? 'stopped' : str(status['state']);
  bool get live => state == 'running' || state == 'stopping';
  bool get hasOutput => status['hasOutput'] == true;
  String get runCommand => live ? str(status['command']) : resolvedCommand;
  Object? get startedAt => status['startedAt'];

  /// working | waiting | idle | stopping | crashed | off (web/js/ui.js moodOf)
  String get mood {
    if (state == 'running') return str(status['activity']).isEmpty ? 'working' : str(status['activity']);
    if (state == 'stopping') return 'stopping';
    if (state == 'exited' && status['exitCode'] != 0 && status['exitCode'] != null) return 'crashed';
    return 'off';
  }

  /// The state in words (web/js/ui.js statusInfo).
  String get statusLabel {
    switch (state) {
      case 'running':
        return switch (str(status['activity'])) { 'working' => 'working', 'waiting' => 'your turn', 'idle' => 'idle', _ => 'running' };
      case 'stopping':
        return 'stopping…';
      case 'exited':
        return (status['exitCode'] ?? 0) == 0 ? 'exited' : 'crashed (${status['exitCode']})';
      default:
        return 'stopped';
    }
  }
}

Color moodColor(BuildContext context, String mood) {
  final nx = Nx.of(context);
  return switch (mood) {
    'working' => nx.good,
    'waiting' => nx.warn,
    'idle' => nx.accent2,
    'stopping' => nx.warn,
    'crashed' => nx.bad,
    _ => nx.muted,
  };
}

IconData moodIcon(String mood) => switch (mood) {
      'working' => Icons.bolt,
      'waiting' => Icons.front_hand_outlined,
      'idle' => Icons.pause_circle_outline,
      'stopping' => Icons.hourglass_bottom,
      'crashed' => Icons.error_outline,
      _ => Icons.power_settings_new,
    };

/// The status filters of the list (web/js/app.js STATUS_FILTERS).
class StatusFilter {
  const StatusFilter(this.key, this.label, this.test);
  final String key, label;
  final bool Function(Agent a) test;
}

final statusFilters = <StatusFilter>[
  StatusFilter('all', 'All', (_) => true),
  StatusFilter('running', 'Running', (a) => a.live),
  StatusFilter('working', 'Working', (a) => a.mood == 'working'),
  StatusFilter('waiting', 'Your turn', (a) => a.mood == 'waiting'),
  StatusFilter('stopped', 'Stopped', (a) => !a.live),
];

class Ws extends ChangeNotifier {
  Ws._();
  static final Ws instance = Ws._();

  Api? _api;
  Json? meta;
  Object? metaError;
  List<Json>? _agents;
  List<Json>? _todos;
  List<Json>? _notes;
  Json? _accounts;
  Json? _clis;
  Json? usage;
  bool usageLoading = false;
  /// agents being started or stopped from this phone
  final Set<String> pending = {};
  bool _hooked = false;

  // the list view's choices: remembered (Prefs 'agents.filter', 'agents.sort', 'agents.type', 'agents.usageOpen')
  String get filter => Prefs.str('agents.filter') ?? 'all';
  set filter(String v) => Prefs.setStr('agents.filter', v);
  String get sort => Prefs.str('agents.sort') ?? 'manual';
  set sort(String v) => Prefs.setStr('agents.sort', v);
  String? get typeFilter => Prefs.str('agents.type');
  set typeFilter(String? v) => Prefs.setStr('agents.type', v);
  bool get usageOpen => Prefs.flag('agents.usageOpen') ?? true;
  set usageOpen(bool v) => Prefs.setFlag('agents.usageOpen', v);

  List<Agent> get agents => (_agents ?? const []).map(Agent.new).toList();
  bool get agentsLoaded => _agents != null;
  List<Json> get todos => _todos ?? const [];
  List<Json> get notes => _notes ?? const [];
  Json get accounts => _accounts ?? const {};
  Json get clis => _clis ?? const {};

  Agent? agent(String id) {
    for (final a in _agents ?? const <Json>[]) {
      if (str(a['id']) == id) return Agent(a);
    }
    return null;
  }

  Json get types => asMap(meta?['types']);
  Json typeOf(String key) => asMap(types[key]);
  String typeName(String key) => str(typeOf(key)['label']).isEmpty ? key : str(typeOf(key)['label']);
  Color typeColor(String key) => hexColor(typeOf(key)['color']);
  Json get settings => asMap(meta?['settings']);
  Json get shells => asMap(meta?['shells']);
  Json get availableShells => asMap(meta?['availableShells']);
  bool get gitAvailable => meta?['git'] != false;
  bool get vscode => meta?['vscode'] != null && meta?['vscode'] != false && str(meta?['vscode']).isNotEmpty;

  /// What a card calls the agent's CLI (an agent without one: what it runs as now).
  String typeLabel(Agent a) {
    if (a.type == 'none' && a.live && a.startedAs.isNotEmpty) return '${typeName(a.startedAs)} (chosen at start)';
    return typeName(a.type);
  }

  String shellLabel(Agent a) {
    final key = a.live && str(a.status['shell']).isNotEmpty ? str(a.status['shell']) : (a.shell == 'default' ? str(settings['defaultShell']) : a.shell);
    final s = asMap(shells[key]);
    return str(s['label']).isEmpty ? key : str(s['label']);
  }

  String commandLine(Agent a) {
    final cmd = a.runCommand.isNotEmpty ? a.runCommand : (a.type == 'none' ? '(no CLI: choose one when starting)' : '(shell only)');
    return '${shellLabel(a)} > $cmd';
  }

  List<Json> todosOf(String agentId) => todos.where((t) => str(t['agentId']) == agentId).toList();
  int openTodos(String agentId) => todos.where((t) => str(t['agentId']) == agentId && t['status'] != 'done').length;
  List<Json> notesOf(String agentId) => notes.where((n) => str(n['agentId']) == agentId).toList();

  // ---------- accounts (web/js/accounts.js) ----------

  List<Json> accountsOf(String cli) => asList(asMap(asMap(accounts['clis'])[cli])['accounts']);
  Json? defaultAccountOf(String cli) {
    final l = accountsOf(cli);
    for (final a in l) {
      if (a['default'] == true) return a;
    }
    for (final a in l) {
      if (a['builtin'] == true) return a;
    }
    return null;
  }

  /// The CLI the agent runs (its account's, else its type, else what it was started as).
  String cliOf(Agent a) => _cliOf(a);
  String _cliOf(Agent a) => str(a.accountView?['cli']).isNotEmpty ? str(a.accountView?['cli']) : (a.type == 'none' ? a.startedAs : a.type);

  /// The account the agent can go back to now (moved off its own at a usage limit; its own is free again).
  Json? accountReturnTarget(Agent a) {
    if (a.accountNow.isEmpty || a.accountView == null || !a.live) return null;
    final cli = _cliOf(a);
    Json? tied;
    for (final x in accountsOf(cli)) {
      if (a.account.isNotEmpty && str(x['id']) == a.account) tied = x;
    }
    final home = tied ?? defaultAccountOf(cli);
    if (home == null || str(home['id']) == a.accountNow || home['limited'] == true || asMap(home['status'])['loggedIn'] == false) return null;
    return home;
  }

  int get limitedAccounts {
    var n = 0;
    for (final c in asMap(accounts['clis']).values) {
      n += asList(asMap(c)['accounts']).where((a) => a['limited'] == true).length;
    }
    return n;
  }

  // ---------- loading ----------

  void _hook() {
    if (_hooked) return;
    _hooked = true;
    final ev = AppState.instance.events;
    void bind(String kind, void Function(Object? v) set) {
      final n = ev.watch(kind);
      void apply() {
        if (n.value == null) return;
        set(n.value);
        notifyListeners();
      }

      n.addListener(apply);
      if (n.value != null) set(n.value);
    }

    bind('agents', (v) => _agents = asList(v));
    bind('todos', (v) => _todos = asList(v));
    bind('notes', (v) => _notes = asList(v));
    bind('accounts', (v) => _accounts = asMap(v));
    bind('clis', (v) => _clis = asMap(v));
  }

  /// Loads what the live lists have not brought yet (and /api/meta once per server).
  Future<void> ensure() async {
    _hook();
    final api = AppState.instance.api;
    if (api == null) return;
    if (!identical(api, _api)) {
      _api = api;
      meta = null;
      metaError = null;
      usage = null;
    }
    final jobs = <Future<void>>[];
    if (meta == null) {
      jobs.add(api.get('/api/meta').then((v) {
        meta = asMap(v);
        metaError = null;
      }, onError: (Object e) => metaError = e));
    }
    if (_agents == null) jobs.add(api.get('/api/agents').then((v) => _agents ??= asList(v), onError: (_) {}));
    if (_todos == null) jobs.add(api.get('/api/todos').then((v) => _todos ??= asList(v), onError: (_) {}));
    if (_notes == null) jobs.add(api.get('/api/notes').then((v) => _notes ??= asList(v), onError: (_) {}));
    if (_accounts == null) jobs.add(api.get('/api/accounts').then((v) => _accounts ??= asMap(v), onError: (_) {}));
    if (jobs.isEmpty) return;
    await Future.wait(jobs);
    notifyListeners();
  }

  Future<void> reloadAgents() async {
    final api = AppState.instance.api;
    if (api == null) return;
    try {
      _agents = asList(await api.get('/api/agents'));
      notifyListeners();
    } catch (_) {}
  }

  Future<void> reloadMeta() async {
    final api = AppState.instance.api;
    if (api == null) return;
    try {
      meta = asMap(await api.get('/api/meta'));
      metaError = null;
    } catch (e) {
      metaError = e;
    }
    notifyListeners();
  }

  /// Reads the usage of the agent CLIs again (it can take a while on the server).
  Future<void> refreshUsage() async {
    final api = AppState.instance.api;
    if (api == null || usageLoading) return;
    usageLoading = true;
    notifyListeners();
    try {
      usage = asMap(await api.get('/api/usage', timeout: const Duration(seconds: 100)));
    } catch (_) {
      // the server is away: keep what was shown
    }
    usageLoading = false;
    notifyListeners();
  }

  Json? usageOf(String agentId) {
    final u = asMap(usage?['byAgent'])[agentId];
    return u is Map ? asMap(u) : null;
  }

  void touch() => notifyListeners();
}

// ---------- actions shared by the list and the agent page ----------

/// Starts or stops an agent; an agent without a CLI asks which one first.
Future<void> setRunning(BuildContext context, Agent a, bool run, {Json? choice}) async {
  final ws = Ws.instance;
  if (run && a.type == 'none' && choice == null) {
    choice = await chooseCli(context, a);
    if (choice == null) return;
  }
  if (!context.mounted) return;
  ws.pending.add(a.id);
  ws.touch();
  final api = apiOf(context);
  await run_(context, () => api.post('/api/agents/${enc(a.id)}/${run ? 'start' : 'stop'}', run ? choice : null),
      done: run ? '${a.name} is starting${choice != null ? ' with ${ws.typeName(str(choice['as']))}' : ''}' : '${a.name} is stopping');
  ws.pending.remove(a.id);
  ws.touch();
}

/// `run` of core/widgets.dart under another name (the agent page has a `run` of its own).
Future<T?> run_<T>(BuildContext context, Future<T> Function() action, {String? done}) => run(context, action, done: done);

Future<void> restartAgent(BuildContext context, Agent a) async {
  final ws = Ws.instance;
  ws.pending.add(a.id);
  ws.touch();
  await run(context, () => apiOf(context).post('/api/agents/${enc(a.id)}/restart'), done: '${a.name} starts again');
  ws.pending.remove(a.id);
  ws.touch();
}

/// Asks which CLI to start an agent without one with: {as, remember} or null.
Future<Json?> chooseCli(BuildContext context, Agent a) {
  final ws = Ws.instance;
  var remember = false;
  final found = asMap(ws.clis['clis']);
  return showForm<Json>(
    context,
    title: 'Start ${a.name} with…',
    builder: (ctx) => StatefulBuilder(
      builder: (ctx, set) {
        final nx = Nx.of(ctx);
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text('This agent has no CLI of its own. Pick one for this start.', style: TextStyle(color: nx.text2)),
          const SizedBox(height: 8),
          for (final key in startTypes)
            Builder(builder: (_) {
              final f = asMap(found[key]);
              final missing = key != 'terminal' && f.isNotEmpty && f['path'] == null;
              return ListTile(
                contentPadding: const EdgeInsets.symmetric(horizontal: 4),
                leading: CircleAvatar(radius: 8, backgroundColor: ws.typeColor(key)),
                title: Text(ws.typeName(key)),
                subtitle: missing ? Text('not installed', style: TextStyle(color: nx.warn)) : (str(f['version']).isNotEmpty ? Text(str(f['version'])) : null),
                onTap: () => Navigator.pop(ctx, <String, dynamic>{'as': key, 'remember': remember}),
              );
            }),
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            value: remember,
            onChanged: (v) => set(() => remember = v == true),
            title: const Text('Remember for this agent (it becomes its type)'),
            controlAffinity: ListTileControlAffinity.leading,
          ),
          TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('Cancel')),
        ]);
      },
    ),
  );
}

/// Ties the agent to an account: "@default" follows the default of its CLI, "@home" goes back to its own now.
Future<void> switchAccount(BuildContext context, Agent a, String accountId) async {
  final ws = Ws.instance;
  final cli = str(a.accountView?['cli']);
  String name = 'that account';
  if (accountId == '@default') {
    name = str(ws.defaultAccountOf(cli)?['name']);
  } else if (accountId == '@home') {
    name = str(ws.accountReturnTarget(a)?['name']);
  } else {
    for (final x in ws.accountsOf(cli)) {
      if (str(x['id']) == accountId) name = str(x['name']);
    }
  }
  await run(context, () => apiOf(context).post('/api/agents/${enc(a.id)}/account', {'account': accountId}),
      done: '${a.name} ${a.live ? 'goes on' : 'will start'} with ${name.isEmpty ? 'that account' : name}');
}

/// The account menu of an agent (its card's account pill): follow the default, each account, back to its own.
Future<void> showAccountMenu(BuildContext context, Agent a) {
  final ws = Ws.instance;
  final acc = a.accountView;
  final list = acc == null ? <Json>[] : ws.accountsOf(str(acc['cli']));
  if (acc == null || list.length < 2) {
    toast(context, 'Its CLI has one account only: add more in Accounts.');
    return Future.value();
  }
  final def = ws.defaultAccountOf(str(acc['cli']));
  final follows = a.account.isEmpty;
  final home = ws.accountReturnTarget(a);
  return showModalBottomSheet(
    context: context,
    useSafeArea: true,
    showDragHandle: true,
    isScrollControlled: true,
    builder: (ctx) {
      final nx = Nx.of(ctx);
      return SafeArea(
        child: ListView(shrinkWrap: true, children: [
          Padding(padding: const EdgeInsets.fromLTRB(20, 0, 20, 8), child: Text('Account of ${a.name}', style: Theme.of(ctx).textTheme.titleMedium)),
          ListTile(
            leading: Icon(follows ? Icons.check_circle : Icons.sync_alt),
            title: Text('Follow the default account${def != null ? ' (${def['name']})' : ''}'),
            subtitle: const Text('Whichever account is the default of its CLI'),
            enabled: !follows,
            onTap: () {
              Navigator.pop(ctx);
              switchAccount(context, a, '@default');
            },
          ),
          for (final x in list)
            ListTile(
              leading: Icon(!follows && a.account == str(x['id']) ? Icons.check_circle : Icons.person_outline),
              title: Text(str(x['id']) == str(acc['id']) ? '${x['name']} (now)' : 'Use ${x['name']}'),
              subtitle: Text(
                [str(asMap(x['status'])['email']), if (x['limited'] == true) 'at its usage limit', if (asMap(x['status'])['loggedIn'] == false) 'not signed in'].where((s) => s.isNotEmpty).join(' · '),
                style: TextStyle(color: x['limited'] == true ? nx.warn : null),
              ),
              trailing: x['default'] == true ? const StatusChip('default') : (x['limited'] == true ? StatusChip('limit', color: nx.warn) : null),
              enabled: !(!follows && a.account == str(x['id']) && str(x['id']) == str(acc['id'])),
              onTap: () {
                Navigator.pop(ctx);
                switchAccount(context, a, str(x['id']));
              },
            ),
          if (home != null)
            ListTile(
              leading: const Icon(Icons.undo),
              title: Text('Back to ${home['name']} now'),
              subtitle: const Text('Its own account is free again: start it again with that one'),
              onTap: () {
                Navigator.pop(ctx);
                switchAccount(context, a, '@home');
              },
            ),
        ]),
      );
    },
  );
}

/// Deletes an agent after asking.
Future<bool> deleteAgent(BuildContext context, Agent a) async {
  if (!await confirm(context, 'Delete ${a.name}?',
      message: 'Its CLI and shells stop, its todos are deleted and its notes become global notes. The folder and its files stay.', ok: 'Delete', danger: true)) {
    return false;
  }
  if (!context.mounted) return false;
  final r = await run(context, () => apiOf(context).delete('/api/agents/${enc(a.id)}').then((_) => true), done: 'Agent removed');
  return r == true;
}

/// A coloured round mark of an agent: its look's accent (or its type colour) and its type's first letter.
class AgentAvatar extends StatelessWidget {
  const AgentAvatar(this.agent, {super.key, this.size = 40});
  final Agent agent;
  final double size;
  @override
  Widget build(BuildContext context) {
    final ws = Ws.instance;
    final accent = agent.look['accent'] != null ? hexColor(agent.look['accent']) : ws.typeColor(agent.type);
    final mood = moodColor(context, agent.mood);
    final label = ws.typeName(agent.live && agent.startedAs.isNotEmpty ? agent.startedAs : agent.type);
    return SizedBox(
      width: size,
      height: size,
      child: Stack(children: [
        Container(
          width: size,
          height: size,
          alignment: Alignment.center,
          decoration: BoxDecoration(color: accent.withValues(alpha: 0.18), shape: BoxShape.circle, border: Border.all(color: accent.withValues(alpha: 0.7), width: 1.5)),
          child: Text(label.isEmpty ? '?' : label.characters.first.toUpperCase(), style: TextStyle(color: accent, fontWeight: FontWeight.w700, fontSize: size * 0.42)),
        ),
        Positioned(
          right: 0,
          bottom: 0,
          child: Container(
            width: size * 0.3,
            height: size * 0.3,
            decoration: BoxDecoration(color: mood, shape: BoxShape.circle, border: Border.all(color: Nx.of(context).panel, width: 2)),
          ),
        ),
      ]),
    );
  }
}

/// A small rounded label (type, user, account, usage…).
class Pill extends StatelessWidget {
  const Pill(this.text, {super.key, this.icon, this.color, this.onTap, this.tooltip});
  final String text;
  final IconData? icon;
  final Color? color;
  final VoidCallback? onTap;
  final String? tooltip;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final c = color ?? nx.text2;
    final body = Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
      decoration: BoxDecoration(color: c.withValues(alpha: 0.10), borderRadius: BorderRadius.circular(20), border: Border.all(color: c.withValues(alpha: 0.35))),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        if (icon != null) ...[Icon(icon, size: 13, color: c), const SizedBox(width: 4)],
        Flexible(child: Text(text, style: TextStyle(fontSize: 12, color: c), overflow: TextOverflow.ellipsis)),
      ]),
    );
    final w = onTap == null
        ? body
        : InkWell(borderRadius: BorderRadius.circular(20), onTap: onTap, child: Padding(padding: const EdgeInsets.symmetric(vertical: 6), child: body));
    return tooltip == null ? w : Tooltip(message: tooltip!, child: w);
  }
}

/// A plan limit bar (5h / week) of the usage panel.
class LimitBar extends StatelessWidget {
  const LimitBar(this.label, this.limit, {super.key});
  final String label;
  final Json limit;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final resetsAt = limit['resetsAt'];
    final reset = resetsAt is num && resetsAt <= DateTime.now().millisecondsSinceEpoch;
    final pct = reset ? 0 : (limit['usedPercent'] is num ? (limit['usedPercent'] as num).round().clamp(0, 100) : 0);
    final mins = limit['windowMinutes'];
    final win = mins is num && mins > 0 ? (mins >= 1440 ? '${(mins / 1440).round()}d' : '${(mins / 60).round()}h') : label;
    final color = pct >= 90 ? nx.bad : (pct >= 70 ? nx.warn : nx.good);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Row(children: [
        SizedBox(width: 34, child: Text(win, style: TextStyle(fontSize: 12, color: nx.muted))),
        Expanded(
          child: ClipRRect(
            borderRadius: BorderRadius.circular(4),
            child: LinearProgressIndicator(value: pct / 100, minHeight: 6, color: color, backgroundColor: nx.line),
          ),
        ),
        const SizedBox(width: 8),
        SizedBox(width: 38, child: Text(reset ? '–' : '$pct%', textAlign: TextAlign.end, style: const TextStyle(fontSize: 12))),
      ]),
    );
  }
}

/// Like a plain call, for what may need root on the server (git of an agent that runs as another user): when the
/// server answers "needs sudo" (403), the sudo password is asked for, given to the server (POST /api/local/sudo,
/// kept in its memory only) and the call made again (web/js/sudo.js apiSudo).
Future<T> withSudo<T>(BuildContext context, Future<T> Function() action) async {
  for (var attempt = 0;; attempt++) {
    try {
      return await action();
    } on ApiError catch (e) {
      if (e.status != 403 || attempt >= 3 || !context.mounted) rethrow;
      final local = asMap(AppState.instance.events['local']);
      if (local['root'] == true || local['hasSudo'] == false) rethrow;
      var note = e.message;
      for (;;) {
        if (!context.mounted) rethrow;
        final pw = await prompt(context, 'sudo password', hint: 'password of ${str(local['user']).isEmpty ? 'your user' : local['user']} on the server', obscure: true);
        if (pw == null || pw.isEmpty || !context.mounted) throw ApiError('Cancelled: this needs root. ($note)', status: 403);
        try {
          await apiOf(context).post('/api/local/sudo', {'password': pw});
          break;
        } on ApiError catch (e2) {
          note = e2.message;
          if (context.mounted) toast(context, note, error: true);
        }
      }
    }
  }
}
