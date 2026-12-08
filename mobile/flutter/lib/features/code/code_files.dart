// The Files tab of Code: the project's tree and the open files in re_editor (syntax colours, line numbers with the
// language server's errors, find / replace), with the language server's help at the cursor (completion, what a
// name is, go to its definition) and Save.
import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:re_editor/re_editor.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'code_lang.dart';
import 'code_state.dart';
import 'dev_common.dart';

class CodeFilesTab extends StatefulWidget {
  const CodeFilesTab({super.key, required this.state});
  final CodeState state;
  @override
  State<CodeFilesTab> createState() => _CodeFilesTabState();
}

class _CodeFilesTabState extends State<CodeFilesTab> {
  CodeState get st => widget.state;
  bool _showTree = false;
  bool? _wrap;
  double _font = 13;
  late final VisibleTimer _diags;

  @override
  void initState() {
    super.initState();
    _diags = VisibleTimer(this, const Duration(milliseconds: 1500), st.pollDiags);
  }

  @override
  void dispose() {
    _diags.cancel();
    super.dispose();
  }

  Future<void> _openFile(String rel) async {
    setState(() => _showTree = false);
    await run(context, () => st.open(rel));
  }

  Future<void> _close(OpenFile f) async {
    if (f.dirty && !await confirm(context, 'Close the file?', message: '${f.rel} has changes that are not saved.', ok: 'Close without saving', danger: true)) return;
    await st.close(f);
  }

  Future<void> _save(OpenFile f) async {
    await run(context, () => st.save(f), done: 'Saved ${f.rel}');
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: st,
      builder: (context, _) {
        if (st.folder.isEmpty) {
          return const EmptyState(icon: Icons.folder_open, title: 'Choose a project', message: 'An agent\'s folder, or any folder of the server (the folder button above).');
        }
        return LayoutBuilder(builder: (context, c) {
          final wide = c.maxWidth >= 840;
          if (wide) {
            return Row(children: [
              SizedBox(width: c.maxWidth >= 1200 ? 320 : 270, child: _tree()),
              const VerticalDivider(width: 1),
              Expanded(child: _editorPane(wide: true)),
            ]);
          }
          if (_showTree || st.files.isEmpty) return _tree(back: st.files.isNotEmpty);
          return _editorPane(wide: false);
        });
      },
    );
  }

  // ---------- the tree ----------

  Widget _tree({bool back = false}) {
    final nx = Nx.of(context);
    final rows = st.rows();
    return Column(children: [
      Material(
        color: nx.surface,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 2, 4, 2),
          child: Row(children: [
            Icon(Icons.folder_open, size: 18, color: nx.warn),
            const Gap.h(8),
            Expanded(child: Text(baseName(st.folder), overflow: TextOverflow.ellipsis, style: const TextStyle(fontWeight: FontWeight.w600))),
            IconButton(icon: const Icon(Icons.refresh), tooltip: 'Read the folders again', onPressed: () => st.refreshTree()),
            if (back) IconButton(icon: const Icon(Icons.edit_note), tooltip: 'Back to the editor', onPressed: () => setState(() => _showTree = false)),
          ]),
        ),
      ),
      const Divider(height: 1),
      Expanded(
        child: RefreshIndicator(
          onRefresh: st.refreshTree,
          child: rows.isEmpty
              ? ListView(children: const [Gap(40), EmptyState(icon: Icons.folder_off_outlined, title: 'Empty folder')])
              : ListView.builder(
                  itemCount: rows.length,
                  itemExtent: 44,
                  itemBuilder: (_, i) {
                    final r = rows[i];
                    final e = r.entry;
                    final open = st.expanded.contains(e.rel);
                    final active = e.rel == st.activeRel;
                    return Material(
                      color: active ? nx.accentSoft : Colors.transparent,
                      child: InkWell(
                        onTap: () => e.dir ? st.toggleDir(e.rel) : _openFile(e.rel),
                        onLongPress: e.dir ? null : () => _fileActions(e),
                        child: Padding(
                          padding: EdgeInsets.only(left: 8.0 + 14 * r.depth.clamp(0, 12), right: 8),
                          child: Row(children: [
                            SizedBox(width: 18, child: e.dir ? Icon(open ? Icons.expand_more : Icons.chevron_right, size: 18, color: nx.muted) : null),
                            Icon(e.dir ? (open ? Icons.folder_open : Icons.folder) : Icons.description_outlined, size: 18, color: e.dir ? nx.warn : nx.text2),
                            const Gap.h(8),
                            Expanded(
                              child: Text(e.name,
                                  overflow: TextOverflow.ellipsis,
                                  style: TextStyle(fontSize: 13.5, color: e.name.startsWith('.') ? nx.muted : (active ? nx.accent2 : nx.text))),
                            ),
                            if (!e.dir && st.files.any((f) => f.rel == e.rel && f.dirty)) Icon(Icons.circle, size: 8, color: nx.warn),
                          ]),
                        ),
                      ),
                    );
                  },
                ),
        ),
      ),
    ]);
  }

  void _fileActions(TreeEntry e) {
    showActions(context, title: e.rel, actions: [
      PageAction(Icons.edit_note, 'Open', () => _openFile(e.rel)),
      PageAction(Icons.difference_outlined, 'Compare with HEAD', () {
        diffRequest.value = e.rel;
        st.showTab.value = 2;
      }),
      PageAction(Icons.copy, 'Copy the path', () => copyText(context, '${st.folder}/${e.rel}')),
      PageAction(Icons.copy_all, 'Copy the path in the project', () => copyText(context, e.rel)),
    ]);
  }

  // ---------- the editor ----------

  Widget _editorPane({required bool wide}) {
    final nx = Nx.of(context);
    final f = st.active;
    return Column(children: [
      _fileStrip(wide),
      if (f != null) _lspBar(f),
      if (f != null) _toolbar(f),
      const Divider(height: 1),
      Expanded(
        child: f == null
            ? const EmptyState(
                icon: Icons.description_outlined,
                title: 'No file open',
                message: 'Pick a file in the tree. Its language server checks it as you type; the buttons above complete, tell what a name is, go to its definition, and save.')
            : KeyedSubtree(
                key: ValueKey(f),
                child: CodeEditor(
                  controller: f.controller,
                  findController: f.find,
                  wordWrap: _wrap ?? MediaQuery.sizeOf(context).width < 600,
                  autofocus: false,
                  style: editorStyle(context, f.rel, fontSize: _font),
                  toolbarController: const _EditorMenu(),
                  findBuilder: (context, controller, readOnly) => _FindPanel(controller: controller, readOnly: readOnly),
                  indicatorBuilder: (context, editing, chunk, notifier) {
                    final errs = <int>{for (final d in f.diags.where((d) => d.severity == 1)) d.fromLine};
                    final warns = <int>{for (final d in f.diags.where((d) => d.severity == 2)) d.fromLine};
                    return DefaultCodeLineNumber(
                      controller: editing,
                      notifier: notifier,
                      textStyle: TextStyle(fontFamily: mono, fontSize: _font - 1, color: nx.muted),
                      focusedTextStyle: TextStyle(fontFamily: mono, fontSize: _font - 1, color: nx.text),
                      // (one digit more: room for the ✗ / ! of a line with a problem)
                      minNumberCount: editing.lineCount.toString().length + 1,
                      customLineIndex2Text: (i) => errs.contains(i) ? '✗${i + 1}' : (warns.contains(i) ? '!${i + 1}' : '${i + 1}'),
                    );
                  },
                ),
              ),
      ),
    ]);
  }

  Widget _fileStrip(bool wide) {
    final nx = Nx.of(context);
    return Material(
      color: nx.surface,
      child: SizedBox(
        height: 46,
        child: Row(children: [
          if (!wide)
            IconButton(icon: const Icon(Icons.account_tree_outlined), tooltip: 'The files', onPressed: () => setState(() => _showTree = true)),
          Expanded(
            child: ListView.builder(
              scrollDirection: Axis.horizontal,
              padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 6),
              itemCount: st.files.length,
              itemBuilder: (_, i) {
                final f = st.files[i];
                final on = f.rel == st.activeRel;
                return Padding(
                  padding: const EdgeInsets.only(right: 4),
                  child: Material(
                    color: on ? nx.accentSoft : nx.panel2,
                    borderRadius: BorderRadius.circular(8),
                    child: InkWell(
                      borderRadius: BorderRadius.circular(8),
                      onTap: () => st.activate(f.rel),
                      onLongPress: () => showActions(context, title: f.rel, actions: [
                        PageAction(Icons.save_outlined, 'Save', () => _save(f)),
                        PageAction(Icons.copy, 'Copy the path', () => copyText(context, '${st.folder}/${f.rel}')),
                        PageAction(Icons.close, 'Close', () => _close(f)),
                      ]),
                      child: Padding(
                        padding: const EdgeInsets.only(left: 10),
                        child: Row(mainAxisSize: MainAxisSize.min, children: [
                          ConstrainedBox(
                            constraints: const BoxConstraints(maxWidth: 160),
                            child: Text(f.name, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 13, color: on ? nx.accent2 : nx.text)),
                          ),
                          if (f.dirty) Padding(padding: const EdgeInsets.only(left: 5), child: Icon(Icons.circle, size: 8, color: nx.warn)),
                          if (f.errors > 0) Padding(padding: const EdgeInsets.only(left: 5), child: Icon(Icons.error, size: 14, color: nx.bad)),
                          InkWell(
                            onTap: () => _close(f),
                            child: Padding(padding: const EdgeInsets.all(6), child: Icon(Icons.close, size: 16, color: nx.muted)),
                          ),
                        ]),
                      ),
                    ),
                  ),
                );
              },
            ),
          ),
        ]),
      ),
    );
  }

  Widget _lspBar(OpenFile f) {
    final nx = Nx.of(context);
    Widget text;
    if (f.server != null) {
      text = Wrap(spacing: 10, runSpacing: 2, crossAxisAlignment: WrapCrossAlignment.center, children: [
        Text('${f.server}${f.ready ? '' : ' (starting…)'}', style: TextStyle(fontSize: 12, color: f.ready ? nx.good : nx.muted)),
        Text(plural(f.errors, 'error'), style: TextStyle(fontSize: 12, color: f.errors > 0 ? nx.bad : nx.muted)),
        Text(plural(f.warnings, 'warning'), style: TextStyle(fontSize: 12, color: f.warnings > 0 ? nx.warn : nx.muted)),
      ]);
    } else if (f.missing != null) {
      text = Text('${f.missing!['name']} is not installed on the server: ${f.missing!['install']}', style: TextStyle(fontSize: 12, color: nx.muted));
    } else {
      text = Text(f.note ?? 'No language server for this kind of file.', style: TextStyle(fontSize: 12, color: f.note != null ? nx.bad : nx.muted));
    }
    return InkWell(
      onTap: f.diags.isEmpty ? null : () => _problemsSheet(f),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 6, 12, 2),
        child: Row(children: [
          Expanded(child: text),
          if (f.diags.isNotEmpty) Icon(Icons.list, size: 18, color: nx.muted),
        ]),
      ),
    );
  }

  Widget _toolbar(OpenFile f) {
    Widget b(IconData icon, String tip, VoidCallback? onTap, {bool on = false}) => IconButton(
          icon: Icon(icon, size: 21),
          tooltip: tip,
          isSelected: on,
          visualDensity: VisualDensity.compact,
          onPressed: onTap,
        );
    final c = f.controller;
    // (Undo / Redo follow the text)
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) => ActionStrip(padding: const EdgeInsets.symmetric(horizontal: 4), children: [
      FilledButton.tonalIcon(
        onPressed: f.dirty ? () => _save(f) : null,
        icon: const Icon(Icons.save_outlined, size: 18),
        label: const Text('Save'),
      ),
      b(Icons.undo, 'Undo', c.canUndo ? c.undo : null),
      b(Icons.redo, 'Redo', c.canRedo ? c.redo : null),
      b(Icons.search, 'Find', () => f.find.findMode()),
      b(Icons.find_replace, 'Replace', () => f.find.replaceMode()),
      b(Icons.format_list_numbered, 'Go to line', () => _goToLine(f)),
      b(Icons.auto_awesome_outlined, 'Complete at the cursor', f.doc == null ? null : () => _complete(f)),
      b(Icons.info_outline, 'What is the name at the cursor', f.doc == null ? null : () => _hover(f)),
      b(Icons.call_made, 'Go to the definition', f.doc == null ? null : () => _definition(f)),
      b(Icons.wrap_text, 'Wrap long lines', () => setState(() => _wrap = !(_wrap ?? MediaQuery.sizeOf(context).width < 600)), on: _wrap ?? MediaQuery.sizeOf(context).width < 600),
      b(Icons.text_decrease, 'Smaller text', _font <= 9 ? null : () => setState(() => _font -= 1)),
      b(Icons.text_increase, 'Bigger text', _font >= 22 ? null : () => setState(() => _font += 1)),
      ]),
    );
  }

  Future<void> _goToLine(OpenFile f) async {
    final v = await prompt(context, 'Go to line', hint: '1 – ${f.controller.lineCount}');
    final n = int.tryParse(v?.trim() ?? '');
    if (n != null) st.goTo(f, n - 1, 0);
  }

  Future<void> _hover(OpenFile f) async {
    final md = await run(context, () => st.hover(f));
    if (md == null || !mounted) return;
    if (md.trim().isEmpty) return toast(context, 'Nothing known about the name at the cursor.');
    showModalBottomSheet(
      context: context,
      useSafeArea: true,
      showDragHandle: true,
      isScrollControlled: true,
      builder: (ctx) => ConstrainedBox(
        constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.7),
        child: SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(16, 0, 16, 24),
          child: MarkdownBody(data: md, selectable: true, styleSheet: MarkdownStyleSheet.fromTheme(Theme.of(ctx)).copyWith(code: const TextStyle(fontFamily: mono, fontSize: 12.5))),
        ),
      ),
    );
  }

  Future<void> _definition(OpenFile f) async {
    final loc = await run(context, () => st.definition(f));
    if (!mounted) return;
    if (loc == null) return toast(context, 'No definition found.');
    final rel = loc['rel'];
    if (rel is String && rel.isNotEmpty) {
      await run(context, () => st.open(rel.startsWith('/') ? rel.substring(1) : rel, line: intOf(loc['line']), ch: intOf(loc['ch'])));
    } else {
      toast(context, 'Defined outside the project: ${loc['path']}:${intOf(loc['line']) + 1}');
    }
  }

  Future<void> _complete(OpenFile f) async {
    final items = await run(context, () => st.complete(f));
    if (items == null || !mounted) return;
    final c = f.controller;
    final line = c.codeLines[c.selection.extentIndex].text;
    final typed = line.substring(st.wordStart(f), c.selection.extentOffset.clamp(0, line.length)).toLowerCase();
    final list = typed.isEmpty
        ? items
        : items.where((it) => (str(it['filter']).isEmpty ? str(it['label']) : str(it['filter'])).toLowerCase().contains(typed)).toList();
    if (list.isEmpty) return toast(context, 'No completion here.');
    final pick = await showModalBottomSheet<Map<String, dynamic>>(
      context: context,
      useSafeArea: true,
      showDragHandle: true,
      isScrollControlled: true,
      builder: (ctx) {
        final nx = Nx.of(ctx);
        return ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.6),
          child: ListView.builder(
            shrinkWrap: true,
            itemCount: list.length,
            itemBuilder: (_, i) {
              final it = list[i];
              return ListTile(
                dense: true,
                leading: Icon(_kindIcon(intOf(it['kind'])), size: 18, color: nx.accent2),
                title: Text(str(it['label']).trim(), style: const TextStyle(fontFamily: mono, fontSize: 13), overflow: TextOverflow.ellipsis),
                subtitle: str(it['detail']).isEmpty ? null : Text(str(it['detail']), maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.muted, fontSize: 12)),
                onTap: () => Navigator.pop(ctx, it),
              );
            },
          ),
        );
      },
    );
    if (pick != null) st.applyCompletion(f, pick);
  }

  static IconData _kindIcon(int k) => switch (k) {
        2 || 3 || 4 => Icons.functions,
        5 || 10 => Icons.label_outline,
        6 => Icons.data_object,
        7 || 22 => Icons.category_outlined,
        8 => Icons.integration_instructions_outlined,
        9 => Icons.inventory_2_outlined,
        13 => Icons.list,
        14 => Icons.key_outlined,
        21 => Icons.push_pin_outlined,
        _ => Icons.text_fields,
      };

  void _problemsSheet(OpenFile f) {
    showModalBottomSheet(
      context: context,
      useSafeArea: true,
      showDragHandle: true,
      isScrollControlled: true,
      builder: (ctx) {
        final nx = Nx.of(ctx);
        final list = [...f.diags]..sort((a, b) => a.severity != b.severity ? a.severity - b.severity : a.fromLine - b.fromLine);
        return ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * 0.7),
          child: ListView.builder(
            shrinkWrap: true,
            itemCount: list.length,
            itemBuilder: (_, i) {
              final d = list[i];
              final color = d.severity == 1 ? nx.bad : (d.severity == 2 ? nx.warn : nx.muted);
              return ListTile(
                leading: Icon(d.severity == 1 ? Icons.error_outline : (d.severity == 2 ? Icons.warning_amber : Icons.info_outline), color: color),
                title: Text(d.message, style: const TextStyle(fontSize: 13.5)),
                subtitle: Text('line ${d.fromLine + 1}:${d.fromCh + 1}${d.source.isEmpty ? '' : ' · ${d.source}'}', style: TextStyle(color: nx.muted, fontSize: 12)),
                onTap: () {
                  Navigator.pop(ctx);
                  st.goTo(f, d.fromLine, d.fromCh);
                },
              );
            },
          ),
        );
      },
    );
  }
}

/// A file the Diff tab should compare (set by the tree's "Compare with HEAD").
final ValueNotifier<String?> diffRequest = ValueNotifier(null);

/// Cut / Copy / Paste / Select all over a selection (a long press in the editor).
class _EditorMenu implements SelectionToolbarController {
  const _EditorMenu();

  @override
  void hide(BuildContext context) {}

  @override
  void show({
    required BuildContext context,
    required CodeLineEditingController controller,
    required TextSelectionToolbarAnchors anchors,
    Rect? renderRect,
    required LayerLink layerLink,
    required ValueNotifier<bool> visibility,
  }) {
    final size = MediaQuery.sizeOf(context);
    final a = anchors.primaryAnchor;
    showMenu<void>(
      context: context,
      position: RelativeRect.fromLTRB(a.dx, a.dy, size.width - a.dx, size.height - a.dy),
      items: [
        if (!controller.selection.isCollapsed) PopupMenuItem(onTap: controller.cut, child: const Text('Cut')),
        if (!controller.selection.isCollapsed) PopupMenuItem(onTap: controller.copy, child: const Text('Copy')),
        PopupMenuItem(onTap: controller.paste, child: const Text('Paste')),
        PopupMenuItem(onTap: controller.selectAll, child: const Text('Select all')),
      ],
    );
  }
}

/// Find (and replace) over the editor: the text, regex / match case, the matches, previous / next, replace.
class _FindPanel extends StatelessWidget implements PreferredSizeWidget {
  const _FindPanel({required this.controller, required this.readOnly});
  final CodeFindController controller;
  final bool readOnly;

  @override
  Size get preferredSize => Size(double.infinity, controller.value == null ? 0 : (controller.value!.replaceMode && !readOnly ? 104 : 52));

  @override
  Widget build(BuildContext context) {
    final v = controller.value;
    if (v == null) return const SizedBox.shrink();
    final nx = Nx.of(context);
    final r = v.result;
    final count = r == null || r.matches.isEmpty ? (v.searching ? '…' : '0') : '${r.index + 1}/${r.matches.length}';
    Widget tog(String label, bool on, VoidCallback onTap, String tip) => Tooltip(
          message: tip,
          child: InkWell(
            onTap: onTap,
            borderRadius: BorderRadius.circular(6),
            child: Container(
              constraints: const BoxConstraints(minWidth: 34, minHeight: 34),
              alignment: Alignment.center,
              decoration: BoxDecoration(color: on ? nx.accentSoft : null, borderRadius: BorderRadius.circular(6)),
              child: Text(label, style: TextStyle(fontFamily: mono, fontSize: 12.5, color: on ? nx.accent2 : nx.text2)),
            ),
          ),
        );
    final input = InputDecoration(isDense: true, contentPadding: const EdgeInsets.symmetric(horizontal: 8, vertical: 8), fillColor: nx.field);
    return Material(
      color: nx.panel2,
      child: Column(children: [
        SizedBox(
          height: 52,
          child: Row(children: [
            const Gap.h(6),
            Expanded(
              child: TextField(
                controller: controller.findInputController,
                focusNode: controller.findInputFocusNode,
                style: const TextStyle(fontFamily: mono, fontSize: 13),
                decoration: input.copyWith(hintText: 'Find'),
                onSubmitted: (_) => controller.nextMatch(),
              ),
            ),
            Padding(padding: const EdgeInsets.symmetric(horizontal: 4), child: Text(count, style: TextStyle(fontSize: 12, color: nx.muted))),
            tog('.*', v.option.regex, controller.toggleRegex, 'Regular expression'),
            tog('Aa', v.option.caseSensitive, controller.toggleCaseSensitive, 'Match case'),
            IconButton(icon: const Icon(Icons.keyboard_arrow_up), tooltip: 'Previous', visualDensity: VisualDensity.compact, onPressed: controller.previousMatch),
            IconButton(icon: const Icon(Icons.keyboard_arrow_down), tooltip: 'Next', visualDensity: VisualDensity.compact, onPressed: controller.nextMatch),
            if (!readOnly)
              IconButton(icon: Icon(v.replaceMode ? Icons.unfold_less : Icons.find_replace), tooltip: 'Replace', visualDensity: VisualDensity.compact, onPressed: controller.toggleMode),
            IconButton(icon: const Icon(Icons.close), tooltip: 'Close', visualDensity: VisualDensity.compact, onPressed: controller.close),
          ]),
        ),
        if (v.replaceMode && !readOnly)
          SizedBox(
            height: 52,
            child: Row(children: [
              const Gap.h(6),
              Expanded(
                child: TextField(
                  controller: controller.replaceInputController,
                  focusNode: controller.replaceInputFocusNode,
                  style: const TextStyle(fontFamily: mono, fontSize: 13),
                  decoration: input.copyWith(hintText: 'Replace with'),
                  onSubmitted: (_) => controller.replaceMatch(),
                ),
              ),
              TextButton(onPressed: controller.replaceMatch, child: const Text('Replace')),
              TextButton(onPressed: controller.replaceAllMatches, child: const Text('All')),
            ]),
          ),
      ]),
    );
  }
}
