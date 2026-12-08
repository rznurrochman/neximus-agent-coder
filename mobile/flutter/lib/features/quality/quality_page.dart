// Quality (web/js/quality.js, src/server/pages_dev/quality.rs): for one project folder of the server, its dependencies
// (outdated ones, advisories; updates run in the "quality" terminal), a secret scanner with a git pre-commit hook,
// its GitHub Actions runs (gh: jobs, logs, rerun, cancel, workflow_dispatch; act locally) and its linters and tests.
// The long checks are jobs of the server (/api/dev/jobs); the page terminal is /ws/dev/term?id=quality.
import 'package:flutter/material.dart';

import '../../core/prefs.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../../shell/home.dart';
import '../code/dev_common.dart';
import '../code/remember_tab.dart';
import 'quality_ci.dart';
import 'quality_common.dart';
import 'quality_lint.dart';

/// What the tabs keep while the page is open (results, running jobs and their status lines), per project folder.
class QualityState extends ChangeNotifier {
  String folder = '';
  bool _disposed = false;

  Map<String, dynamic>? deps;
  DevJob? depJob;
  String depStatus = 'Press Check: Neximus asks the package managers of the project (Cargo, npm / pnpm / yarn, pip, Composer, Go).';

  Map<String, dynamic>? sec;
  DevJob? secJob;
  String secStatus = 'Press Scan to look for secrets in the project.';
  bool secHistory = false, secExt = false;

  Map<String, dynamic>? lint;
  DevJob? lintJob;
  String lintStatus = '';

  void setFolder(String f) {
    for (final j in [depJob, secJob, lintJob]) {
      j?.stop();
      j?.cancel();
    }
    folder = f;
    deps = sec = lint = null;
    depJob = secJob = lintJob = null;
    depStatus = 'Press Check: Neximus asks the package managers of the project (Cargo, npm / pnpm / yarn, pip, Composer, Go).';
    secStatus = 'Press Scan to look for secrets in the project.';
    lintStatus = '';
    changed();
  }

  void changed() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    // (the jobs keep running on the server; the page just stops following them)
    for (final j in [depJob, secJob, lintJob]) {
      j?.cancel();
    }
    super.dispose();
  }
}

/// Runs a call whose program runs in the "quality" terminal, then shows the terminal.
Future<void> qualityInTerm(BuildContext context, QualityState q, String path, Map<String, dynamic> body) async {
  final api = apiOf(context);
  final r = await run(context, () => api.post(path, {'folder': q.folder, ...body}));
  if (r != null && context.mounted) await openQualityTerminal(context);
}

Future<void> openQualityTerminal(BuildContext context) =>
    openDevTerminal(context, 'quality', title: 'Quality terminal', idleText: 'updates, act and gh auth login run here');

class QualityPage extends StatefulWidget {
  const QualityPage({super.key});

  @override
  State<QualityPage> createState() => _QualityPageState();
}

class _QualityPageState extends State<QualityPage> {
  final q = QualityState();
  DevProjects? _projects;

  @override
  void initState() {
    super.initState();
    _loadProjects();
  }

  @override
  void dispose() {
    q.dispose();
    super.dispose();
  }

  Future<void> _loadProjects() async {
    try {
      final p = await DevProjects.load(apiOf(context), '/api/quality/projects');
      if (!mounted) return;
      setState(() {
        _projects = p;
        if (q.folder.isEmpty) {
          // the project open last time on this phone (when the server still offers it), else the server's
          final saved = Prefs.str('quality.folder') ?? '';
          final known = saved.isNotEmpty && (saved == p.current || p.list.any((x) => x.folder == saved));
          q.folder = known ? saved : (p.current.isNotEmpty ? p.current : (p.list.isNotEmpty ? p.list.first.folder : ''));
        }
      });
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _choose() async {
    final f = await pickProject(context, projects: _projects?.list ?? const [], current: q.folder);
    if (f == null || f == q.folder || !mounted) return;
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/quality/folder', {'folder': f}));
    if (r == null || !mounted) return;
    setState(() => q.setFolder(str(asMap(r)['folder']).isEmpty ? f : str(asMap(r)['folder'])));
    Prefs.setStr('quality.folder', q.folder);
    _loadProjects();
  }

  @override
  Widget build(BuildContext context) {
    final label = q.folder.isEmpty ? '' : (_projects?.labelOf(q.folder) ?? q.folder);
    return NxPage(
      title: 'Quality',
      tabs: const [Tab(text: 'Dependencies'), Tab(text: 'Secrets'), Tab(text: 'CI'), Tab(text: 'Lint & test')],
      actions: [
        PageAction(Icons.terminal, 'Terminal', () => openQualityTerminal(context), primary: true),
        PageAction(Icons.folder_open, 'Project', _choose),
        if (q.folder.isNotEmpty) PageAction(Icons.drive_folder_upload_outlined, 'Show the project in Files', () => Shell.open(context, 'files', target: q.folder)),
      ],
      body: RememberTab(
        prefKey: 'quality.tab',
        child: Column(children: [
        ProjectChip(label: label, onTap: _choose),
        const Divider(height: 1),
        Expanded(
          child: q.folder.isEmpty
              ? EmptyState(
                  icon: Icons.folder_open,
                  title: 'Choose a project',
                  message: 'An agent\'s folder, or any folder of the server.',
                  action: FilledButton(onPressed: _choose, child: const Text('Choose…')),
                )
              : TabBarView(key: ValueKey(q.folder), children: [DepsTab(q: q), SecretsTab(q: q), CiTab(q: q), LintTab(q: q)]),
        ),
      ]),
      ),
    );
  }
}

// ---------------------------------------------------------------- dependencies

const _showOptions = ['Outdated and vulnerable', 'Vulnerable only', 'Major updates', 'Compatible updates', 'Direct dependencies'];

class DepsTab extends StatefulWidget {
  const DepsTab({super.key, required this.q});
  final QualityState q;
  @override
  State<DepsTab> createState() => _DepsTabState();
}

class _DepsTabState extends State<DepsTab> {
  int _show = 0;
  String _filter = '';

  QualityState get q => widget.q;

  Future<void> _check() async {
    if (q.depJob != null) return;
    final api = apiOf(context);
    final folder = q.folder;
    try {
      final r = asMap(await api.post('/api/quality/deps', {'folder': folder}));
      if (r['none'] != null) {
        q.depStatus = str(r['none']);
        q.changed();
        return;
      }
      q.depStatus = 'Checking ${asList(r['ecos']).join(', ')}…';
      final job = DevJob(api, str(r['job']), onProgress: (p) {
        if (q.folder != folder) return;
        q.depStatus = 'Checking ${str(asMap(p)['checking'])}…';
        q.changed();
      });
      q.depJob = job;
      q.changed();
      final end = await job.done;
      if (q.depJob != job) return;
      if (end.error != null) {
        q.depStatus = end.error!;
      } else {
        final res = asMap(end.result);
        q.deps = res;
        final pkgs = asList(res['pkgs']).map(asMap).toList();
        final out = pkgs.where((p) => p['outdated'] == true).length;
        final vul = pkgs.where((p) => asList(p['advisories']).isNotEmpty).length;
        q.depStatus = '${asList(res['ecos']).join(', ')}: ${plural(pkgs.length, 'package')} listed · $out outdated · $vul with advisories';
      }
      q.depJob = null;
    } catch (e) {
      if (q.folder == folder) q.depStatus = '$e';
      q.depJob = null;
    }
    q.changed();
  }

  bool _keep(Map<String, dynamic> p) {
    final f = _filter.toLowerCase();
    if (f.isNotEmpty && !str(p['name']).toLowerCase().contains(f)) return false;
    final adv = asList(p['advisories']).isNotEmpty;
    switch (_show) {
      case 0:
        return p['outdated'] == true || adv;
      case 1:
        return adv;
      case 2:
        return p['kind'] == 'major';
      case 3:
        return p['compatible'] == true;
      default:
        return p['direct'] == true;
    }
  }

  Future<void> _update(Map<String, dynamic> p, bool latest) async {
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/quality/deps/update', {'folder': q.folder, 'index': p['index'], 'latest': latest, 'dry': true}));
    if (r == null || !mounted) return;
    final command = str(asMap(r)['command']);
    if (latest &&
        !await confirm(context, 'Major update',
            message: '${p['name']} ${p['current']} → ${p['latest']} is a major update: it may break the build, and the manifest is changed.\n\n$command', ok: 'Update')) {
      return;
    }
    if (mounted) await qualityInTerm(context, q, '/api/quality/deps/update', {'index': p['index'], 'latest': latest});
  }

  Future<void> _bulk(String what) async {
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/quality/deps/update', {'folder': q.folder, what: true, 'dry': true}));
    if (r == null || !mounted) return;
    final cmd = str(asMap(r)['command']);
    final ok = what == 'all'
        ? await confirm(context, 'Update all compatible', message: 'Every update the manifests allow (no major version), in the terminal:\n\n$cmd', ok: 'Update')
        : await confirm(context, 'Audit fix', message: 'Apply the fixes of the advisories (compatible versions only):\n\n$cmd', ok: 'Run');
    if (ok && mounted) await qualityInTerm(context, q, '/api/quality/deps/update', {what: true});
  }

  void _detail(Map<String, dynamic> p) {
    showModalBottomSheet(
      context: context,
      useSafeArea: true,
      showDragHandle: true,
      isScrollControlled: true,
      builder: (ctx) {
        final nx = Nx.of(ctx);
        final advs = asList(p['advisories']).map(asMap).toList();
        return ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.85),
          child: ListView(shrinkWrap: true, padding: const EdgeInsets.fromLTRB(16, 0, 16, 20), children: [
            Text(str(p['name']), style: Theme.of(ctx).textTheme.titleLarge),
            const SizedBox(height: 4),
            Text('${p['eco']} · ${p['current']} → ${str(p['latest']).isNotEmpty ? p['latest'] : p['wanted']}', style: TextStyle(color: nx.text2, fontFamily: mono, fontSize: 12.5)),
            const SizedBox(height: 10),
            Wrap(spacing: 8, runSpacing: 8, children: [
              if (p['compatible'] == true)
                FilledButton.tonalIcon(
                  icon: const Icon(Icons.upgrade),
                  label: Text('Update to ${p['wanted']}'),
                  onPressed: () {
                    Navigator.pop(ctx);
                    _update(p, false);
                  },
                ),
              if (p['kind'] == 'major')
                OutlinedButton.icon(
                  icon: const Icon(Icons.rocket_launch_outlined),
                  label: Text('To latest ${p['latest']}'),
                  onPressed: () {
                    Navigator.pop(ctx);
                    _update(p, true);
                  },
                ),
            ]),
            const SizedBox(height: 12),
            if (advs.isEmpty) Text('No advisory.', style: TextStyle(color: nx.muted)),
            for (final a in advs)
              Card(
                margin: const EdgeInsets.symmetric(vertical: 5),
                child: Padding(
                  padding: const EdgeInsets.all(12),
                  child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                    Wrap(spacing: 8, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
                      Pill(str(a['severity']), color: sevColor(ctx, str(a['severity']))),
                      SelectableText(str(a['id']), style: const TextStyle(fontWeight: FontWeight.w600)),
                    ]),
                    const SizedBox(height: 6),
                    Text(str(a['title'])),
                    if (str(a['fixed']).isNotEmpty) Text('Fixed in ${a['fixed']}', style: TextStyle(color: nx.muted, fontSize: 12.5)),
                    if (str(a['url']).isNotEmpty)
                      TextButton.icon(
                        style: TextButton.styleFrom(padding: EdgeInsets.zero),
                        icon: const Icon(Icons.open_in_new, size: 16),
                        label: Text(str(a['url']), overflow: TextOverflow.ellipsis),
                        onPressed: () => openLink(ctx, str(a['url'])),
                      ),
                  ]),
                ),
              ),
          ]),
        );
      },
    );
  }

  Widget _card(Map<String, dynamic> p) {
    final nx = Nx.of(context);
    final advs = asList(p['advisories']);
    final worst = str(p['worst']);
    final kind = str(p['kind']);
    return Card(
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: () => _detail(p),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(14, 10, 8, 10),
          child: Row(children: [
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(str(p['name']), style: const TextStyle(fontWeight: FontWeight.w600), overflow: TextOverflow.ellipsis),
                const SizedBox(height: 2),
                Text('${p['current']} → ${p['wanted']}${str(p['latest']).isNotEmpty && p['latest'] != p['wanted'] ? '  ·  latest ${p['latest']}' : ''}',
                    style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text2), overflow: TextOverflow.ellipsis, maxLines: 2),
                const SizedBox(height: 6),
                Wrap(spacing: 6, runSpacing: 4, children: [
                  Pill(str(p['eco']), color: nx.muted),
                  if (kind != 'none' && kind.isNotEmpty) Pill(kind, color: kind == 'major' ? nx.warn : nx.accent2),
                  if (worst.isNotEmpty) Pill('$worst · ${advs.length}', color: sevColor(context, worst), icon: Icons.shield_outlined),
                  if (p['direct'] != true) Pill('indirect', color: nx.muted),
                  if (p['dev'] == true) Pill('dev', color: nx.muted),
                ]),
              ]),
            ),
            if (p['compatible'] == true)
              IconButton(icon: const Icon(Icons.upgrade), tooltip: 'Update', onPressed: () => _update(p, false))
            else if (kind == 'major')
              IconButton(icon: const Icon(Icons.rocket_launch_outlined), tooltip: 'To latest', onPressed: () => _update(p, true)),
          ]),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: q,
      builder: (context, _) {
        final r = q.deps;
        final running = q.depJob != null;
        final pkgs = r == null ? <Map<String, dynamic>>[] : asList(r['pkgs']).map(asMap).where(_keep).toList();
        final notes = r == null ? const [] : asList(r['notes']).map(asMap).toList();
        return CustomScrollView(slivers: [
          SliverToBoxAdapter(
            child: ActionStrip(children: [
              running
                  ? FilledButton.icon(
                      style: FilledButton.styleFrom(backgroundColor: Nx.of(context).bad),
                      icon: const Icon(Icons.stop),
                      label: const Text('Stop'),
                      onPressed: () => q.depJob?.stop(),
                    )
                  : FilledButton.icon(icon: const Icon(Icons.refresh), label: const Text('Check'), onPressed: _check),
              OutlinedButton(onPressed: running || r == null ? null : () => _bulk('all'), child: const Text('Update all compatible')),
              if (r?['fix'] == true) OutlinedButton(onPressed: running ? null : () => _bulk('fix'), child: const Text('Audit fix')),
            ]),
          ),
          SliverToBoxAdapter(
            child: FilterRow(children: [
              ChoiceField(label: 'Show', options: _showOptions, index: _show, onChanged: (i) => setState(() => _show = i)),
              SearchField(hint: 'Filter packages', onChanged: (v) => setState(() => _filter = v)),
            ]),
          ),
          SliverToBoxAdapter(
            child: Row(children: [
              if (running) const Padding(padding: EdgeInsets.only(left: 14), child: SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2))),
              Expanded(child: Note(q.depStatus)),
            ]),
          ),
          for (final n in notes)
            SliverToBoxAdapter(child: Note('${n['eco']}: ${n['text']}${str(n['hint']).isNotEmpty ? '  ·  ${n['hint']}' : ''}', error: n['error'] == true)),
          if (r != null && pkgs.isEmpty) const SliverToBoxAdapter(child: Note('Nothing to show with this filter.', padding: EdgeInsets.all(16))),
          SliverList.builder(itemCount: pkgs.length, itemBuilder: (_, i) => _card(pkgs[i])),
          const SliverToBoxAdapter(child: SizedBox(height: 24)),
        ]);
      },
    );
  }
}

// ---------------------------------------------------------------- secrets

class SecretsTab extends StatefulWidget {
  const SecretsTab({super.key, required this.q});
  final QualityState q;
  @override
  State<SecretsTab> createState() => _SecretsTabState();
}

class _SecretsTabState extends State<SecretsTab> {
  String _filter = '';
  Map<String, dynamic>? _hook;
  String? _hookError;

  QualityState get q => widget.q;

  @override
  void initState() {
    super.initState();
    _loadHook();
  }

  Future<void> _loadHook() async {
    try {
      final h = asMap(await apiOf(context).get('/api/quality/hook', query: {'folder': q.folder}));
      if (mounted) {
        setState(() {
          _hook = h;
          _hookError = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _hookError = '$e');
    }
  }

  Future<void> _scan() async {
    if (q.secJob != null) return;
    final api = apiOf(context);
    final folder = q.folder;
    try {
      final r = asMap(await api.post('/api/quality/secrets', {'folder': folder, 'history': q.secHistory, 'ext': q.secExt}));
      q.secStatus = 'Scanning…';
      final job = DevJob(api, str(r['job']), onProgress: (p) {
        if (q.folder != folder) return;
        q.secStatus = str(asMap(p)['text']);
        q.changed();
      });
      q.secJob = job;
      q.changed();
      final end = await job.done;
      if (q.secJob != job) return;
      if (end.error != null) {
        q.secStatus = end.error!;
      } else {
        final res = asMap(end.result);
        q.sec = res;
        final n = asList(res['findings']).length;
        var text = n > 0 ? '${plural(n, 'possible secret')} found: rotate what is real, ignore what is not.' : 'No secrets found.';
        if (res['stopped'] == true) text = 'Stopped. $text';
        final ignored = intOf(res['ignored']);
        if (ignored > 0) text += '  ·  $ignored allowlist entr${ignored == 1 ? 'y' : 'ies'}';
        for (final note in asList(res['notes'])) {
          text += '  ·  $note';
        }
        q.secStatus = text;
      }
      q.secJob = null;
    } catch (e) {
      if (q.folder == folder) q.secStatus = '$e';
      q.secJob = null;
    }
    q.changed();
  }

  Future<void> _ignore(Map<String, dynamic> x) async {
    final api = apiOf(context);
    final r = await run(context, () => api.post('/api/quality/secrets/ignore', {'folder': q.folder, 'index': x['index']}), done: 'Added to .neximus-secrets-ignore');
    if (r == null) return;
    final sec = q.sec;
    if (sec != null) {
      sec['findings'] = asList(sec['findings']).where((f) => asMap(f)['index'] != x['index']).toList();
      q.changed();
    }
  }

  Future<void> _hookAction(String action) async {
    final h = _hook ?? const {};
    if (action == 'install' &&
        h['foreign'] == true &&
        !await confirm(context, 'A pre-commit hook is already there',
            message: 'It belongs to another tool (husky, pre-commit, a script…). Keep it and run it after the secret scan?', ok: 'Install')) {
      return;
    }
    if (action == 'remove' &&
        mounted &&
        !await confirm(context, 'Remove the pre-commit hook', message: 'Commits are no longer scanned for secrets (a hook that was there before is put back).', ok: 'Remove', danger: true)) {
      return;
    }
    if (!mounted) return;
    final api = apiOf(context);
    await run(context, () => api.post('/api/quality/hook', {'folder': q.folder, 'action': action}), done: action == 'install' ? 'Pre-commit hook installed' : 'Pre-commit hook removed');
    _loadHook();
  }

  Future<void> _allowlist() async {
    final api = apiOf(context);
    final a = await run(context, () => api.get('/api/quality/allowlist', query: {'folder': q.folder}));
    if (a == null || !mounted) return;
    final m = asMap(a);
    final folder = q.folder;
    await editText(
      context,
      title: str(m['file']),
      initial: str(m['text']),
      note: 'What is not a secret: fingerprints, paths (globs) and rules, one per line, shared with the team.',
      onSave: (t) => api.put('/api/quality/allowlist?folder=${Uri.encodeQueryComponent(folder)}', {'text': t}),
    );
  }

  Widget _hookCard() {
    final nx = Nx.of(context);
    final h = _hook;
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(14, 10, 10, 8),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Row(children: [
            Icon(Icons.security, size: 18, color: h?['ours'] == true ? nx.good : nx.muted),
            const SizedBox(width: 8),
            const Text('Pre-commit hook', style: TextStyle(fontWeight: FontWeight.w600)),
          ]),
          const SizedBox(height: 4),
          Text(_hookError ?? (h == null ? '…' : str(h['text'])), style: TextStyle(color: _hookError != null ? nx.bad : nx.text2, fontSize: 13)),
          Wrap(spacing: 8, children: [
            TextButton(onPressed: h?['install'] == true ? () => _hookAction('install') : null, child: Text(h?['ours'] == true ? 'Reinstall' : 'Install')),
            if (h?['remove'] == true) TextButton(style: TextButton.styleFrom(foregroundColor: nx.bad), onPressed: () => _hookAction('remove'), child: const Text('Remove')),
            TextButton(onPressed: _allowlist, child: const Text('Allowlist')),
          ]),
        ]),
      ),
    );
  }

  Widget _finding(Map<String, dynamic> x) {
    final nx = Nx.of(context);
    final commit = str(x['commit']);
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(14, 10, 8, 6),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(str(x['title']), style: const TextStyle(fontWeight: FontWeight.w600)),
                const SizedBox(height: 2),
                Text('${x['file']}:${x['line']}${commit.isNotEmpty ? '  @${commit.length > 8 ? commit.substring(0, 8) : commit}' : ''}',
                    style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text2), maxLines: 3, overflow: TextOverflow.ellipsis),
              ]),
            ),
            if (x['verified'] == true) Pill('verified', color: nx.bad),
          ]),
          const SizedBox(height: 6),
          SelectableText(str(x['masked']), style: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text)),
          Row(children: [
            Expanded(child: Text('Found by ${x['source']}', style: TextStyle(color: nx.muted, fontSize: 12), overflow: TextOverflow.ellipsis)),
            TextButton(onPressed: () => _ignore(x), child: const Text('Not a secret')),
          ]),
        ]),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: q,
      builder: (context, _) {
        final running = q.secJob != null;
        final f = _filter.toLowerCase();
        final list = q.sec == null
            ? <Map<String, dynamic>>[]
            : asList(q.sec!['findings']).map(asMap).where((x) => f.isEmpty || '${x['file']} ${x['title']} ${x['rule']}'.toLowerCase().contains(f)).toList();
        return CustomScrollView(slivers: [
          SliverToBoxAdapter(
            child: ActionStrip(children: [
              running
                  ? FilledButton.icon(
                      style: FilledButton.styleFrom(backgroundColor: Nx.of(context).bad),
                      icon: const Icon(Icons.stop),
                      label: const Text('Stop'),
                      onPressed: () => q.secJob?.stop(),
                    )
                  : FilledButton.icon(icon: const Icon(Icons.search), label: const Text('Scan'), onPressed: _scan),
              FilterChip(
                label: const Text('Whole git history'),
                selected: q.secHistory,
                onSelected: running ? null : (v) {
                  q.secHistory = v;
                  q.changed();
                },
              ),
              FilterChip(
                label: const Text('Also gitleaks / trufflehog'),
                selected: q.secExt,
                onSelected: running ? null : (v) {
                  q.secExt = v;
                  q.changed();
                },
              ),
            ]),
          ),
          SliverToBoxAdapter(child: _hookCard()),
          SliverToBoxAdapter(
            child: Row(children: [
              if (running) const Padding(padding: EdgeInsets.only(left: 14), child: SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2))),
              Expanded(child: Note(q.secStatus)),
            ]),
          ),
          if (q.sec != null)
            SliverToBoxAdapter(
              child: Padding(padding: const EdgeInsets.fromLTRB(12, 4, 12, 4), child: SearchField(hint: 'Filter', onChanged: (v) => setState(() => _filter = v))),
            ),
          if (q.sec != null && list.isEmpty) const SliverToBoxAdapter(child: Note('No secrets found.', padding: EdgeInsets.all(16))),
          SliverList.builder(itemCount: list.length, itemBuilder: (_, i) => _finding(list[i])),
          const SliverToBoxAdapter(child: SizedBox(height: 24)),
        ]);
      },
    );
  }
}
