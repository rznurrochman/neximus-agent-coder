// The Git menu (web/js/gitk/menu.js): the repositories (every agent's folder, plus folders added or cloned here),
// the GitHub account, and one repository's view (git_repo.dart): beside the list on a wide screen, its own page on
// a phone.
import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import '../code/dev_common.dart';
import 'git_models.dart';
import 'git_repo.dart';

class GitPage extends StatefulWidget {
  const GitPage({super.key});
  @override
  State<GitPage> createState() => _GitPageState();
}

class _GitPageState extends State<GitPage> {
  Map<String, dynamic>? _repos;
  Object? _error;
  String _filter = '';
  String? _selected;
  bool _loading = true;
  /// the open repositories (kept while the menu is open)
  final Map<String, GitRepo> _open = {};

  @override
  void initState() {
    super.initState();
    githubStatus.addListener(_gh);
    gitSudoAsker = (message) => askGitSudo(context, message);
    _selected = Prefs.str('git.repo');
    _load();
  }

  void _gh() {
    if (mounted) setState(() {});
  }

  @override
  void dispose() {
    githubStatus.removeListener(_gh);
    gitSudoAsker = null;
    for (final r in _open.values) {
      r.dispose();
    }
    super.dispose();
  }

  List<Map<String, dynamic>> get _agents => asList(_repos?['agents']).map(asMap).toList();
  List<Map<String, dynamic>> get _custom => asList(_repos?['custom']).map(asMap).toList();
  Map<String, dynamic>? _repo(String id) => [..._agents, ..._custom].where((r) => r['id'] == id).firstOrNull;

  void _take(Map<String, dynamic> r) {
    _repos = r;
    githubStatus.value = asMap(r['github']);
  }

  Future<void> _load() async {
    try {
      final r = asMap(await gitRequest(apiOf(context), 'GET', '/api/git/repos'));
      if (!mounted) return;
      setState(() {
        _take(r);
        _error = null;
        _loading = false;
        if (_selected != null && _repo(_selected!) == null) _selected = null;
      });
      _reopen();
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = e;
          _loading = false;
        });
      }
    }
  }

  bool _reopened = false;

  /// The repository open last time (Prefs 'git.repo'): beside the list on a wide screen, pushed again on a phone.
  void _reopen() {
    if (_reopened) return;
    _reopened = true;
    final r = _selected == null ? null : _repo(_selected!);
    if (r == null || !mounted || MediaQuery.sizeOf(context).width >= 720) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && TickerMode.valuesOf(context).enabled) _openRepo(r, false);
    });
  }

  void _remember(String? id) => Prefs.setStr('git.repo', id);

  GitRepo _repoOf(Map<String, dynamic> r) {
    final id = str(r['id']);
    final g = _open.putIfAbsent(id, () => GitRepo(apiOf(context), id, str(r['name']), worktreeOf: r['worktreeOf'] == null ? null : str(r['worktreeOf'])));
    g.name = str(r['name']);
    return g;
  }

  void _openRepo(Map<String, dynamic> r, bool wide) {
    _remember(str(r['id']));
    if (wide) {
      setState(() => _selected = str(r['id']));
      return;
    }
    _selected = str(r['id']);
    final g = _repoOf(r);
    Navigator.of(context)
        .push(MaterialPageRoute(
          builder: (_) => Scaffold(
            appBar: AppBar(title: Text(str(r['name']), overflow: TextOverflow.ellipsis)),
            body: SafeArea(top: false, child: GitRepoView(repo: g)),
          ),
        ))
        // (closed by hand: the list shows next time)
        .then((_) {
      if (mounted && MediaQuery.sizeOf(context).width < 720) {
        _selected = null;
        _remember(null);
      }
    });
  }

  Future<void> _remove(Map<String, dynamic> r) async {
    if (!await confirm(context, 'Remove ${r['name']}?', message: 'It leaves this list; the folder ${r['folder']} and its repository stay as they are.', ok: 'Remove', danger: true)) return;
    if (!mounted) return;
    final res = await run(context, () => gitRequest(apiOf(context), 'DELETE', '/api/git/repos/${Uri.encodeComponent(str(r['id']))}'));
    if (res != null && mounted) {
      setState(() {
        _take(asMap(res));
        _open.remove(str(r['id']))?.dispose();
        if (_selected == r['id']) {
          _selected = null;
          _remember(null);
        }
      });
    }
  }

  Future<void> _add() async {
    final res = await Navigator.of(context).push<Map<String, dynamic>>(MaterialPageRoute(fullscreenDialog: true, builder: (_) => const _AddRepoPage()));
    if (res == null || !mounted) return;
    setState(() => _take(res));
    final repo = asMap(res['repo']);
    if (repo.isNotEmpty) _openRepo(repo, MediaQuery.sizeOf(context).width >= 720);
  }

  Future<void> _github() async {
    await githubDialog(context);
    if (mounted) setState(() {});
  }

  @override
  Widget build(BuildContext context) {
    return NxPage(
      title: 'Git',
      actions: [
        PageAction(Icons.add, 'Add a repository', _add, primary: true),
        PageAction(Icons.hub_outlined, 'GitHub', _github),
        PageAction(Icons.refresh, 'Refresh', () {
          setState(() => _loading = _repos == null);
          _load();
        }),
      ],
      body: LayoutBuilder(builder: (context, c) {
        final wide = c.maxWidth >= 720;
        final list = _list(wide);
        if (!wide) return list;
        final sel = _selected == null ? null : _repo(_selected!);
        return Row(children: [
          SizedBox(width: c.maxWidth >= 1100 ? 340 : 290, child: list),
          const VerticalDivider(width: 1),
          Expanded(
            child: sel == null
                ? EmptyState(
                    icon: Icons.merge_type,
                    title: 'Git',
                    message: 'Pick a repository: the folder of an agent, or one you add (open a folder or clone from a URL).',
                    action: FilledButton.icon(onPressed: _add, icon: const Icon(Icons.add), label: const Text('Add a repository')),
                  )
                : GitRepoView(key: ValueKey(_selected), repo: _repoOf(sel)),
          ),
        ]);
      }),
    );
  }

  Widget _list(bool wide) {
    final nx = Nx.of(context);
    if (_loading && _repos == null) return const LoadingView();
    if (_error != null && _repos == null) return ErrorView(error: _error!, onRetry: _load);
    final f = _filter.toLowerCase();
    bool match(Map<String, dynamic> r) => f.isEmpty || str(r['name']).toLowerCase().contains(f) || str(r['folder']).toLowerCase().contains(f);
    final agents = _agents.where(match).toList();
    final custom = _custom.where(match).toList();
    Widget tile(Map<String, dynamic> r, bool agent) {
      final sel = wide && _selected == r['id'];
      return ListTile(
        selected: sel,
        selectedTileColor: nx.accentSoft,
        leading: CircleAvatar(
          radius: 18,
          backgroundColor: (agent ? nx.accent : nx.warn).withValues(alpha: 0.16),
          child: Icon(agent ? Icons.smart_toy_outlined : Icons.merge_type, size: 18, color: agent ? nx.accent2 : nx.warn),
        ),
        title: Text(str(r['name']), overflow: TextOverflow.ellipsis),
        subtitle: Text(str(r['folder']), overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 12, color: nx.muted)),
        trailing: agent ? null : IconButton(icon: const Icon(Icons.close), tooltip: 'Remove from this list (the folder stays)', onPressed: () => _remove(r)),
        onTap: () => _openRepo(r, wide),
        onLongPress: () => showActions(context, title: str(r['name']), actions: [
              PageAction(Icons.open_in_new, 'Open', () => _openRepo(r, wide)),
              PageAction(Icons.drive_folder_upload_outlined, 'Show the folder in Files', () => Shell.open(context, 'files', target: str(r['folder']))),
              if (agent && str(r['agentId']).isNotEmpty) PageAction(Icons.smart_toy_outlined, 'Open the agent', () => Shell.open(context, 'agents', target: str(r['agentId']))),
              PageAction(Icons.copy, 'Copy the folder', () => copyText(context, str(r['folder']))),
              if (!agent) PageAction(Icons.close, 'Remove from this list', () => _remove(r), primary: true),
            ]),
      );
    }

    Widget head(String t) => Padding(padding: const EdgeInsets.fromLTRB(16, 14, 16, 4), child: Text(t.toUpperCase(), style: TextStyle(fontSize: 12, letterSpacing: 0.8, color: nx.muted, fontWeight: FontWeight.w600)));
    final gh = githubStatus.value;
    return RefreshIndicator(
      onRefresh: _load,
      child: ListView(children: [
        Padding(padding: const EdgeInsets.fromLTRB(12, 10, 12, 0), child: SearchField(hint: 'Filter repositories', onChanged: (v) => setState(() => _filter = v))),
        if (_repos?['git'] == false) const Note('git was not found on the server. Install it and restart Neximus.', error: true),
        head('Agents'),
        if (agents.isEmpty) const Note('No agents yet.'),
        for (final r in agents) tile(r, true),
        head('Repositories'),
        if (custom.isEmpty) const Note('Open a folder or clone a repository with + (Add a repository).'),
        for (final r in custom) tile(r, false),
        const Divider(height: 24),
        ListTile(
          leading: Icon(Icons.hub_outlined, color: gh['connected'] == true ? nx.good : nx.text2),
          title: Text(gh['connected'] == true ? str(gh['login']) : 'Connect GitHub'),
          subtitle: Text(gh['connected'] == true ? 'GitHub connected' : 'Pull requests, HTTPS push / pull', style: TextStyle(fontSize: 12, color: nx.muted)),
          onTap: _github,
        ),
        const Gap(20),
      ]),
    );
  }
}

/// Connects the GitHub account (a personal access token), or disconnects it.
Future<void> githubDialog(BuildContext context) async {
  final s = githubStatus.value;
  if (s['connected'] == true) {
    final ok = await confirm(context, 'GitHub',
        message: 'Connected as ${s['login']}${str(s['name']).isEmpty ? '' : ' (${s['name']})'}. The token is kept encrypted on the server; it is used for pull requests and for push / pull / fetch over HTTPS to github.com.',
        ok: 'Disconnect',
        danger: true);
    if (!ok || !context.mounted) return;
    final r = await run(context, () => gitRequest(apiOf(context), 'DELETE', '/api/git/github'));
    if (r != null) githubStatus.value = asMap(r);
    return;
  }
  final token = TextEditingController();
  final r = await showForm<Map<String, dynamic>>(context, title: 'Connect GitHub', builder: (ctx) {
    var busy = false;
    String? error;
    return StatefulBuilder(builder: (ctx, set) {
      final nx = Nx.of(ctx);
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text('Paste a GitHub personal access token. Neximus keeps it encrypted on the server and uses it for pull requests, and for push / pull / fetch over HTTPS to github.com.', style: TextStyle(color: nx.text2)),
        const Gap(12),
        TextField(controller: token, obscureText: true, autocorrect: false, decoration: const InputDecoration(labelText: 'Token', hintText: 'github_pat_… or ghp_…')),
        const Gap(8),
        Text('Make one at github.com › Settings › Developer settings › Personal access tokens. A fine-grained token needs: Contents read & write, Pull requests read & write, Commit statuses and Checks read. A classic token needs the repo scope.',
            style: TextStyle(color: nx.muted, fontSize: 12)),
        TextButton(onPressed: () => openLink(ctx, 'https://github.com/settings/personal-access-tokens/new'), child: const Text('Open github.com')),
        if (error != null) Text(error!, style: TextStyle(color: nx.bad)),
        const Gap(8),
        Align(
          alignment: Alignment.centerRight,
          child: FilledButton(
            onPressed: busy
                ? null
                : () async {
                    set(() => busy = true);
                    try {
                      final res = asMap(await gitRequest(apiOf(ctx), 'PUT', '/api/git/github', body: {'token': token.text.trim()}));
                      if (ctx.mounted) Navigator.pop(ctx, res);
                    } catch (e) {
                      set(() {
                        busy = false;
                        error = '$e';
                      });
                    }
                  },
            child: const Text('Connect'),
          ),
        ),
      ]);
    });
  });
  if (r != null) {
    githubStatus.value = r;
    if (context.mounted) toast(context, 'GitHub connected as ${r['login']}');
  }
}

/// Open a folder of the server, or clone a repository: the new list (with `repo`), or null.
class _AddRepoPage extends StatefulWidget {
  const _AddRepoPage();
  @override
  State<_AddRepoPage> createState() => _AddRepoPageState();
}

class _AddRepoPageState extends State<_AddRepoPage> {
  bool _clone = false;
  bool _busy = false;
  String? _error;
  final _folder = TextEditingController();
  final _url = TextEditingController();
  final _parent = TextEditingController();
  final _name = TextEditingController();

  @override
  void dispose() {
    for (final c in [_folder, _url, _parent, _name]) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _browse(TextEditingController c) async {
    final f = await pickServerFolder(context, start: c.text.trim());
    if (f != null) setState(() => c.text = f);
  }

  Future<void> _go() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final api = apiOf(context);
      final r = _clone
          ? await gitRequest(api, 'POST', '/api/git/clone', body: {'url': _url.text.trim(), 'parent': _parent.text.trim(), 'name': _name.text.trim()})
          : await gitRequest(api, 'POST', '/api/git/repos', body: {'folder': _folder.text.trim()});
      if (mounted) Navigator.pop(context, asMap(r));
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    Widget folderField(TextEditingController c, String label, String hint) => Row(children: [
          Expanded(child: TextField(controller: c, autocorrect: false, style: const TextStyle(fontFamily: mono, fontSize: 13), decoration: InputDecoration(labelText: label, hintText: hint))),
          IconButton(icon: const Icon(Icons.folder_open), tooltip: 'Browse…', onPressed: () => _browse(c)),
        ]);
    return Scaffold(
      appBar: AppBar(title: const Text('Add a repository')),
      body: SafeArea(
        top: false,
        child: ListView(padding: const EdgeInsets.all(16), children: [
          SegmentedButton<bool>(
            segments: const [
              ButtonSegment(value: false, label: Text('Open a folder'), icon: Icon(Icons.folder_outlined)),
              ButtonSegment(value: true, label: Text('Clone'), icon: Icon(Icons.download_outlined)),
            ],
            selected: {_clone},
            onSelectionChanged: (s) => setState(() => _clone = s.first),
          ),
          const Gap(16),
          if (!_clone) ...[
            folderField(_folder, 'Folder', '/home/me/projects/app'),
            const Gap(8),
            Text('A folder that is not a repository yet can be initialized after it is added.', style: TextStyle(color: nx.muted, fontSize: 13)),
          ] else ...[
            TextField(controller: _url, autocorrect: false, decoration: const InputDecoration(labelText: 'Repository URL', hintText: 'https://github.com/me/app.git or git@github.com:me/app.git')),
            const Gap(12),
            folderField(_parent, 'Clone into this folder', '/home/me/projects'),
            const Gap(12),
            TextField(controller: _name, autocorrect: false, decoration: const InputDecoration(labelText: 'New folder name (optional)', hintText: 'from the URL')),
            const Gap(8),
            Text('Private GitHub repositories clone over HTTPS with the connected GitHub token, or over SSH with the keys of the server.', style: TextStyle(color: nx.muted, fontSize: 13)),
          ],
          if (_error != null) Padding(padding: const EdgeInsets.only(top: 12), child: Text(_error!, style: TextStyle(color: nx.bad))),
          const Gap(20),
          FilledButton.icon(
            onPressed: _busy ? null : _go,
            icon: _busy ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : Icon(_clone ? Icons.download : Icons.add),
            label: Text(_clone ? 'Clone' : 'Add'),
          ),
        ]),
      ),
    );
  }
}
