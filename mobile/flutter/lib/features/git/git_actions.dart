// The actions of a repository (web/js/gitk/view.js): the dialogs (branch, tag, stash, remote, rename, upstream,
// pull request, parallel agent), pull and push, reset, and the item menus (a commit, a branch, a remote branch, a
// tag, a stash, a remote, a file) as action sheets: what the web's right-click menus and drag-and-drop do.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../code/dev_common.dart';
import 'git_manage.dart';
import 'git_models.dart';
import 'git_pages.dart';

// ---------------------------------------------------------------- dialogs

Widget _formButton(BuildContext ctx, String label, Future<Object?> Function() go) {
  var busy = false;
  String? error;
  return StatefulBuilder(builder: (ctx, set) {
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      if (error != null) Padding(padding: const EdgeInsets.only(bottom: 8), child: Text(error!, style: TextStyle(color: Nx.of(ctx).bad))),
      Align(
        alignment: Alignment.centerRight,
        child: FilledButton(
          onPressed: busy
              ? null
              : () async {
                  set(() {
                    busy = true;
                    error = null;
                  });
                  try {
                    final r = await go();
                    if (ctx.mounted) Navigator.pop(ctx, r ?? true);
                  } catch (e) {
                    if (ctx.mounted) {
                      set(() {
                        busy = false;
                        error = '$e';
                      });
                    }
                  }
                },
          child: Text(label),
        ),
      ),
    ]);
  });
}

Widget _check(String label, bool value, ValueChanged<bool> onChanged) => CheckboxListTile(
      value: value,
      onChanged: (v) => onChanged(v ?? false),
      title: Text(label),
      contentPadding: EdgeInsets.zero,
      controlAffinity: ListTileControlAffinity.leading,
    );

Future<void> branchDialog(BuildContext context, GitRepo repo, {String start = ''}) async {
  final name = TextEditingController();
  var checkout = true;
  final ok = await showForm<Object>(context, title: start.isEmpty ? 'New branch' : 'New branch at ${short(start)}', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        TextField(controller: name, autofocus: true, autocorrect: false, decoration: const InputDecoration(labelText: 'Name', hintText: 'feature/my-change')),
        _check('Check it out', checkout, (v) => set(() => checkout = v)),
        _formButton(ctx, 'Create branch', () => repo.post('/branch', {'name': name.text.trim(), 'start': ?(start.isEmpty ? null : start), 'checkout': checkout})),
      ]);
    });
  });
  if (ok != null && context.mounted) {
    toast(context, 'Branch ${name.text.trim()} created');
    await repo.refresh(log: true);
  }
}

Future<void> tagDialog(BuildContext context, GitRepo repo, {String at = ''}) async {
  final name = TextEditingController();
  final message = TextEditingController();
  var push = false;
  final remote = repo.defaultRemote;
  final ok = await showForm<Object>(context, title: 'New tag at ${at.isEmpty ? 'HEAD' : short(at)}', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        TextField(controller: name, autofocus: true, autocorrect: false, decoration: const InputDecoration(labelText: 'Name', hintText: 'v1.0.0')),
        const Gap(10),
        TextField(controller: message, minLines: 2, maxLines: 5, decoration: const InputDecoration(labelText: 'Message (makes an annotated tag; empty: lightweight)')),
        _check('Push it to ${remote ?? 'the remote'}', push, (v) => set(() => push = v)),
        _formButton(ctx, 'Create tag', () async {
          final n = name.text.trim();
          await repo.post('/tag', {'name': n, 'at': ?(at.isEmpty ? null : at), 'message': message.text});
          if (push && remote != null) await repo.post('/push-tag', {'name': n, 'remote': remote});
          return true;
        }),
      ]);
    });
  });
  if (ok != null) await repo.refresh(log: true);
}

Future<void> stashDialog(BuildContext context, GitRepo repo) async {
  final message = TextEditingController();
  var untracked = true, keep = false;
  final ok = await showForm<Object>(context, title: 'Stash changes', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        TextField(controller: message, autofocus: true, decoration: const InputDecoration(labelText: 'Message (optional)')),
        _check('Include new (untracked) files', untracked, (v) => set(() => untracked = v)),
        _check('Keep the staged changes in place', keep, (v) => set(() => keep = v)),
        _formButton(ctx, 'Stash', () => repo.post('/stash-save', {'message': message.text, 'untracked': untracked, 'keepIndex': keep})),
      ]);
    });
  });
  if (ok != null && context.mounted) {
    toast(context, 'Changes stashed');
    await repo.refresh(log: true);
  }
}

Future<void> remoteDialog(BuildContext context, GitRepo repo) async {
  final name = TextEditingController(text: repo.remotes.isEmpty ? 'origin' : '');
  final url = TextEditingController();
  final ok = await showForm<Object>(context, title: 'Add a remote', builder: (ctx) {
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      TextField(controller: name, autocorrect: false, decoration: const InputDecoration(labelText: 'Name')),
      const Gap(10),
      TextField(controller: url, autocorrect: false, decoration: const InputDecoration(labelText: 'URL', hintText: 'https://github.com/me/repo.git or git@github.com:me/repo.git')),
      const Gap(12),
      _formButton(ctx, 'Add remote', () async {
        await repo.post('/add-remote', {'name': name.text.trim(), 'url': url.text.trim()});
        try {
          await repo.post('/fetch', {'remote': name.text.trim()});
        } catch (_) {}
        return true;
      }),
    ]);
  });
  if (ok != null) {
    repo.pulls = null;
    await repo.refresh(log: true);
  }
}

Future<void> renameDialog(BuildContext context, GitRepo repo, String name) async {
  final to = TextEditingController(text: name);
  final ok = await showForm<Object>(context, title: 'Rename $name', builder: (ctx) {
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      TextField(controller: to, autofocus: true, autocorrect: false, decoration: const InputDecoration(labelText: 'New name')),
      const Gap(12),
      _formButton(ctx, 'Rename', () => repo.post('/rename-branch', {'name': name, 'to': to.text.trim()})),
    ]);
  });
  if (ok != null) await repo.refresh(log: true);
}

Future<void> upstreamDialog(BuildContext context, GitRepo repo, String name) async {
  final current = str(repo.branchOf(name)?['upstream']);
  final options = ['(none)', ...repo.remoteBranches.map((r) => str(r['name']))];
  final sel = options.indexOf(current);
  final i = await chooseOne(context, title: 'Upstream of $name', options: options, selected: sel < 0 ? 0 : sel);
  if (i == null || !context.mounted) return;
  final r = await run(context, () => repo.post('/upstream', {'name': name, 'upstream': i == 0 ? null : options[i]}));
  if (r != null) await repo.refresh(log: true);
}

Future<void> resetTo(BuildContext context, GitRepo repo, String sha, String mode) async {
  const what = {'soft': 'keeps every change, staged', 'mixed': 'keeps every change, unstaged', 'hard': 'THROWS AWAY all changes and the commits after it'};
  final b = repo.branch.isEmpty ? 'HEAD' : repo.branch;
  final ok = await confirm(context, 'Reset $b to ${short(sha)} ($mode)?',
      message: 'Moves $b to ${short(sha)}; a $mode reset ${what[mode]}.${mode == 'hard' ? '\n\nUncommitted work is lost and cannot be recovered here.' : ''}', ok: 'Reset ($mode)', danger: mode == 'hard');
  if (ok && context.mounted) await repo.act(context, 'reset', {'sha': sha, 'mode': mode});
}

Future<void> push(BuildContext context, GitRepo repo, {bool force = false, String branch = ''}) async {
  if (force) {
    final ok = await confirm(context, 'Force push?',
        message: 'Overwrites ${branch.isEmpty ? repo.branch : branch} on the remote with your version (with lease: only if nobody pushed in the meantime). Commits that are only on the remote are lost.', ok: 'Force push', danger: true);
    if (!ok) return;
  }
  if (context.mounted) await repo.act(context, 'push', {'force': force, 'branch': ?(branch.isEmpty ? null : branch)});
}

Future<void> pull(BuildContext context, GitRepo repo, [String? mode]) => repo.act(context, 'pull', {'mode': mode ?? repo.pullMode});

Future<void> pullMenu(BuildContext context, GitRepo repo) {
  final m = repo.pullMode;
  PageAction mode(String key, String label) => PageAction(m == key ? Icons.check : Icons.download_outlined, label, () {
        repo.pullMode = key;
        pull(context, repo, key);
      });
  return showActions(context, title: 'Pull', actions: [
    PageAction(Icons.sync, 'Fetch all remotes', () => repo.act(context, 'fetch')),
    mode('ff', 'Pull (fast-forward only)'),
    mode('merge', 'Pull (merge)'),
    mode('rebase', 'Pull (rebase)'),
  ]);
}

Future<void> pushMenu(BuildContext context, GitRepo repo) {
  final remote = repo.defaultRemote;
  return showActions(context, title: 'Push', actions: [
    PageAction(Icons.upload, 'Push', () => push(context, repo)),
    PageAction(Icons.warning_amber, 'Force push (with lease)…', () => push(context, repo, force: true), primary: true),
    PageAction(Icons.sell_outlined, 'Push all tags', remote == null
        ? null
        : () async {
            final ok = await run(context, () => Future.wait(repo.tags.map((t) => repo.post('/push-tag', {'name': t['name'], 'remote': remote}))), done: 'Tags pushed');
            if (ok != null) repo.refresh(quiet: true);
          }),
    if (githubStatus.value['connected'] == true && repo.hasGithubRemote) PageAction(Icons.call_split, 'Push and open a pull request…', () => newPullDialog(context, repo)),
  ]);
}

Future<void> operation(BuildContext context, GitRepo repo, String action) async {
  if (action == 'abort' &&
      !await confirm(context, 'Abort the ${repo.operation}?', message: 'Everything goes back to how it was before it started. Conflict resolutions made so far are lost.', ok: 'Abort', danger: true)) {
    return;
  }
  if (context.mounted) await repo.act(context, 'operation', {'op': repo.operation, 'action': action});
}

Future<void> newPullDialog(BuildContext context, GitRepo repo, {String? head}) async {
  final names = repo.branches.map((b) => str(b['name'])).toList();
  if (names.isEmpty) return toast(context, 'No branch to open a pull request from.', error: true);
  var h = head ?? (repo.branch.isEmpty ? names.first : repo.branch);
  var base = ['main', 'master', 'develop'].where((n) => names.contains(n) && n != h).firstOrNull ?? names.where((n) => n != h).firstOrNull ?? '';
  final title = TextEditingController(text: str(repo.commitOf(repo.headSha)?['subject']));
  final body = TextEditingController();
  var draft = false;
  final r = await showForm<Object>(context, title: 'New pull request', builder: (ctx) {
    return StatefulBuilder(builder: (ctx, set) {
      final pushed = str(repo.branchOf(h)?['upstream']).isNotEmpty;
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        ChoiceField(label: 'Merge this branch', options: names, index: names.indexOf(h), onChanged: (i) => set(() => h = names[i])),
        const Gap(10),
        ChoiceField(label: 'into', options: names, index: names.indexOf(base), onChanged: (i) => set(() => base = names[i])),
        const Gap(10),
        TextField(controller: title, decoration: const InputDecoration(labelText: 'Title')),
        const Gap(10),
        TextField(controller: body, minLines: 3, maxLines: 8, decoration: const InputDecoration(labelText: 'Description')),
        _check('Open as a draft', draft, (v) => set(() => draft = v)),
        if (!pushed) Padding(padding: const EdgeInsets.only(bottom: 8), child: Text('The branch is pushed first: it is not on GitHub yet.', style: TextStyle(color: Nx.of(ctx).muted, fontSize: 13))),
        _formButton(ctx, 'Create pull request', () async {
          if (str(repo.branchOf(h)?['upstream']).isEmpty) await repo.post('/push', {'branch': h});
          return asMap(await repo.post('/pulls', {'title': title.text, 'head': h, 'base': base, 'body': body.text, 'draft': draft}));
        }),
      ]);
    });
  });
  if (r is Map && context.mounted) {
    toast(context, 'Pull request #${r['number']} opened');
    repo.loadPulls(force: true);
    Navigator.of(context).push(MaterialPageRoute(builder: (_) => PullPage(repo: repo, number: intOf(r['number']))));
  }
}

Future<void> parallelAgentDialog(BuildContext context, GitRepo repo) async {
  final branch = TextEditingController(text: 'agent/task-1');
  final r = await showForm<Object>(context, title: 'Parallel agent', builder: (ctx) {
    final nx = Nx.of(ctx);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Text('A new agent with the same CLI and settings, working on a new branch in its own folder (a git worktree beside this repository), so several agents change one repository without stepping on each other.', style: TextStyle(color: nx.text2)),
      const Gap(12),
      TextField(controller: branch, autocorrect: false, decoration: const InputDecoration(labelText: 'New branch')),
      const Gap(8),
      Text('When it is done: open its Git view and choose Merge and remove, to merge the branch back here and remove the worktree.', style: TextStyle(color: nx.muted, fontSize: 13)),
      const Gap(8),
      _formButton(ctx, 'Create', () async => asMap(await repo.post('/parallel-agent', {'branch': branch.text.trim()}))),
    ]);
  });
  if (r is Map && context.mounted) {
    toast(context, str(r['output']));
    repo.worktrees = null;
    repo.loadWorktrees();
  }
}

Future<void> finishParallel(BuildContext context, GitRepo repo) async {
  final ok = await confirm(context, 'Merge and remove?',
      message: 'Merges this agent\'s branch into the branch its parent agent is on, then removes the worktree, the branch and this agent. Commit its changes first.', ok: 'Merge and remove');
  if (!ok || !context.mounted) return;
  final r = await run(context, () => repo.post('/finish-parallel', {}));
  if (r != null && context.mounted) toast(context, str(asMap(r)['output']));
}

// ---------------------------------------------------------------- item menus

/// Merge [src] into [target] (checked out first when it is not the current branch).
Future<void> mergeInto(BuildContext context, GitRepo repo, String src, String target) async {
  if (target != repo.branch && await repo.act(context, 'checkout', {'name': target}, '', true) == null) return;
  if (context.mounted) await repo.act(context, 'merge', {'name': src});
}

/// Rebase [target] onto [onto] (checked out first when it is not the current branch).
Future<void> rebaseOnto(BuildContext context, GitRepo repo, String target, String onto) async {
  final ok = await confirm(context, 'Rebase $target onto $onto?', message: 'Replays the commits of $target on top of $onto. Their SHAs change; if $target was pushed, it needs a force push afterwards.', ok: 'Rebase');
  if (!ok || !context.mounted) return;
  if (target != repo.branch && await repo.act(context, 'checkout', {'name': target}, '', true) == null) return;
  if (context.mounted) await repo.act(context, 'rebase', {'onto': onto});
}

Future<void> commitMenu(BuildContext context, GitRepo repo, String sha) {
  final c = repo.commitOf(sha);
  final b = repo.branch.isEmpty ? 'HEAD' : repo.branch;
  final isHead = sha == repo.headSha;
  final merge = asList(c?['parents']).length > 1;
  final refs = repo.refsByCommit()[sha] ?? const <GitRef>[];
  return showActions(context, title: c == null ? short(sha) : '${short(sha)} ${c['subject']}', actions: [
    for (final r in refs.where((r) => r.kind != 'head'))
      PageAction(r.kind == 'tag' ? Icons.sell_outlined : (r.kind == 'remote' ? Icons.cloud_outlined : Icons.call_split), '${r.kind == 'tag' ? 'Tag' : (r.kind == 'remote' ? 'Remote branch' : 'Branch')} ${r.name}…',
          () => refMenu(context, repo, r.kind, r.name)),
    PageAction(Icons.output, 'Check out this commit (detached)', () => repo.act(context, 'checkout', {'name': sha, 'detach': true})),
    PageAction(Icons.call_split, 'Create branch here…', () => branchDialog(context, repo, start: sha)),
    PageAction(Icons.sell_outlined, 'Create tag here…', () => tagDialog(context, repo, at: sha)),
    PageAction(Icons.redo, 'Cherry-pick onto $b', isHead ? null : () => repo.act(context, 'cherry-pick', {'sha': sha})),
    PageAction(Icons.undo, 'Revert this commit${merge ? ' (against its first parent)' : ''}', () => repo.act(context, 'revert', {'sha': sha})),
    PageAction(Icons.restore, 'Reset $b to here: soft', isHead ? null : () => resetTo(context, repo, sha, 'soft')),
    PageAction(Icons.restore, 'Reset $b to here: mixed', isHead ? null : () => resetTo(context, repo, sha, 'mixed')),
    PageAction(Icons.restore, 'Reset $b to here: hard', () => resetTo(context, repo, sha, 'hard'), primary: true),
    PageAction(Icons.low_priority, 'Interactive rebase from here…', repo.branch.isEmpty ? null : () => Navigator.of(context).push(MaterialPageRoute(builder: (_) => RebasePage(repo: repo, sha: sha)))),
    PageAction(Icons.copy, 'Copy SHA', () => copyText(context, sha)),
    PageAction(Icons.copy_all, 'Copy message', c == null ? null : () => copyText(context, str(c['subject']))),
  ]);
}

/// The menu of a reference by its kind (local | remote | tag | stash | remote-name).
Future<void> refMenu(BuildContext context, GitRepo repo, String kind, String name) {
  switch (kind) {
    case 'local':
      return branchMenu(context, repo, name);
    case 'remote':
      return remoteBranchMenu(context, repo, name);
    case 'tag':
      return tagMenu(context, repo, name);
    case 'stash':
      return stashMenu(context, repo, name);
    case 'remote-name':
      return remoteNameMenu(context, repo, name);
  }
  return Future.value();
}

Future<void> branchMenu(BuildContext context, GitRepo repo, String name) {
  final b = repo.branchOf(name);
  final current = repo.branch;
  final isCurrent = name == current;
  final up = str(b?['upstream']);
  final gh = repo.hasGithubRemote && githubStatus.value['connected'] == true;
  final remote = repo.defaultRemote;
  return showActions(context, title: 'Branch $name', actions: [
    PageAction(Icons.output, 'Check out $name', isCurrent ? null : () => repo.act(context, 'checkout', {'name': name})),
    PageAction(Icons.merge, 'Merge $name into ${current.isEmpty ? 'HEAD' : current}', isCurrent || current.isEmpty ? null : () => repo.act(context, 'merge', {'name': name})),
    PageAction(Icons.low_priority, 'Rebase ${current.isEmpty ? 'HEAD' : current} onto $name', isCurrent || current.isEmpty ? null : () => rebaseOnto(context, repo, current, name)),
    PageAction(Icons.merge_type, 'Merge ${current.isEmpty ? 'HEAD' : current} into $name…', isCurrent || current.isEmpty ? null : () => mergeInto(context, repo, current, name)),
    PageAction(Icons.upload, up.isNotEmpty ? 'Push to $up' : 'Push (publish on ${remote ?? 'a remote'})', remote == null ? null : () => push(context, repo, branch: name)),
    PageAction(Icons.warning_amber, 'Force push…', up.isEmpty ? null : () => push(context, repo, branch: name, force: true), primary: true),
    PageAction(Icons.download, 'Pull', !isCurrent || up.isEmpty ? null : () => pull(context, repo)),
    PageAction(Icons.link, 'Set upstream…', repo.remoteBranches.isEmpty ? null : () => upstreamDialog(context, repo, name)),
    if (gh) PageAction(Icons.call_split, 'Open a pull request…', () => newPullDialog(context, repo, head: name)),
    PageAction(Icons.add, 'New branch from here…', () => branchDialog(context, repo, start: str(b?['sha']).isEmpty ? name : str(b?['sha']))),
    PageAction(Icons.edit_outlined, 'Rename…', () => renameDialog(context, repo, name)),
    PageAction(Icons.delete_outline, 'Delete $name', isCurrent ? null : () => deleteOne(context, repo, 'b', name), primary: true),
    PageAction(Icons.copy, 'Copy branch name', () => copyText(context, name)),
  ]);
}

Future<void> remoteBranchMenu(BuildContext context, GitRepo repo, String name) {
  final current = repo.branch;
  return showActions(context, title: 'Remote branch $name', actions: [
    PageAction(Icons.output, 'Check out (a local branch that follows $name)', () => repo.act(context, 'checkout', {'name': name, 'remote': name})),
    PageAction(Icons.merge, 'Merge $name into ${current.isEmpty ? 'HEAD' : current}', current.isEmpty ? null : () => repo.act(context, 'merge', {'name': name})),
    PageAction(Icons.low_priority, 'Rebase ${current.isEmpty ? 'HEAD' : current} onto $name', current.isEmpty ? null : () => rebaseOnto(context, repo, current, name)),
    PageAction(Icons.delete_outline, 'Delete $name on the remote', () => deleteOne(context, repo, 'r', name), primary: true),
    PageAction(Icons.copy, 'Copy name', () => copyText(context, name)),
  ]);
}

Future<void> tagMenu(BuildContext context, GitRepo repo, String name) {
  final remote = repo.defaultRemote;
  return showActions(context, title: 'Tag $name', actions: [
    PageAction(Icons.output, 'Check out $name (detached)', () => repo.act(context, 'checkout', {'name': name, 'detach': true})),
    PageAction(Icons.upload, 'Push $name to ${remote ?? 'remote'}', remote == null ? null : () => repo.act(context, 'push-tag', {'name': name, 'remote': remote})),
    PageAction(Icons.delete_outline, 'Delete $name', () => deleteOne(context, repo, 't', name, preset: {'local': true, 'remote': false}), primary: true),
    PageAction(Icons.cloud_off_outlined, 'Delete $name on ${remote ?? 'remote'}', remote == null ? null : () => deleteOne(context, repo, 't', name, preset: {'local': false, 'remote': true}), primary: true),
    PageAction(Icons.copy, 'Copy tag name', () => copyText(context, name)),
  ]);
}

Future<void> stashMenu(BuildContext context, GitRepo repo, String ref) {
  return showActions(context, title: ref, actions: [
    PageAction(Icons.unarchive_outlined, 'Apply', () => stashAct(context, repo, 'apply', ref)),
    PageAction(Icons.move_up, 'Pop (apply and delete)', () => stashAct(context, repo, 'pop', ref)),
    PageAction(Icons.delete_outline, 'Delete', () => stashAct(context, repo, 'drop', ref), primary: true),
  ]);
}

Future<void> stashAct(BuildContext context, GitRepo repo, String action, String ref) async {
  if (action == 'drop') {
    final sha = repo.stashes.where((s) => s['ref'] == ref).map((s) => str(s['sha'])).firstOrNull;
    if (sha != null) await deleteOne(context, repo, 's', sha);
    return;
  }
  await repo.act(context, 'stash', {'action': action, 'ref': ref});
}

Future<void> remoteNameMenu(BuildContext context, GitRepo repo, String name) {
  return showActions(context, title: 'Remote $name', actions: [
    PageAction(Icons.sync, 'Fetch $name', () => repo.act(context, 'fetch', {'remote': name})),
    PageAction(Icons.link_off, 'Remove remote $name', () async {
      if (await confirm(context, 'Remove remote $name?', message: 'Only the link here is removed (and its remote-tracking branches). Nothing changes on the server.', ok: 'Remove', danger: true) && context.mounted) {
        await repo.act(context, 'remove-remote', {'name': name});
      }
    }, primary: true),
  ]);
}

/// Stage / unstage / discard one file of the working tree. True when it worked.
Future<bool> fileAction(BuildContext context, GitRepo repo, String kind, String path) async {
  if (kind == 'discard' && !await confirm(context, 'Discard changes?', message: 'Throw away the changes in $path? A new file is deleted. This cannot be undone.', ok: 'Discard', danger: true)) return false;
  if (!context.mounted) return false;
  return await repo.act(context, kind, {
        'paths': [path]
      }, '', true) !=
      null;
}

void openDiff(BuildContext context, GitRepo repo, {required String path, String from = '', String sha = '', bool staged = false, bool conflict = false}) {
  Navigator.of(context).push(MaterialPageRoute(
    builder: (_) => conflict ? ConflictPage(repo: repo, path: path) : DiffPage(repo: repo, path: path, from: from, sha: sha, staged: staged),
  ));
}

Future<void> fileMenu(BuildContext context, GitRepo repo, {required String path, String from = '', String sha = '', bool staged = false, bool conflict = false}) {
  final wip = sha.isEmpty;
  void push(Widget page) => Navigator.of(context).push(MaterialPageRoute(builder: (_) => page));
  return showActions(context, title: path, actions: [
    PageAction(Icons.difference_outlined, 'Show the diff', () => openDiff(context, repo, path: path, from: from, sha: sha, staged: staged, conflict: conflict)),
    PageAction(Icons.history, 'File history', () => push(HistoryPage(repo: repo, path: path))),
    PageAction(Icons.person_search_outlined, sha.isNotEmpty ? 'Blame at ${short(sha)}' : 'Blame', () => push(BlamePage(repo: repo, path: path, rev: sha))),
    if (wip && conflict) ...[
      PageAction(Icons.merge, 'Resolve…', () => push(ConflictPage(repo: repo, path: path))),
      PageAction(Icons.west, 'Take ours (current branch)', () => repo.act(context, 'resolve', {'path': path, 'side': 'ours'})),
      PageAction(Icons.east, 'Take theirs (incoming)', () => repo.act(context, 'resolve', {'path': path, 'side': 'theirs'})),
    ] else if (wip) ...[
      if (staged) PageAction(Icons.remove_circle_outline, 'Unstage', () => fileAction(context, repo, 'unstage', path)) else PageAction(Icons.add_circle_outline, 'Stage', () => fileAction(context, repo, 'stage', path)),
      if (!staged) PageAction(Icons.delete_sweep_outlined, 'Discard changes', () => fileAction(context, repo, 'discard', path), primary: true),
    ],
    PageAction(Icons.copy, 'Copy path', () => copyText(context, path)),
  ]);
}

/// An author's initials in a coloured circle.
class GitAvatar extends StatelessWidget {
  const GitAvatar({super.key, required this.name, this.email = '', this.size = 28});
  final String name, email;
  final double size;
  @override
  Widget build(BuildContext context) {
    final c = hashColor(email.isEmpty ? name : email);
    return Container(
      width: size,
      height: size,
      alignment: Alignment.center,
      decoration: BoxDecoration(color: c.withValues(alpha: 0.2), shape: BoxShape.circle, border: Border.all(color: c)),
      child: Text(initials(name), style: TextStyle(fontSize: size * 0.38, fontWeight: FontWeight.w600, color: c)),
    );
  }
}

/// The status letter of a file (M, A, D, R, U…).
class LetterChip extends StatelessWidget {
  const LetterChip(this.letter, {super.key});
  final String letter;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final l = letter == '?' ? 'A' : letter;
    final c = switch (l) {
      'A' => nx.good,
      'D' => nx.bad,
      'U' => nx.bad,
      'R' || 'C' => nx.accent2,
      _ => nx.warn,
    };
    return Tooltip(
      message: letters[letter] ?? letter,
      child: Container(
        width: 22,
        height: 22,
        alignment: Alignment.center,
        decoration: BoxDecoration(color: c.withValues(alpha: 0.15), borderRadius: BorderRadius.circular(5)),
        child: Text(l, style: TextStyle(fontFamily: mono, fontSize: 12, fontWeight: FontWeight.w700, color: c)),
      ),
    );
  }
}
