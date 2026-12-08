// Code: a project's files in an editor with the language servers of the server (errors and warnings, completion,
// what a name is, go to its definition), and the tabs Search (and replace), Diff, Snippets and Problems — the web
// UI's Code menu (web/js/code.js; API /api/code/*, src/server/pages_dev/code.rs).
import 'package:flutter/material.dart';

import '../../core/widgets.dart';
import '../../shell/home.dart';
import 'code_files.dart';
import 'code_state.dart';
import 'code_tabs.dart';
import 'dev_common.dart';
import 'remember_tab.dart';

class CodePage extends StatefulWidget {
  const CodePage({super.key});
  @override
  State<CodePage> createState() => _CodePageState();
}

class _CodePageState extends State<CodePage> {
  CodeState? _st;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_st == null) {
      _st = CodeState(apiOf(context));
      _st!.loadProjects();
    }
  }

  @override
  void dispose() {
    _st?.dispose();
    super.dispose();
  }

  Future<void> _chooseProject() async {
    final st = _st!;
    if (st.projects == null) await st.loadProjects();
    if (!mounted) return;
    final f = await pickProject(context, projects: st.projects?.list ?? const [], current: st.folder);
    if (f == null || f == st.folder || !mounted) return;
    if (st.files.any((x) => x.dirty) &&
        !await confirm(context, 'Unsaved changes', message: 'Some files have changes that are not saved. Close them anyway?', ok: 'Close them', danger: true)) {
      return;
    }
    if (!mounted) return;
    await run(context, () => st.setFolder(f));
  }

  @override
  Widget build(BuildContext context) {
    final st = _st!;
    return ListenableBuilder(
      listenable: st,
      builder: (context, _) {
        final problems = st.problemCount;
        return NxPage(
          title: 'Code',
          subtitle: st.folder.isEmpty ? 'No project' : st.folderLabel,
          actions: [
            PageAction(Icons.folder_open, 'Project', _chooseProject, primary: true),
            PageAction(Icons.refresh, 'Read the files again', () {
              st.loadProjects();
              st.refreshTree();
            }),
            if (st.folder.isNotEmpty) PageAction(Icons.drive_folder_upload_outlined, 'Show the project in Files', () => Shell.open(context, 'files', target: st.folder)),
          ],
          tabs: [
            const Tab(text: 'Files'),
            const Tab(text: 'Search'),
            const Tab(text: 'Diff'),
            const Tab(text: 'Snippets'),
            Tab(text: problems > 0 ? 'Problems ($problems)' : 'Problems'),
          ],
          body: _TabFollower(
            state: st,
            child: RememberTab(
              prefKey: 'code.tab',
              child: st.error != null && st.projects == null
                ? ErrorView(error: st.error!, onRetry: st.loadProjects)
                : TabBarView(
                    physics: const NeverScrollableScrollPhysics(),
                    children: [
                      CodeFilesTab(state: st),
                      CodeSearchTab(state: st),
                      CodeDiffTab(state: st),
                      CodeSnippetsTab(state: st),
                      CodeProblemsTab(state: st),
                    ],
                  ),
            ),
          ),
        );
      },
    );
  }
}

/// Moves to the tab the state asks for (a search hit, a problem, a snippet inserted: back to Files).
class _TabFollower extends StatefulWidget {
  const _TabFollower({required this.state, required this.child});
  final CodeState state;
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
